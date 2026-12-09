#!/usr/bin/env node
/**
 * ColaNasOs 测试台 MCP server（stdio JSON-RPC）。
 *
 * 与另两套的区别：
 * - `sidecars/mcp`（产品侧）只读内容，`tool/mcp-dev`（工程台）只读仓库/日志；
 * - 这一套是**能动手的测试台**：起隔离内核、签发开发令牌、发任意请求、跑冒烟、
 *   用 Electron 打开页面截图 / 探语义节点、读失败报告。
 *
 * 定位：只在**源码仓库**里跑（`npm run mcp:test`），不进安装包；不碰用户正在跑的内核，
 * 起的每个实例都用独立 dataDir，停实例时整棵进程树一起结束。
 *
 * 协议：MCP 2024-11-05，行分隔 JSON-RPC 2.0；stdout 只写协议帧，日志一律走 stderr。
 * 工具清单以 `contracts/mcp-tools.json` 的 `servers.test` 为准（`mcp.tools.check` 校验）。
 */
'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const { spawn, spawnSync } = require('node:child_process');

const PROTOCOL_VERSION = '2024-11-05';
const ROOT = path.join(__dirname, '..', '..');
const KERNEL_HOST = path.join(__dirname, 'kernel-host.js');
const SHOT_HOST = path.join(__dirname, 'shot-host.js');

const send = (obj) => {
  if (process.stdout.writable) process.stdout.write(JSON.stringify(obj) + '\n');
};
const log = (msg) => process.stderr.write(`[colanas-test] ${msg}\n`);

// ---------------------------------------------------------------- 基础工具

function electronExe() {
  const name = process.platform === 'win32' ? 'electron.exe' : 'electron';
  const exe = path.join(ROOT, 'node_modules', 'electron', 'dist', name);
  if (!fs.existsSync(exe)) {
    throw new Error(`找不到 Electron（${exe}），先 npm install`);
  }
  return exe;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** 响应不一定是 JSON（HTML / 纯文本也要能看），解析失败就给 null */
function parseMaybeJson(text) {
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/** 只发本地请求：测试台不允许当任意站点抓取器用 */
function ensureLocal(baseUrl) {
  let u;
  try {
    u = new URL(baseUrl);
  } catch {
    throw new Error(`baseUrl 不合法：${baseUrl}`);
  }
  const host = u.hostname;
  if (!['127.0.0.1', 'localhost', '::1', '[::1]'].includes(host)) {
    throw new Error(`只允许访问本机地址，收到 ${host}`);
  }
  return u;
}

function httpJson(baseUrl, method, urlPath, opts = {}) {
  const { body, token, timeoutMs = 15_000 } = opts;
  const u = ensureLocal(baseUrl);
  const target = new URL(urlPath, `${u.protocol}//${u.host}`);
  const payload = body === undefined ? null : Buffer.from(JSON.stringify(body), 'utf8');
  return new Promise((resolve, reject) => {
    const req = http.request(
      target,
      {
        method,
        timeout: timeoutMs,
        headers: {
          ...(payload
            ? { 'content-type': 'application/json', 'content-length': payload.length }
            : {}),
          ...(token ? { authorization: `Bearer ${token}` } : {}),
        },
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          const json = parseMaybeJson(text);
          resolve({
            status: res.statusCode || 0,
            traceId: res.headers['x-trace-id'] || (json && json.traceId) || null,
            json,
            text: json ? null : text.slice(0, 2000),
          });
        });
      },
    );
    req.on('timeout', () => req.destroy(new Error('request timeout')));
    req.on('error', reject);
    if (payload) req.write(payload);
    req.end();
  });
}

async function waitHealth(baseUrl, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  let lastErr = null;
  while (Date.now() < deadline) {
    try {
      const r = await httpJson(baseUrl, 'GET', '/health', { timeoutMs: 1500 });
      if (r.status === 200) return r;
    } catch (e) {
      lastErr = e;
    }
    await sleep(300);
  }
  throw new Error(`内核在 ${timeoutMs}ms 内没有就绪${lastErr ? `：${lastErr.message}` : ''}`);
}

