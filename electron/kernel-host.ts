import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import http from 'node:http';
import { startKernel } from '../kernel';
import { initDataDir } from '../kernel/updater';
import { markHealthy } from '../kernel/update/boot';
import type { WatchdogMetrics } from '../kernel/watchdog';

/** 内核模式：默认 Rust（P6 已切换）；`COLANAS_KERNEL=ts` 保留过渡期 TS 回退。 */
const KERNEL_MODE: 'ts' | 'rust' = process.env.COLANAS_KERNEL === 'ts' ? 'ts' : 'rust';
const RUST_MODE = KERNEL_MODE === 'rust';
const base = process.env.APPDATA || path.join(os.homedir(), '.config');
// 2.0.3 去 _Rust 命名后正式数据目录统一为 colanas_os_server；开发内核与正式服务端共用该目录。
const dataDir = process.env.COLANAS_DATA_DIR || path.join(base, 'colanas_os_server');

// SP4-03：安装后首次启动即幂等准备数据目录（logs / tmp / backup + config.json），
// 并清掉上次异常退出遗留的 kernel.pid。
// Rust 模式下 config.json 由 Rust 内核自己写（port=7789，见计划书 §1.2），这里不能调 TS initDataDir，
// 否则会把 7788 写进新数据目录并在旧版同机运行时撞端口。
if (!RUST_MODE) {
  const init = initDataDir(dataDir);
  if (init.created.length) {
    console.log(`[kernel] data dir initialized: ${init.created.join(', ')}`);
  }
} else {
  try {
    fs.mkdirSync(dataDir, { recursive: true });
  } catch {
    /* 初始化失败交给 Rust 内核报错 */
  }
}

const logDir = path.join(dataDir, 'logs');
try {
  fs.mkdirSync(logDir, { recursive: true });
} catch {
  /* 日志目录不可写不影响启动 */
}
const lifecycleFile = path.join(logDir, 'lifecycle.log');
/** 统一生命周期打点：启动 / 就绪 / 优雅退出 / 未捕获异常 / 哨兵检测到异常消失 */
function lifecycle(event: string, extra: Record<string, unknown> = {}): void {
  try {
    fs.appendFileSync(
      lifecycleFile,
      `${JSON.stringify({
        at: new Date().toISOString(),
        event,
        shellPid: process.ppid,
        kernelPid: process.pid,
        appVersion: process.env.COLANAS_APP_VERSION || '',
        versionId: process.env.COLANAS_VERSION_ID || '',
        ...extra,
      })}\n`,
      'utf-8',
    );
  } catch {
    /* 日志写失败不能影响服务 */
  }
}

const sessionFile = path.join(logDir, 'shell-session.json');
const shellPid = process.ppid;
const stopFlagFile = path.join(logDir, `graceful-stop-${shellPid}.flag`);

// 启动时清理上一次外壳异常退出留下的停止标记，并记录上次是否有未正常收尾的会话。
try {
  const prev = JSON.parse(fs.readFileSync(sessionFile, 'utf-8')) as {
    shellPid?: number;
    kernelPid?: number;
    startedAt?: number;
    cleanExit?: boolean;
  };
  if (prev && prev.cleanExit !== true && prev.shellPid !== shellPid) {
    lifecycle('previous-session-unclean-exit', {
      prevShellPid: prev.shellPid || 0,
      prevKernelPid: prev.kernelPid || 0,
      prevStartedAt: prev.startedAt || 0,
    });
  }
} catch {
  /* 首次启动没有会话文件 */
}
try {
  fs.rmSync(stopFlagFile, { force: true });
} catch {
  /* 删不掉不影响 */
}
try {
  fs.writeFileSync(
    sessionFile,
    JSON.stringify({
      shellPid,
      kernelPid: process.pid,
      startedAt: Date.now(),
      cleanExit: false,
      shellVersion: process.env.COLANAS_SHELL_VERSION || '',
      appVersion: process.env.COLANAS_APP_VERSION || '',
      versionId: process.env.COLANAS_VERSION_ID || '',
    }),
    'utf-8',
  );
} catch {
  /* 忽略 */
}

