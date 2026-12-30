#!/usr/bin/env node
/**
 * 最小「大库基线」压测（不带全套 k6 场景）。
 *
 * 流程：在 D:\colanas-qa\<runId> 生成合成照片 → 隔离内核扫描 → 三个场景：
 *   S-01 冷启动首屏探测：逐页顺序打一级 App / 相册关键接口，记录冷请求耗时
 *   S-02 相册读密集：10 轮循环打相册重接口，统计 P50 / P95
 *   S-03 缩略图并发：6 并发打 /files/thumb，观察并发下的延迟与状态码
 * 输出：docs/bench/server-bench-latest.json + 控制台摘要；run 目录内保留 watchdog.log 供归因。
 *
 * 用法（需 Electron 运行时跑 better-sqlite3）：
 *   npm run bench:server                 # 默认 2000 张合成照片
 *   npm run bench:server -- --count=10000
 *   node tool/qa/bench-server.js --keep  # 额外保留合成媒体（默认也保留，体积很小）
 *   COLANAS_BACKEND=rust node tool/qa/bench-server.js  # 对 Rust 内核跑同一基线（报告落 server-bench-rust-latest.json）
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { spawnSync } = require('node:child_process');

if (!process.versions.electron) {
  const exe = path.join(
    process.cwd(),
    'node_modules',
    'electron',
    'dist',
    process.platform === 'win32' ? 'electron.exe' : 'electron',
  );
  if (!fs.existsSync(exe)) {
    console.error('[FATAL] 找不到 electron，请先 npm install');
    process.exit(2);
  }
  const r = spawnSync(exe, [__filename, ...process.argv.slice(2)], {
    stdio: 'inherit',
    env: Object.assign({}, process.env, { ELECTRON_RUN_AS_NODE: '1' }),
  });
  process.exit(typeof r.status === 'number' ? r.status : 1);
}

const repoRoot = path.join(__dirname, '..', '..');
process.chdir(repoRoot);
const { QA_ROOT, assertIsolated } = require('./preflight-isolation');

const argOf = (name, dflt) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.split('=')[1] : dflt;
};
const COUNT = Math.max(100, Math.min(Number(argOf('count', '2000')) || 2000, 60000));

const runId = `bench-${new Date().toISOString().replace(/[-:TZ.]/g, '').slice(0, 14)}`;
const runRoot = path.join(QA_ROOT, runId);
const dataDir = path.join(runRoot, 'data');
const filesRoot = path.join(runRoot, 'media');
fs.mkdirSync(path.join(dataDir), { recursive: true });
fs.mkdirSync(path.join(filesRoot, 'album'), { recursive: true });

// 隔离环境（必须在 require 内核之前设置）
Object.assign(process.env, {
  COLANAS_DATA_DIR: dataDir,
  COLANAS_FILES_ROOT: filesRoot,
  COLANAS_QA_ROOT: QA_ROOT,
  PORT: '17788',
  COLANAS_JWT_SECRET: `qa-only-${runId}`,
  COLANAS_DEV_TOKEN: '1',
  COLANAS_LOG_FILE: '0',
  LOG_LEVEL: 'warn',
  COLANAS_LLM_DISABLED: '1',
  COLANAS_PHOTO_AI_DISABLED: '1',
  COLANAS_TTS_DISABLED: '1',
  COLANAS_VERIFY_INTERVAL_MS: '0',
  COLANAS_WATCH_COOLDOWN_MS: '0',
});
try {
  assertIsolated(process.env);
} catch (err) {
  console.error(String(err.message || err));
  process.exit(1);
}

// 默认 TS 内核（原行为）；`COLANAS_BACKEND=rust` 时走 _backend 的 Rust 子进程（报告落到 server-bench-rust-latest.json）
const { startKernel, backendName } = require(path.join(repoRoot, 'tool', 'check', '_backend.js'));
const IS_RUST = backendName() === 'rust';

// bench 量的是「发出去的 release 内核」：`_backend` 默认优先 debug 二进制（给门禁/单测用，
// 跑的是刚编的代码），debug 构造函数会慢一个量级 —— 2026-12-28 曾因此把 Rust 扫描
// 误记为 2x 慢（2571.8ms）；同机 release 实测反而比 TS 快（2026-12-30：1148 vs 1529ms）。
// 这里没显式给 COLANAS_RUST_BIN 时固定选 release，并把实际二进制写进报告与日志。
let rustBin = null;
if (IS_RUST) {
  if (!process.env.COLANAS_RUST_BIN) {
    for (const name of ['colanas-server.exe', 'colanas-server']) {
      const p = path.join(repoRoot, 'Rust', 'target', 'release', name);
      if (fs.existsSync(p)) {
        process.env.COLANAS_RUST_BIN = p;
        break;
      }
    }
  }
  rustBin = process.env.COLANAS_RUST_BIN || '（未指定，_backend 自动选择）';
  console.log(`[bench:server] rust bin=${rustBin}`);
}

/** 1x1 PNG（photo/exif 只校验 IHDR） */
const PNG_1PX = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);
const pad = (n, w) => String(n).padStart(w, '0');