function killTree(pid) {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' });
  } else {
    try {
      process.kill(-pid, 'SIGTERM');
    } catch {
      try {
        process.kill(pid, 'SIGTERM');
      } catch {
        /* ignore */
      }
    }
  }
}

// ---------------------------------------------------------------- 内核实例

const instances = new Map(); // pid -> { baseUrl, dataDir, port }

function kernelBoot(args) {
  const port = Number(args.port) || 0;
  if (!port) throw new Error('需要 port（建议 79xx，别用 7788）');
  if (instances.has(port)) throw new Error(`端口 ${port} 已在本次会话里起过实例`);

  const dataDir =
    args.dataDir || fs.mkdtempSync(path.join(os.tmpdir(), `colanas-mcptest-${port}-`));
  fs.mkdirSync(dataDir, { recursive: true });

  const child = spawn(electronExe(), [KERNEL_HOST], {
    cwd: ROOT,
    detached: true,
    stdio: ['ignore', 'ignore', 'pipe'],
    env: {
      ...process.env,
      ELECTRON_RUN_AS_NODE: '1',
      NODE_ENV: 'development',
      COLANAS_TEST_PORT: String(port),
      COLANAS_TEST_DATA_DIR: dataDir,
      COLANAS_TEST_SEED: args.seed === false ? '0' : '1',
    },
  });

  let stderrBuf = '';
  child.stderr.on('data', (d) => {
    stderrBuf += String(d);
    if (stderrBuf.length > 8000) stderrBuf = stderrBuf.slice(-8000);
  });
  child.unref();

  const baseUrl = `http://127.0.0.1:${port}`;
  return waitHealth(baseUrl, Number(args.waitMs) || 30_000)
    .then((health) => {
      instances.set(port, { baseUrl, dataDir, pid: child.pid });
      return {
        ok: true,
        pid: child.pid,
        port,
        baseUrl,
        dataDir,
        health: health.json,
        hint: args.seed === false ? '未写样例文件' : '已写入 5 个样例文件（电影/音乐/照片/文档）',
      };
    })
    .catch((e) => {
      let detail = '';
      try {
        detail = fs.readFileSync(path.join(dataDir, 'kernel.log'), 'utf8').slice(-1200);
      } catch {
        /* 日志没落盘时用 stderr */
      }
      throw new Error(
        `启动失败：${e.message}\n${stderrBuf.slice(-1200)}${detail ? `\n--- kernel.log ---\n${detail}` : ''}`,
      );
    });
}

function kernelStop(args) {
  const pid = Number(args.pid);
  if (!pid) throw new Error('需要 pid');
  killTree(pid);
  for (const [port, inst] of instances) {
    if (inst.pid === pid) instances.delete(port);
  }
  return { ok: true, pid, note: '已结束进程树（Windows: taskkill /T /F）' };
}

// ---------------------------------------------------------------- 认证 / 请求

async function authBootstrap(args) {
  const baseUrl = String(args.baseUrl || '');
  const username = String(args.username || 'e2e_admin');
  const password = String(args.password || 'E2ePassw0rd!');
  const r = await httpJson(baseUrl, 'POST', '/api/v1/auth/bootstrap', {
    body: { username, password },
  });
  if (r.status === 200) return { ok: true, user: r.json };
  if (r.status === 409)
    return { ok: false, status: 409, hint: '库里已有账号，直接登录或换 dataDir' };
  return { ok: false, status: r.status, body: r.json || r.text };
}