/**
 * 独立崩溃哨兵（detached Node 进程）。
 *
 * 为什么不能只靠外壳自己写日志：外壳主进程若被强杀 / 原生崩溃，来不及写任何东西；
 * 内核也会随父进程一起退出。哨兵在另一个进程里监测外壳 PID：
 *   - 正常托盘退出：内核收到 shutdown 会先写 stopFlag，哨兵看到标记自己退出；
 *   - 外壳异常消失：哨兵把事件写进 logs/lifecycle.log，保留一段内核日志尾巴，
 *     并在 10 分钟最多 3 次的预算内把服务端自动拉起来（不依赖用户去手点）。
 */
const SENTINEL_SCRIPT = String.raw`'use strict';
const fs = require('node:fs');
const path = require('node:path');
const cp = require('node:child_process');
const cfg = JSON.parse(Buffer.from(process.env.COLANAS_SENTINEL_CONFIG || '', 'base64').toString('utf8'));
const pidFile = path.join(cfg.dataDir, 'logs', 'shell-sentinel-' + cfg.shellPid + '.pid');
function write(ev, extra) {
  try {
    fs.appendFileSync(cfg.logFile, JSON.stringify(Object.assign({
      at: new Date().toISOString(), event: ev, shellPid: cfg.shellPid, kernelPid: cfg.kernelPid,
      appVersion: cfg.version || '', sentinelPid: process.pid,
    }, extra || {})) + '\n', 'utf-8');
  } catch {}
}
function alive(pid) {
  if (!pid) return false;
  try { process.kill(pid, 0); return true; } catch (e) { return !!(e && e.code === 'EPERM'); }
}
try {
  const prev = Number(fs.readFileSync(pidFile, 'utf8').trim());
  if (prev && prev !== process.pid && alive(prev)) process.exit(0);
} catch {}
try { fs.writeFileSync(pidFile, String(process.pid), 'utf-8'); } catch {}
let done = false;
function cleanup() {
  try {
    if (Number(fs.readFileSync(pidFile, 'utf8').trim()) === process.pid) fs.unlinkSync(pidFile);
  } catch {}
}
function finish() {
  if (done) return;
  done = true;
  cleanup();
  process.exit(0);
}
function restartShell() {
  if (!cfg.exe || !fs.existsSync(cfg.exe)) {
    write('shell-restart-unavailable', { exe: cfg.exe || '' });
    return false;
  }
  const budgetFile = path.join(cfg.dataDir, 'logs', 'sentinel-restarts.json');
  const now = Date.now();
  let arr = [];
  try {
    const raw = JSON.parse(fs.readFileSync(budgetFile, 'utf8'));
    if (Array.isArray(raw)) arr = raw.filter((t) => typeof t === 'number' && now - t < 10 * 60 * 1000);
  } catch {}
  if (arr.length >= 3) {
    write('shell-restart-suppressed', { restartsInWindow: arr.length, windowMs: 600000 });
    return false;
  }
  arr.push(now);
  try { fs.writeFileSync(budgetFile, JSON.stringify(arr), 'utf-8'); } catch {}
  try {
    const env = Object.assign({}, process.env);
    delete env.ELECTRON_RUN_AS_NODE;
    delete env.COLANAS_SENTINEL_CONFIG;
    const child = cp.spawn(cfg.exe, [], {
      detached: true, stdio: 'ignore', windowsHide: false,
      cwd: path.dirname(cfg.exe), env,
    });
    child.unref();
    write('shell-restart-spawned', { newShellPid: child.pid || 0 });
    return true;
  } catch (e) {
    write('shell-restart-failed', { error: String(e) });
    return false;
  }
}
write('sentinel-started', {});
process.on('SIGTERM', finish);
process.on('SIGINT', finish);
setInterval(() => {
  try {
    if (fs.existsSync(cfg.stopFlag)) {
      write('sentinel-graceful-stop', {});
      finish();
      return;
    }
  } catch {}
  if (!alive(cfg.shellPid)) {
    write('shell-exited-unexpectedly', { detectedBy: 'sentinel' });
    try {
      if (cfg.kernelConsole && fs.existsSync(cfg.kernelConsole)) {
        const tail = fs.readFileSync(cfg.kernelConsole, 'utf-8').slice(-6000);
        fs.writeFileSync(path.join(cfg.dataDir, 'logs', 'crash-tail.log'), tail, 'utf-8');
      }
    } catch {}
    restartShell();
    finish();
  }
}, 2000);
`;