function seedMedia() {
  const started = Date.now();
  const made = new Set();
  const rels = [];
  for (let i = 0; i < COUNT; i++) {
    const year = 2018 + (i % 9);
    const month = 1 + (i % 12);
    const dirRel = `album/${year}/${pad(month, 2)}`;
    const absDir = path.join(filesRoot, dirRel);
    if (!made.has(absDir)) {
      fs.mkdirSync(absDir, { recursive: true });
      made.add(absDir);
    }
    const rel = `${dirRel}/img_${pad(i + 1, 5)}.png`;
    const abs = path.join(filesRoot, rel);
    fs.writeFileSync(abs, PNG_1PX);
    const when = new Date(Date.UTC(year, month - 1, 1 + (i % 27), 8, 0, 0));
    fs.utimesSync(abs, when, when);
    rels.push({ rel, abs });
  }
  return { rels, ms: Date.now() - started };
}

function pct(sorted, p) {
  if (sorted.length === 0) return 0;
  const i = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[i];
}
const round1 = (n) => Math.round(n * 10) / 10;

(async () => {
  console.log(`[bench:server] runId=${runId} count=${COUNT} root=${runRoot}`);
  const seeded = seedMedia();
  console.log(`[bench:server] seed ${COUNT} files in ${seeded.ms}ms`);

  const k = await startKernel({ dataDir, filesRoot, port: 0, listen: false });
  const app = k.app;
  let exitCode = 0;
  try {
    const tokRes = await app.inject({
      method: 'POST',
      url: '/api/v1/auth/dev-token',
      payload: { sub: 'qa_admin', scopes: ['*'] },
    });
    const token = tokRes.json().token;
    if (!token) throw new Error('dev-token failed: ' + tokRes.body);
    const bearer = { authorization: 'Bearer ' + token };

    const call = async (method, url, payload) => {
      const t = performance.now();
      const r = await app.inject({ method, url, headers: bearer, payload });
      return { ms: round1(performance.now() - t), status: r.statusCode, bytes: r.body ? r.body.length : 0 };
    };

    const created = await call('POST', '/api/v1/photo/libraries', { name: 'Bench QA', path: 'album' });
    if (created.status !== 200) throw new Error(`create library failed: ${JSON.stringify(created)}`);
    const scan = await call('POST', '/api/v1/photo/scan', {});
    console.log(`[bench:server] scan ${JSON.stringify(scan)}`);
    const tl = await call('GET', '/api/v1/photo/timeline?limit=10');
    console.log(`[bench:server] timeline status=${tl.status} bytes=${tl.bytes}`);

    // S-01 冷启动首屏探测（顺序，各一次）
    const coldRoutes = [
      '/api/v1/photo/home/summary',
      '/api/v1/photo/timeline?limit=60',
      '/api/v1/photo/faces/clusters',
      '/api/v1/photo/scene-tags/summary',
      '/api/v1/photo/activities/summary',
      '/api/v1/photo/stats',
      '/api/v1/photo/memories',
      '/api/v1/video/home',
      '/api/v1/system/cache/info',
    ];
    const s01 = [];
    for (const url of coldRoutes) {
      const r = await call('GET', url);
      s01.push({ url, ...r });
    }
    console.log('[bench:server] S-01 冷启动首屏:');
    for (const r of s01) console.log(`  ${String(r.ms).padStart(8)}ms  ${r.status}  ${r.url}`);

    // S-02 相册读密集（10 轮 × 5 接口）
    const hotRoutes = [
      '/api/v1/photo/home/summary',
      '/api/v1/photo/timeline?limit=60',
      '/api/v1/photo/stats',
      '/api/v1/photo/scene-tags/summary',
      '/api/v1/photo/activities/summary',
    ];
    const perRoute = new Map(hotRoutes.map((u) => [u, []]));
    const allHot = [];
    for (let round = 0; round < 10; round++) {
      for (const url of hotRoutes) {
        const r = await call('GET', url);
        perRoute.get(url).push(r.ms);
        allHot.push(r.ms);
      }
    }
    const sortedHot = [...allHot].sort((a, b) => a - b);
    const s02 = {
      requests: allHot.length,
      p50: pct(sortedHot, 50),
      p95: pct(sortedHot, 95),
      max: sortedHot[sortedHot.length - 1] || 0,
      byRoute: [...perRoute.entries()].map(([url, arr]) => {
        const s = [...arr].sort((a, b) => a - b);
        return { url, p50: pct(s, 50), p95: pct(s, 95), max: s[s.length - 1] || 0 };
      }),
    };
    console.log(`[bench:server] S-02 相册读密集 P50=${s02.p50}ms P95=${s02.p95}ms max=${s02.max}ms`);

    // S-03 缩略图并发（6 并发 × 24 张）
    const thumbTargets = [];
    for (let i = 0; i < Math.min(24, seeded.rels.length); i++) thumbTargets.push(seeded.rels[i].rel);
    const s03Results = [];
    let cursor = 0;
    const worker = async () => {
      while (cursor < thumbTargets.length) {
        const rel = thumbTargets[cursor++];
        const url = `/api/v1/files/thumb?path=${encodeURIComponent(rel)}&size=320`;
        s03Results.push(await call('GET', url));
      }
    };
    await Promise.all(Array.from({ length: 6 }, () => worker()));
    const s03Ms = s03Results.map((r) => r.ms).sort((a, b) => a - b);
    const statusCount = {};
    for (const r of s03Results) statusCount[r.status] = (statusCount[r.status] || 0) + 1;
    const s03 = {
      requests: s03Results.length,
      concurrency: 6,
      p50: pct(s03Ms, 50),
      p95: pct(s03Ms, 95),
      max: s03Ms[s03Ms.length - 1] || 0,
      status: statusCount,
    };
    console.log(`[bench:server] S-03 缩略图并发 P50=${s03.p50}ms P95=${s03.p95}ms status=${JSON.stringify(statusCount)}`);

    // watchdog 阻塞统计（场景期间）
    let blocked = 0;
    let blockedMax = 0;
    const wlog = path.join(dataDir, 'watchdog.log');
    if (fs.existsSync(wlog)) {
      for (const line of fs.readFileSync(wlog, 'utf-8').trim().split('\n')) {
        try {
          const j = JSON.parse(line);
          if (j.msg === 'event loop blocked') {
            blocked += 1;
            blockedMax = Math.max(blockedMax, Number(j.maxMs) || 0);
          }
        } catch {
          /* ignore */
        }
      }
    }

    const report = {
      runId,
      at: new Date().toISOString(),
      backend: IS_RUST ? 'rust' : 'ts',
      ...(IS_RUST ? { rustBin } : {}),
      count: COUNT,
      seedMs: seeded.ms,
      scan,
      s01,
      s02,
      s03,
      watchdog: { blocked, blockedMaxMs: blockedMax },
      thresholds: {
        coldPageEntryMs: 1500,
        warmReadP95Ms: 800,
        watchdogBlockedWarnMs: 500,
        ok: {
          coldPageEntry: s01.every((r) => r.status < 500 && r.ms <= 1500),
          warmReadP95: s02.p95 <= 800,
          watchdogNoBlock500: blockedMax <= 500,
        },
      },
    };
    const benchDir = path.join(repoRoot, 'docs', 'bench');
    fs.mkdirSync(benchDir, { recursive: true });
    const latestPath = path.join(benchDir, IS_RUST ? 'server-bench-rust-latest.json' : 'server-bench-latest.json');
    fs.writeFileSync(latestPath, JSON.stringify(report, null, 2) + '\n', 'utf-8');
    console.log(`[bench:server] watchdog blocked=${blocked} maxMs=${blockedMax}; report -> ${latestPath}`);
    console.log(`[bench:server] thresholds ${JSON.stringify(report.thresholds.ok)}`);
  } catch (err) {
    console.error('[bench:server] FAILED', err && err.stack ? err.stack : err);
    exitCode = 1;
  } finally {
    try {
      await app.close();
    } catch {
      /* ignore */
    }
  }
  console.log(`[bench:server] run artifacts kept at ${runRoot}`);
  process.exit(exitCode);
})();