async function tokenIssue(args) {
  const baseUrl = String(args.baseUrl || '');
  const scopes = Array.isArray(args.scopes) && args.scopes.length > 0 ? args.scopes : ['*'];
  const r = await httpJson(baseUrl, 'POST', '/api/v1/auth/dev-token', {
    body: { sub: args.sub || 'e2e', scopes },
  });
  if (r.status !== 200) {
    return {
      ok: false,
      status: r.status,
      hint: '内核必须用 COLANAS_DEV_TOKEN=1 且 NODE_ENV!=production 启动（kernel_boot 默认满足）',
      body: r.json || r.text,
    };
  }
  return { ok: true, token: r.json && r.json.token, scopes, sub: args.sub || 'e2e' };
}

async function apiCall(args) {
  const baseUrl = String(args.baseUrl || '');
  const method = String(args.method || 'GET').toUpperCase();
  const urlPath = String(args.path || '');
  if (!urlPath.startsWith('/')) throw new Error('path 必须以 / 开头');
  const r = await httpJson(baseUrl, method, urlPath, {
    body: args.body,
    token: args.token,
    timeoutMs: Number(args.timeoutMs) || 15_000,
  });
  const expect = args.expectStatus === undefined ? null : Number(args.expectStatus);
  return {
    ok: expect === null ? r.status < 400 : r.status === expect,
    status: r.status,
    expectStatus: expect,
    traceId: r.traceId,
    json: r.json,
    text: r.text,
  };
}

// ---------------------------------------------------------------- 冒烟 / 报告

function readScripts() {
  try {
    return JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8')).scripts || {};
  } catch {
    return {};
  }
}

function smokeRun(args) {
  const script = String(args.script || '').trim();
  if (!/^[a-zA-Z0-9:_-]+$/.test(script)) throw new Error('script 只允许字母数字与 : _ -');
  if (!readScripts()[script]) throw new Error(`package.json 里没有这个 script：${script}`);
  const timeoutMs = Math.min(Math.max(Number(args.timeoutMs) || 180_000, 5000), 600_000);
  return new Promise((resolve) => {
    const t0 = Date.now();
    let out = '';
    const child = spawn(`npm run -s ${script}`, {
      cwd: ROOT,
      shell: true,
      windowsHide: true,
      env: { ...process.env, LOG_LEVEL: 'warn' },
    });
    const timer = setTimeout(() => {
      killTree(child.pid);
    }, timeoutMs);
    child.stdout.on('data', (d) => {
      out += String(d);
      if (out.length > 120_000) out = out.slice(-120_000);
    });
    child.stderr.on('data', (d) => {
      out += String(d);
      if (out.length > 120_000) out = out.slice(-120_000);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      const tail = out.trim().slice(-4000);
      const summary = (out.match(/\[summary\][^\r\n]*/g) || []).pop() || null;
      const fails = (out.match(/\[FAIL\][^\r\n]*/g) || []).slice(0, 20);
      resolve({ ok: code === 0, code, ms: Date.now() - t0, summary, fails, tail });
    });
  });
}

function verifyReport(args) {
  const p = path.join(ROOT, 'dist', 'verify-report.json');
  if (!fs.existsSync(p)) {
    return { exists: false, hint: '还没有报告，先跑一次 npm run verify' };
  }
  const r = JSON.parse(fs.readFileSync(p, 'utf8'));
  const topSlow = Math.min(Math.max(Number(args.topSlow) || 8, 1), 50);
  const steps = Array.isArray(r.steps) ? r.steps : [];
  return {
    exists: true,
    generatedAt: r.generatedAt,
    mode: r.mode,
    totalMs: r.totalMs,
    planned: r.planned,
    passed: r.passed,
    failed: r.failed,
    ok: (r.failed || 0) === 0,
    failedSteps: steps
      .filter((s) => !s.ok)
      .map((s) => ({ script: s.script, label: s.label, ms: s.ms, tail: s.tail || null })),
    slowest: steps.slice(0, topSlow).map((s) => ({ script: s.script, ok: s.ok, ms: s.ms })),
  };
}

// ---------------------------------------------------------------- 日志

const PINO_LEVEL = { 10: 'trace', 20: 'debug', 30: 'info', 40: 'warn', 50: 'error', 60: 'fatal' };
const MIN_LEVEL = { all: 0, info: 30, warn: 40, error: 50 };