function startShellSentinel(): void {
  try {
    const scriptFile = path.join(logDir, 'shell-sentinel.cjs');
    fs.writeFileSync(scriptFile, SENTINEL_SCRIPT, 'utf-8');
    const cfg = {
      dataDir,
      shellPid,
      kernelPid: process.pid,
      stopFlag: stopFlagFile,
      exe: process.env.COLANAS_SHELL_EXE || '',
      logFile: lifecycleFile,
      kernelConsole: path.join(logDir, 'kernel-console.log'),
      version: process.env.COLANAS_APP_VERSION || '',
    };
    const child = spawn(process.execPath, [scriptFile], {
      detached: true,
      stdio: 'ignore',
      windowsHide: true,
      env: {
        ...process.env,
        // Electron 可执行文件带这个变量时按 Node 运行，不用依赖系统 node
        ELECTRON_RUN_AS_NODE: '1',
        COLANAS_SENTINEL_CONFIG: Buffer.from(JSON.stringify(cfg), 'utf-8').toString('base64'),
      },
    });
    child.unref();
    lifecycle('shell-sentinel-spawned', { sentinelPid: child.pid || 0 });
  } catch (err) {
    lifecycle('shell-sentinel-spawn-failed', { error: String(err) });
  }
}

process.on('uncaughtException', (err) => {
  lifecycle('kernel-host-uncaught-exception', { error: err?.stack || String(err) });
  console.error('[kernel-host] uncaughtException', err);
  setTimeout(() => process.exit(1), 150);
});
process.on('unhandledRejection', (reason) => {
  lifecycle('kernel-host-unhandled-rejection', { error: String(reason) });
  console.error('[kernel-host] unhandledRejection', reason);
});
process.on('exit', (code) => {
  lifecycle('kernel-host-exit', { code });
});

lifecycle('kernel-host-boot', { shellExe: process.env.COLANAS_SHELL_EXE || '' });
startShellSentinel();

// 供外壳与运维探活：内核真实 pid（Rust 模式在子进程监听后写子进程 pid）
if (!RUST_MODE) fs.writeFileSync(path.join(dataDir, 'kernel.pid'), String(process.pid), 'utf-8');

/**
 * 进程外监督心跳：Electron `utilityProcess` 子进程通过 `process.parentPort` 发给外壳。
 * 外壳 5 分钟收不到心跳即判定「闷死」，杀进程树重启（见 `electron/main.ts`）。
 */
const parentPort = (process as { parentPort?: { postMessage(msg: unknown): void; on?(ev: string, cb: (msg: unknown) => void): void } }).parentPort;
const onBeat = parentPort
  ? (metrics: WatchdogMetrics) => {
      try {
        parentPort.postMessage({ type: 'heartbeat', metrics });
      } catch {
        /* 外壳已退出：忽略 */
      }
    }
  : undefined;

function findRustServerExe(): string | null {
  const envExe = process.env.COLANAS_RUST_SERVER_EXE;
  if (envExe && fs.existsSync(envExe)) return envExe;
  const names = process.platform === 'win32'
    ? ['colanas-server.exe', 'colanas-server_Rust.exe']
    : ['colanas-server', 'colanas-server_Rust'];
  const candidates: string[] = [];
  const resPath = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  if (resPath) {
    for (const name of names) candidates.push(path.join(resPath, 'rust', name));
  }
  const repo = path.join(__dirname, '..', '..');
  for (const name of names) {
    for (const prof of ['release', 'debug']) {
      candidates.push(path.join(repo, 'Rust', 'target', prof, name));
    }
  }
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  return null;
}

function requestRustShutdown(port: number, token: string): Promise<void> {
  return new Promise((resolve) => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      resolve();
    };
    try {
      const req = http.request(
        {
          host: '127.0.0.1',
          port,
          path: '/__colanas/shutdown',
          method: 'POST',
          headers: { 'x-colanas-shutdown-token': token, 'content-length': 0 },
          timeout: 1500,
        },
        (res) => {
          res.resume();
          res.on('end', finish);
        },
      );
      req.on('error', finish);
      req.on('timeout', () => {
        req.destroy();
        finish();
      });
      req.end();
    } catch {
      finish();
    }
  });
}