function readTail(abs, maxBytes) {
  const stat = fs.statSync(abs);
  const start = Math.max(0, stat.size - maxBytes);
  const len = stat.size - start;
  if (len <= 0) return '';
  const buf = Buffer.alloc(len);
  const fd = fs.openSync(abs, 'r');
  try {
    fs.readSync(fd, buf, 0, len, start);
  } finally {
    fs.closeSync(fd);
  }
  const text = buf.toString('utf8');
  if (start <= 0) return text;
  const nl = text.indexOf('\n');
  return nl >= 0 ? text.slice(nl + 1) : text;
}

function logTail(args) {
  const dataDir =
    args.dataDir ||
    path.join(
      process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'),
      'colanas_os_server',
    );
  const file = String(args.file || 'kernel.log').replace(/[^\w.-]/g, '');
  const abs = path.join(dataDir, 'logs', file);
  if (!fs.existsSync(abs)) {
    return { exists: false, path: abs, hint: '确认 dataDir 正确、且内核真的跑过', items: [] };
  }
  const level = String(args.level || 'all').toLowerCase();
  if (!(level in MIN_LEVEL)) throw new Error('level 只能是 all / info / warn / error');
  const minLevel = MIN_LEVEL[level];
  const q = String(args.q || '')
    .trim()
    .toLowerCase();
  const limit = Math.min(Math.max(Number(args.limit) || 50, 1), 200);
  const lines = readTail(abs, 1024 * 1024).split('\n');
  const picked = [];
  for (let i = lines.length - 1; i >= 0 && picked.length < limit; i -= 1) {
    const raw = lines[i];
    if (!raw.trim()) continue;
    if (q && !raw.toLowerCase().includes(q)) continue;
    let levelNum = null;
    let entry;
    try {
      const o = JSON.parse(raw);
      levelNum = typeof o.level === 'number' ? o.level : null;
      entry = {
        time: o.time ? new Date(o.time).toISOString() : null,
        level: PINO_LEVEL[o.level] || o.level,
        msg: o.msg,
        raw: raw.slice(0, 2000),
      };
    } catch {
      entry = { raw: raw.slice(0, 2000) };
    }
    if (minLevel > 0 && (levelNum == null || levelNum < minLevel)) continue;
    picked.push(entry);
  }
  picked.reverse();
  return { exists: true, path: abs, level, count: picked.length, items: picked };
}

// ---------------------------------------------------------------- 页面截图 / 探测

function runShot(cfg, timeoutMs) {
  const cfgFile = path.join(os.tmpdir(), `colanas-shot-${Date.now()}.json`);
  fs.writeFileSync(cfgFile, JSON.stringify(cfg));
  return new Promise((resolve) => {
    let out = '';
    let err = '';
    const env = { ...process.env };
    delete env.ELECTRON_RUN_AS_NODE; // 这条必须是真 Electron 主进程，不能被降级成 Node
    const child = spawn(
      electronExe(),
      [
        SHOT_HOST,
        cfgFile,
        `--user-data-dir=${path.join(os.tmpdir(), `colanas-shot-profile-${Date.now()}`)}`,
      ],
      { cwd: ROOT, windowsHide: true, env },
    );
    const timer = setTimeout(() => {
      killTree(child.pid);
    }, timeoutMs);
    child.stdout.on('data', (d) => (out += String(d)));
    child.stderr.on('data', (d) => (err += String(d)));
    child.on('close', () => {
      clearTimeout(timer);
      try {
        fs.unlinkSync(cfgFile);
      } catch {
        /* ignore */
      }
      const line = out.trim().split('\n').filter(Boolean).pop();
      if (!line) {
        resolve({ ok: false, error: `截图宿主无输出：${err.trim().slice(-800)}` });
        return;
      }
      try {
        resolve(JSON.parse(line));
      } catch {
        resolve({ ok: false, error: `截图宿主输出无法解析：${line.slice(0, 500)}` });
      }
    });
  });
}

function shotConfig(args, probe) {
  const baseUrl = String(args.baseUrl || '');
  ensureLocal(baseUrl);
  const route = String(args.route || '/');
  const storage = {};
  if (args.token) {
    storage['auth.token'] = String(args.token);
    storage['auth.username'] = String(args.username || 'e2e');
  }
  const out =
    args.out || path.join(os.tmpdir(), `colanas-shot-${Date.now()}${probe ? '-probe' : ''}.png`);
  return {
    url: baseUrl.replace(/\/+$/, '') + (route.startsWith('/') ? route : `/${route}`),
    width: Number(args.width) || 1440,
    height: Number(args.height) || 900,
    full: args.full !== false,
    settleMs: Number(args.settleMs) || 3000,
    nav: Array.isArray(args.nav) ? args.nav.map(String) : [],
    dismiss: Array.isArray(args.dismiss) ? args.dismiss.map(String) : [],
    storage,
    out: path.resolve(out),
    probe,
  };
}

async function uiShot(args) {
  const res = await runShot(shotConfig(args, false), Number(args.timeoutMs) || 40_000);
  return res;
}

async function uiProbe(args) {
  const cfg = shotConfig(args, true);
  const res = await runShot(cfg, Number(args.timeoutMs) || 40_000);
  if (!res.ok) return res;
  return {
    ok: true,
    out: res.out,
    bytes: res.bytes,
    clicked: res.clicked,
    diag: res.diag,
    viewport: res.probe && res.probe.viewport,
    nodeCount: res.probe && res.probe.count,
    overflow: (res.probe && res.probe.overflow) || [],
    nodes: (res.probe && res.probe.nodes) || [],
    // 首屏代价（毫秒）：load=页面 load，firstPaint=Flutter 首帧 + 无障碍树就绪
    timing: res.timing,
  };
}

// ---------------------------------------------------------------- 工具表