/** Rust 模式：优先拉起 `colanas-server.exe serve`（兼容旧名 `colanas-server_Rust.exe`），转发监听消息/日志/心跳并处理优雅退出。 */
function startRustKernel(): void {
  const exe = findRustServerExe();
  if (!exe) {
    lifecycle('rust-kernel-missing', {});
    console.error(
      '[kernel-host] Rust 内核可执行文件不存在（COLANAS_RUST_SERVER_EXE 未设置且候选路径均缺失）',
    );
    setTimeout(() => process.exit(1), 150);
    return;
  }
  const token = crypto.randomBytes(24).toString('hex');
  const childEnv: NodeJS.ProcessEnv = {
    ...process.env,
    COLANAS_KERNEL: 'rust',
    COLANAS_DATA_DIR: dataDir,
    COLANAS_SHUTDOWN_TOKEN: token,
    COLANAS_PARENT_PID: String(process.pid),
  };
  const child = spawn(exe, ['serve'], {
    env: childEnv,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });
  lifecycle('rust-kernel-spawned', { exe, childPid: child.pid || 0 });
  let port = Number(process.env.PORT || 0) || 0;
  let listening = false;
  let outBuf = '';
  let stopRequested = false;
  let stopping = false;

  const emitListening = (p: number) => {
    if (listening) return;
    listening = true;
    port = p;
    try {
      fs.writeFileSync(path.join(dataDir, 'kernel.pid'), String(child.pid || process.pid), 'utf-8');
    } catch {
      /* 忽略 */
    }
    lifecycle('kernel-host-listening', { port: p, kernel: 'rust' });
    try {
      markHealthy(dataDir, process.env.COLANAS_VERSION_ID || null);
    } catch {
      /* 记账失败不影响启动 */
    }
    try {
      parentPort?.postMessage({ type: 'listening', port: p });
    } catch {
      /* 外壳已退出：忽略 */
    }
  };

  child.stdout?.on('data', (chunk: Buffer | string) => {
    const text = chunk.toString();
    try {
      process.stdout.write(text);
    } catch {
      /* 忽略 */
    }
    outBuf += text;
    let idx: number;
    while ((idx = outBuf.indexOf('\n')) >= 0) {
      const line = outBuf.slice(0, idx).trim();
      outBuf = outBuf.slice(idx + 1);
      const m = /^LISTENING\s+(\d+)$/.exec(line);
      if (m) emitListening(Number(m[1]));
    }
  });
  child.stderr?.on('data', (chunk: Buffer | string) => {
    try {
      process.stderr.write(chunk);
    } catch {
      /* 忽略 */
    }
  });
  child.on('error', (err) => {
    lifecycle('rust-kernel-error', { error: String(err) });
    console.error('[kernel-host] spawn Rust kernel failed', err);
    setTimeout(() => process.exit(1), 150);
  });

  const beat = setInterval(() => {
    onBeat?.({
      cpuPct: 0,
      loopDelayMs: 0,
      loopMaxMs: 0,
      rssMb: Math.round(process.memoryUsage().rss / 1048576),
      stage: 'rust',
      uptimeSec: Math.floor(process.uptime()),
      at: Date.now(),
    });
  }, 3000);
  beat.unref?.();

  const finishShutdown = () => {
    try {
      fs.writeFileSync(
        sessionFile,
        JSON.stringify({
          shellPid,
          kernelPid: child.pid || process.pid,
          startedAt: Date.now(),
          cleanExit: true,
          finishedAt: Date.now(),
        }),
        'utf-8',
      );
    } catch {
      /* 忽略 */
    }
    lifecycle('graceful-shutdown-done', { kernel: 'rust' });
    try {
      parentPort?.postMessage({ type: 'shutdown-done' });
    } catch {
      /* 外壳已退出 */
    }
    setTimeout(() => process.exit(0), 120);
  };

  child.on('exit', (code, signal) => {
    clearInterval(beat);
    lifecycle('rust-kernel-exit', { code: code ?? -1, signal: signal ?? '' });
    if (stopping) {
      finishShutdown();
      return;
    }
    process.exit(code ?? 1);
  });

  parentPort?.on?.('message', (event: unknown) => {
    const msg = (event as { data?: unknown } | null)?.data ?? event;
    const payload = msg as { type?: string } | null;
    if (payload?.type !== 'shutdown' || stopRequested) return;
    stopRequested = true;
    stopping = true;
    lifecycle('graceful-shutdown-requested', { kernel: 'rust' });
    try {
      fs.writeFileSync(stopFlagFile, String(Date.now()), 'utf-8');
    } catch {
      /* 忽略 */
    }
    void (async () => {
      try {
        if (port > 0) await requestRustShutdown(port, token);
      } catch {
        /* 忽略 */
      }
      const killTimer = setTimeout(() => {
        try {
          child.kill();
        } catch {
          /* 忽略 */
        }
      }, 3200);
      killTimer.unref?.();
    })();
  });
}