const TOOLS = [
  {
    name: 'kernel_boot',
    description:
      '起一个隔离测试内核（独立 dataDir，Electron ABI），等 /health 就绪后返回 baseUrl 与 pid',
    inputSchema: {
      type: 'object',
      properties: {
        port: {
          type: 'integer',
          minimum: 1024,
          maximum: 65535,
          description: '监听端口（建议 79xx，别用 7788 上的用户实例）',
        },
        dataDir: { type: 'string', description: '数据目录，缺省用系统临时目录' },
        seed: { type: 'boolean', description: '是否写入 5 个样例文件，默认 true' },
        waitMs: {
          type: 'integer',
          minimum: 3000,
          maximum: 120000,
          description: '等待就绪上限，默认 30000',
        },
      },
      required: ['port'],
    },
    handler: kernelBoot,
  },
  {
    name: 'kernel_stop',
    description: '结束测试内核（整棵进程树，含 sidecar 子进程）',
    inputSchema: {
      type: 'object',
      properties: { pid: { type: 'integer', description: 'kernel_boot 返回的 pid' } },
      required: ['pid'],
    },
    handler: kernelStop,
  },
  {
    name: 'auth_bootstrap',
    description: '首次安装：在空库里创建第一个管理员（有账号时返回 409 提示）',
    inputSchema: {
      type: 'object',
      properties: {
        baseUrl: { type: 'string' },
        username: { type: 'string', description: '默认 e2e_admin' },
        password: { type: 'string', description: '默认 E2ePassw0rd!（>=8 位）' },
      },
      required: ['baseUrl'],
    },
    handler: authBootstrap,
  },
  {
    name: 'token_issue',
    description:
      '用 /auth/dev-token 签一个短期令牌（内核需 COLANAS_DEV_TOKEN=1，kernel_boot 默认开启）',
    inputSchema: {
      type: 'object',
      properties: {
        baseUrl: { type: 'string' },
        scopes: { type: 'array', items: { type: 'string' }, description: "权限域，默认 ['*']" },
        sub: { type: 'string', description: '令牌主体，默认 e2e' },
      },
      required: ['baseUrl'],
    },
    handler: tokenIssue,
  },
  {
    name: 'api_call',
    description: '发任意接口请求（只允许本机地址），返回状态码 / traceId / JSON，可断言期望状态码',
    inputSchema: {
      type: 'object',
      properties: {
        baseUrl: { type: 'string' },
        method: { type: 'string', description: 'GET / POST / PUT / PATCH / DELETE，默认 GET' },
        path: { type: 'string', description: '以 / 开头的路径' },
        body: { type: 'object', description: 'JSON 请求体' },
        token: { type: 'string', description: 'Bearer 令牌' },
        expectStatus: { type: 'integer', description: '期望状态码，填了才判定 ok' },
        timeoutMs: { type: 'integer', minimum: 1000, maximum: 120000 },
      },
      required: ['baseUrl', 'path'],
    },
    handler: apiCall,
  },
  {
    name: 'smoke_run',
    description:
      '跑 package.json 里的任意 script（含全部 smoke:*），返回退出码、摘要行、失败行与输出尾巴',
    inputSchema: {
      type: 'object',
      properties: {
        script: { type: 'string', description: 'script 名，如 smoke:api' },
        timeoutMs: { type: 'integer', minimum: 5000, maximum: 600000, description: '默认 180000' },
      },
      required: ['script'],
    },
    handler: smokeRun,
  },
  {
    name: 'verify_report',
    description: '读 dist/verify-report.json：是否通过、失败步骤（含输出尾巴）、最慢步骤',
    inputSchema: {
      type: 'object',
      properties: { topSlow: { type: 'integer', minimum: 1, maximum: 50, description: '默认 8' } },
    },
    handler: verifyReport,
  },
  {
    name: 'log_tail',
    description: '读指定 dataDir 下的内核日志尾部，按级别 / 关键字过滤（测试实例与正式实例都能读）',
    inputSchema: {
      type: 'object',
      properties: {
        dataDir: { type: 'string', description: '缺省用 %APPDATA%/colanas_os_server' },
        file: { type: 'string', description: 'kernel.log（默认）/ kernel-console.log / shell.log' },
        level: {
          type: 'string',
          enum: ['all', 'info', 'warn', 'error'],
          description: '最低级别，默认 all',
        },
        q: { type: 'string', description: '关键字（整行包含，大小写不敏感）' },
        limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 50' },
      },
    },
    handler: logTail,
  },
  {
    name: 'ui_shot',
    description:
      '用 Electron 打开页面（可带 token 自动登录、按文案点导航）并截图，返回本地文件路径',
    inputSchema: {
      type: 'object',
      properties: {
        baseUrl: { type: 'string', description: '测试内核地址，如 http://127.0.0.1:7921' },
        route: { type: 'string', description: '路径，默认 /' },
        width: { type: 'integer', minimum: 320, maximum: 3840, description: '默认 1440' },
        height: { type: 'integer', minimum: 320, maximum: 2160, description: '默认 900' },
        token: { type: 'string', description: '令牌；填了会写进 localStorage 实现自动登录' },
        username: { type: 'string', description: '界面显示用的账号名' },
        nav: {
          type: 'array',
          items: { type: 'string' },
          description: '进页面后依次点击的导航文案，如 ["相册"]',
        },
        dismiss: {
          type: 'array',
          items: { type: 'string' },
          description: '进页面后先点的关闭按钮文案（首启弹窗），如 ["知道了"]',
        },
        settleMs: {
          type: 'integer',
          minimum: 200,
          maximum: 20000,
          description: '截图前静置时长，默认 3000',
        },
        out: { type: 'string', description: '输出 PNG 路径，缺省放临时目录' },
      },
      required: ['baseUrl'],
    },
    handler: uiShot,
  },
  {
    name: 'ui_probe',
    description: '同 ui_shot，但返回语义节点树（文本/角色/坐标）与横向溢出项，用于排版检查',
    inputSchema: {
      type: 'object',
      properties: {
        baseUrl: { type: 'string' },
        route: { type: 'string' },
        width: { type: 'integer', minimum: 320, maximum: 3840 },
        height: { type: 'integer', minimum: 320, maximum: 2160 },
        token: { type: 'string' },
        username: { type: 'string' },
        nav: { type: 'array', items: { type: 'string' } },
        dismiss: { type: 'array', items: { type: 'string' } },
        settleMs: { type: 'integer', minimum: 200, maximum: 20000 },
        out: { type: 'string' },
      },
      required: ['baseUrl'],
    },
    handler: uiProbe,
  },
];

const TOOL_MAP = new Map(TOOLS.map((t) => [t.name, t]));

async function handleToolsCall(msg) {
  const name = msg.params && msg.params.name;
  const args = (msg.params && msg.params.arguments) || {};
  const tool = TOOL_MAP.get(name);
  if (!tool) {
    throw Object.assign(new Error(`unknown tool: ${name}`), { rpcCode: -32602, rpc: true });
  }
  const result = await tool.handler(args || {});
  const text = JSON.stringify(result ?? null);
  return {
    content: [{ type: 'text', text: text.length > 200_000 ? text.slice(0, 200_000) + '…' : text }],
    isError: false,
  };
}

async function handle(msg) {
  const id = msg.id;
  const method = msg.method;

  if (id === undefined || id === null) {
    log(`notification: ${method}`);
    return;
  }

  switch (method) {
    case 'initialize':
      send({
        jsonrpc: '2.0',
        id,
        result: {
          protocolVersion: PROTOCOL_VERSION,
          capabilities: { tools: { listChanged: false } },
          serverInfo: { name: 'colanas-test', version: '1.0.0' },
        },
      });
      return;
    case 'ping':
      send({ jsonrpc: '2.0', id, result: {} });
      return;
    case 'tools/list':
      send({
        jsonrpc: '2.0',
        id,
        result: {
          tools: TOOLS.map((t) => ({
            name: t.name,
            description: t.description,
            inputSchema: t.inputSchema,
          })),
        },
      });
      return;
    case 'tools/call':
      try {
        send({ jsonrpc: '2.0', id, result: await handleToolsCall(msg) });
      } catch (e) {
        if (e && e.rpc) {
          send({ jsonrpc: '2.0', id, error: { code: e.rpcCode, message: e.message } });
        } else {
          send({
            jsonrpc: '2.0',
            id,
            result: {
              content: [{ type: 'text', text: `调用失败：${String((e && e.message) || e)}` }],
              isError: true,
            },
          });
        }
      }
      return;
    default:
      send({ jsonrpc: '2.0', id, error: { code: -32601, message: `method not found: ${method}` } });
  }
}

let buf = '';
let pending = 0;
let stdinEnded = false;

/** 测试工具可能跑几十秒，stdin 关了也要等收尾再退，否则响应会丢 */
function maybeExit() {
  if (!stdinEnded || pending > 0) return;
  for (const [, inst] of instances) {
    if (!inst.keepAlive) killTree(inst.pid);
  }
  process.exit(0);
}

process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buf += chunk;
  let idx = buf.indexOf('\n');
  while (idx >= 0) {
    const line = buf.slice(0, idx).trim();
    buf = buf.slice(idx + 1);
    if (line) {
      try {
        const msg = JSON.parse(line);
        pending += 1;
        handle(msg)
          .catch((e) =>
            send({
              jsonrpc: '2.0',
              id: msg && msg.id,
              error: { code: -32603, message: String((e && e.message) || e) },
            }),
          )
          .finally(() => {
            pending -= 1;
            maybeExit();
          });
      } catch {
        send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
      }
    }
    idx = buf.indexOf('\n');
  }
});
process.stdin.on('end', () => {
  stdinEnded = true;
  maybeExit();
});
log(`ready (root=${ROOT})`);