function startTsKernel(): void {
  void startKernel({
    dataDir,
    port: Number(process.env.PORT || 7788),
    onBeat,
    onListening: (port: number) => {
      lifecycle('kernel-host-listening', { port });
      /**
       * 「健康」的判据是**内核自己上报 listening**，不是「进程活着」——
       * 卡在迁移死循环里的内核进程也是活的，但它永远不健康，重启多少次都没用。
       * 这里记一笔，外壳的 boot.json 就不再把它算进「连续启动失败」。
       */
      try {
        markHealthy(dataDir, process.env.COLANAS_VERSION_ID || null);
      } catch {
        /* 记账失败不影响启动 */
      }
      if (!parentPort) return;
      try {
        parentPort.postMessage({ type: 'listening', port });
      } catch {
        /* 外壳已退出：忽略 */
      }
    },
  }).then((k) => {
    /**
     * 外壳「退出应用」时发来的优雅关闭请求。
     *
     * 和「内核被重启」必须分开处理：
     * - 内核被 kill（开发期改代码 / 崩溃重启）：不执行这里，daemon 继续做种，
     *   tracker 也不会因为新 peer-id 又多一个「做种位置」；
     * - 用户退出应用：走 app.close() → Fastify onClose → 停种子（发 stopped）→ 杀 daemon。
     *
     * 停完再回 ack，外壳等这个 ack（最多几秒）才真正退出。
     */
    parentPort?.on?.('message', (event: unknown) => {
      // utilityProcess 的 parentPort 给的是 MessageEvent（载荷在 .data），
      // 不是裸消息对象；兼容两种形态，免得 shutdown 永远被当成普通 message。
      const msg = (event as { data?: unknown } | null)?.data ?? event;
      const payload = msg as { type?: string } | null;
      if (payload?.type !== 'shutdown') return;
      void (async () => {
        lifecycle('graceful-shutdown-requested');
        // 先落停止标记：哨兵看到后正常退出，不会把这次退出当成崩溃再拉起来。
        try {
          fs.writeFileSync(stopFlagFile, String(Date.now()), 'utf-8');
        } catch {
          /* 忽略 */
        }
        try {
          await k.app.close();
        } catch (err) {
          lifecycle('graceful-shutdown-error', { error: String(err) });
          console.error('[kernel] graceful shutdown failed', err);
        }
        try {
          fs.writeFileSync(
            sessionFile,
            JSON.stringify({
              shellPid,
              kernelPid: process.pid,
              startedAt: Date.now(),
              cleanExit: true,
              finishedAt: Date.now(),
            }),
            'utf-8',
          );
        } catch {
          /* 忽略 */
        }
        lifecycle('graceful-shutdown-done');
        try {
          parentPort?.postMessage({ type: 'shutdown-done' });
        } catch {
          /* 外壳已退出 */
        }
        // 给日志落盘一个 tick，别让 SonicBoom 在退出路径上二次崩溃
        setTimeout(() => process.exit(0), 120);
      })();
    });
  }).catch((err) => {
    lifecycle('kernel-fatal', { error: err?.stack || String(err) });
    console.error('[kernel] fatal', err);
    // 不能直接 process.exit(1)：pino 的 SonicBoom 会在 `onExit` 里同步 flush，
    // 若它自己还没 ready 就抛 `sonic boom is not ready yet` —— 退出路径二次崩溃，
    // 进程卡在「活着但不监听」的半死状态（占内存、端口不释放），
    // 下一次启动就必然 EADDRINUSE。给事件循环一个 tick 让日志落盘，再退。
    setTimeout(() => process.exit(1), 150);
  });
}

if (RUST_MODE) {
  startRustKernel();
} else {
  startTsKernel();
}
