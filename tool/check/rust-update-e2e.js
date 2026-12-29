#!/usr/bin/env node
'use strict';
/**
 * 真实更新端到端演练（离线包导入 → 重启切新版本 → 回滚 → 重启回旧版本）。
 *
 * 全部在临时目录隔离运行，使用真实 `tool/release/release.js --rust --no-delta --semver=1.16.0`
 * 产出的版本目录 + 真实生产签名密钥（`.keys/update-signing.pem`，公钥即内核内置 k2026a）：
 *   1) 复制 release shell + resources/rust 内核到临时 Program 目录，空数据目录首启 → 壳播种 D11500 并启动内核；
 *   2) 用 1.16.0 版本目录组装离线包（update.json/.sig + manifest.json/.sig + 全量文件）放进 data/update/inbox；
 *   3) POST /api/v1/system/update/offline → 断言 versions/D11600 齐全、current.json/boot.json 指向 D11600；
 *   4) 重启壳 → 断言 boot-decision ok D11600 且内核从 versions\\D11600\\kernel 启动；
 *   5) POST /api/v1/system/update/rollback → 断言指针回 D11500；重启壳 → 断言从 versions\\D11500 启动。
 *
 * 用法：node tool/check/rust-update-e2e.js [--work=<临时目录>] [--keep]
 * 报告：docs/design/rust-update-e2e.json；退出码 0 通过 / 1 失败 / 2 环境错误。
 */
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const http = require('node:http');
const crypto = require('node:crypto');
const { spawn, spawnSync } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');
const args = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = /^--([^=]+)=(.*)$/.exec(a);
  return m ? [m[1], m[2]] : [a.replace(/^--/, ''), '1'];
}));
const STAMP = Date.now().toString(36);
const WORK = path.resolve(args.work || path.join(os.tmpdir(), 'colanas-update-e2e-' + STAMP));
const KEEP = !!args.keep;
const OUT = args.out || path.join(ROOT, 'docs', 'design', 'rust-update-e2e.json');
const PORT = Number(args.port || (17800 + Math.floor(Math.random() * 300)));
const SECRET = 'update-e2e-secret-' + STAMP;
const SHELL_SRC = path.join(ROOT, 'Rust', 'target', 'release', 'ColaNasOs_Rust.exe');
const SERVER_SRC = path.join(ROOT, 'Rust', 'target', 'release', 'colanas-server_Rust.exe');
const RELEASE_JS = path.join(ROOT, 'tool', 'release', 'release.js');

const steps = [];
function record(name, ok, detail) {
  const s = { name, ok: !!ok, detail: typeof detail === 'string' ? detail : JSON.stringify(detail) };
  steps.push(s);
  console.log(`${s.ok ? ' ok ' : 'FAIL'} ${name}${s.ok ? '' : ' :: ' + s.detail}`);
  return s.ok;
}

function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    const a = path.join(src, ent.name), b = path.join(dst, ent.name);
    if (ent.isDirectory()) copyDir(a, b);
    else if (ent.isFile()) fs.copyFileSync(a, b);
  }
}

function httpJson(method, urlPath, payload, token) {
  return new Promise((resolve) => {
    const body = payload === undefined ? null : Buffer.from(JSON.stringify(payload));
    const headers = {};
    if (token) headers.authorization = 'Bearer ' + token;
    if (body) { headers['content-type'] = 'application/json'; headers['content-length'] = body.length; }
    const r = http.request({ host: '127.0.0.1', port: PORT, method, path: urlPath, headers }, (res) => {
      let text = '';
      res.on('data', (c) => { text += c; });
      res.on('end', () => {
        let json = null; try { json = JSON.parse(text); } catch { /* ignore */ }
        resolve({ status: res.statusCode, json, text: text.slice(0, 400) });
      });
    });
    r.on('error', (e) => resolve({ status: 0, json: null, text: e.message }));
    r.setTimeout(15000, () => r.destroy(new Error('timeout')));
    if (body) r.write(body);
    r.end();
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitReady(timeoutMs = 45000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const r = await httpJson('GET', '/ready');
    if (r.status === 200 && r.json && r.json.ok === true) return r.json;
    await sleep(300);
  }
  throw new Error('kernel not ready in ' + timeoutMs + 'ms');
}

function getToken() {
  // 内核侧未建用户时走 dev-token；shell 继承进程 env（COLANAS_DEV_TOKEN=1）
  return httpJson('POST', '/api/v1/auth/dev-token', { sub: 'qa_update_e2e', scopes: ['*'] }).then((r) => {
    if (r.status === 200 && r.json && r.json.token) return r.json.token;
    // 回退：自己签 HS256 JWT（内核 COLANAS_JWT_SECRET 同源）
    const b64 = (b) => Buffer.from(b).toString('base64').replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_');
    const now = Math.floor(Date.now() / 1000);
    const h = b64(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
    const p = b64(JSON.stringify({ sub: 'qa_update_e2e', scopes: ['*'], iat: now, exp: now + 3600 }));
    const sig = b64(crypto.createHmac('sha256', SECRET).update(`${h}.${p}`).digest());
    return `${h}.${p}.${sig}`;
  });
}

function readLifecycle(dataDir) {
  try {
    return fs.readFileSync(path.join(dataDir, 'logs', 'lifecycle.log'), 'utf8').trim().split('\n').filter(Boolean).map((l) => {
      try { return JSON.parse(l); } catch { return { raw: l }; }
    });
  } catch { return []; }
}

let shellProc = null;
let shellLog = '';
function startShell(dataDir, resourcesDir, programExe) {
  const env = Object.assign({}, process.env, {
    COLANAS_DATA_DIR: dataDir,
    COLANAS_RESOURCES_DIR: resourcesDir,
    COLANAS_SINGLE_INSTANCE_NAME: `ColaNasOs_Rust_E2E_${STAMP}_${Date.now()}`,
    COLANAS_NO_BROWSER: '1',
    COLANAS_DEV_TOKEN: '1',
    COLANAS_JWT_SECRET: SECRET,
    PORT: String(PORT),
  });
  delete env.COLANAS_RUST_SERVER_EXE;
  delete env.COLANAS_DEV_INSTANCE;
  const p = spawn(programExe, [], { cwd: path.dirname(programExe), env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  p.stdout.on('data', (c) => { shellLog += String(c); if (shellLog.length > 200000) shellLog = shellLog.slice(-100000); });
  p.stderr.on('data', (c) => { shellLog += String(c); if (shellLog.length > 200000) shellLog = shellLog.slice(-100000); });
  return p;
}

async function stopShell(dataDir, proc) {
  if (!proc) return;
  if (proc.pid) {
    try {
      fs.mkdirSync(path.join(dataDir, 'logs'), { recursive: true });
      fs.writeFileSync(path.join(dataDir, 'logs', `graceful-stop-${proc.pid}.flag`), String(Date.now()));
    } catch { /* ignore */ }
  }
  await sleep(2500);
  if (proc.exitCode === null) {
    spawnSync('taskkill', ['/PID', String(proc.pid), '/F'], { windowsHide: true });
  }
  await new Promise((r) => {
    if (proc.exitCode !== null) return r();
    const t = setTimeout(r, 5000);
    proc.once('exit', () => { clearTimeout(t); r(); });
  });
  // 等端口释放（内核随父进程退出，最多 8s）
  for (let i = 0; i < 26; i += 1) {
    const h = await httpJson('GET', '/ready');
    if (h.status === 0) break;
    await sleep(300);
  }
}

(async () => {
  if (!fs.existsSync(SHELL_SRC) || !fs.existsSync(SERVER_SRC)) throw new Error('missing release binaries (run cargo build --release -p colanas-shell -p colanas-server first)');
  fs.rmSync(WORK, { recursive: true, force: true });
  fs.mkdirSync(WORK, { recursive: true });
  const dataDir = path.join(WORK, 'data');
  const resourcesDir = path.join(WORK, 'Program', 'resources');
  const programExe = path.join(WORK, 'Program', 'ColaNasOs_Rust.exe');
  fs.mkdirSync(path.join(resourcesDir, 'rust'), { recursive: true });
  fs.copyFileSync(SHELL_SRC, programExe);
  fs.copyFileSync(SERVER_SRC, path.join(resourcesDir, 'rust', 'colanas-server_Rust.exe'));
  copyDir(path.join(ROOT, 'contracts'), path.join(resourcesDir, 'contracts'));
  console.log(`[update-e2e] work=${WORK} port=${PORT} shell=${path.basename(programExe)}`);

  // ---- 0. 造 1.16.0 真实发布目录（生产签名密钥） ----
  const releaseOut = path.join(WORK, 'release');
  const rel = spawnSync(process.execPath, [RELEASE_JS, `--out=${releaseOut}`, '--semver=1.16.0', '--rust', '--no-delta'], {
    cwd: ROOT, encoding: 'utf8', windowsHide: true, maxBuffer: 16 * 1024 * 1024,
  });
  record('release.build.11600', rel.status === 0, `status=${rel.status} ${String(rel.stderr || rel.stdout || '').trim().slice(-200)}`);
  if (rel.status !== 0) throw new Error('release build failed');
  const verDir = path.join(releaseOut, 'D11600');
  const manifest = JSON.parse(fs.readFileSync(path.join(verDir, 'manifest.json'), 'utf8'));
  const manifestFiles = Object.keys(manifest.files);
  record('release.manifest.layout', manifest.version === 11600 && manifestFiles.includes('kernel/colanas-server_Rust.exe') && manifestFiles.includes('contracts/locales.json') && manifestFiles.some((f) => f.startsWith('web/')),
    `version=${manifest.version} files=${manifestFiles.length}`);

  // ---- 1. 空数据目录首启：壳播种 D11500 ----
  shellProc = startShell(dataDir, resourcesDir, programExe);
  const r1 = await waitReady(45000);
  record('boot.seed.ready', r1.ok === true, `pid=${shellProc.pid} port=${PORT}`);
  let lc = readLifecycle(dataDir);
  const seedEvt = lc.find((e) => e.event === 'shell-seed-version-dir');
  const boot1 = lc.find((e) => e.event === 'boot-decision');
  const spawn1 = lc.find((e) => e.event === 'kernel-spawned');
  const bootHealthy1 = JSON.parse(fs.readFileSync(path.join(dataDir, 'boot.json'), 'utf8'));
  record('boot.seed.D11500', !!seedEvt && seedEvt.id === 'D11500' && !!boot1 && boot1.action && boot1.id === 'D11500' && !!spawn1 && String(spawn1.exe || '').replace(/\//g, '\\').includes('versions\\D11500\\kernel') && bootHealthy1.id === 'D11500' && bootHealthy1.attempts === 0 && !!bootHealthy1.healthyAt,
    { seed: seedEvt && seedEvt.id, boot: boot1 && { action: boot1.action, id: boot1.id, message: boot1.message }, spawn: spawn1 && spawn1.exe, healthyAt: bootHealthy1.healthyAt });

  // ---- 2. 组装真实离线包 ----
  const pkgName = 'pkg-D11600-' + STAMP;
  const inbox = path.join(dataDir, 'update', 'inbox', pkgName);
  fs.mkdirSync(path.join(inbox, 'files'), { recursive: true });
  fs.copyFileSync(path.join(releaseOut, 'update.json'), path.join(inbox, 'update.json'));
  fs.copyFileSync(path.join(releaseOut, 'update.json.sig'), path.join(inbox, 'update.json.sig'));
  fs.copyFileSync(path.join(verDir, 'manifest.json'), path.join(inbox, 'files', 'manifest.json'));
  fs.copyFileSync(path.join(verDir, 'manifest.json.sig'), path.join(inbox, 'files', 'manifest.json.sig'));
  for (const rel of manifestFiles) {
    const src = path.join(verDir, rel);
    const dst = path.join(inbox, 'files', rel);
    fs.mkdirSync(path.dirname(dst), { recursive: true });
    fs.copyFileSync(src, dst);
  }
  record('offline.pkg.assembled', true, `files=${manifestFiles.length} inbox=${pkgName}`);

  // ---- 3. 调离线导入 ----
  const token = await getToken();
  const imp = await httpJson('POST', '/api/v1/system/update/offline', { name: pkgName }, token);
  record('update.offline.import', imp.status === 200 && imp.json && imp.json.ok === true && imp.json.id === 'D11600', `${imp.status} ${imp.text}`);
  const d116 = path.join(dataDir, 'versions', 'D11600');
  const ptr = JSON.parse(fs.readFileSync(path.join(dataDir, 'versions', 'current.json'), 'utf8'));
  const bootAfter = JSON.parse(fs.readFileSync(path.join(dataDir, 'boot.json'), 'utf8'));
  record('update.versiondir.D11600', fs.existsSync(path.join(d116, 'version.json'))
    && fs.existsSync(path.join(d116, 'kernel', 'colanas-server_Rust.exe'))
    && fs.existsSync(path.join(d116, 'web', 'index.html'))
    && fs.existsSync(path.join(d116, 'contracts', 'locales.json'))
    && fs.existsSync(path.join(d116, 'manifest.json')),
    { ptr: ptr.id, boot: bootAfter.id });
  record('update.pointer.boot', ptr.id === 'D11600' && bootAfter.id === 'D11600', { ptr: ptr.id, boot: bootAfter.id });

  // ---- 4. 重启切 D11600 ----
  await stopShell(dataDir, shellProc);
  const lcBefore2 = readLifecycle(dataDir).length;
  shellProc = startShell(dataDir, resourcesDir, programExe);
  const r2 = await waitReady(45000);
  record('boot.switch.ready', r2.ok === true, `pid=${shellProc.pid}`);
  lc = readLifecycle(dataDir).slice(lcBefore2);
  const boot2 = lc.find((e) => e.event === 'boot-decision');
  const spawn2 = lc.find((e) => e.event === 'kernel-spawned');
  const bootHealthy2 = JSON.parse(fs.readFileSync(path.join(dataDir, 'boot.json'), 'utf8'));
  record('boot.switch.D11600', !!boot2 && boot2.action && boot2.id === 'D11600' && !!spawn2 && String(spawn2.exe || '').replace(/\//g, '\\').includes('versions\\D11600\\kernel') && bootHealthy2.id === 'D11600' && bootHealthy2.attempts === 0 && !!bootHealthy2.healthyAt,
    { boot: boot2 && { action: boot2.action, id: boot2.id, message: boot2.message }, spawn: spawn2 && spawn2.exe, healthyAt: bootHealthy2.healthyAt });

  // ---- 5. 回滚 + 重启回 D11500 ----
  const token2 = await getToken();
  const rb = await httpJson('POST', '/api/v1/system/update/rollback', {}, token2);
  record('update.rollback.api', rb.status === 200 && rb.json && rb.json.ok === true && rb.json.id === 'D11500', `${rb.status} ${rb.text}`);
  const ptr2 = JSON.parse(fs.readFileSync(path.join(dataDir, 'versions', 'current.json'), 'utf8'));
  const bootRb = JSON.parse(fs.readFileSync(path.join(dataDir, 'boot.json'), 'utf8'));
  record('update.rollback.pointer.boot', ptr2.id === 'D11500' && bootRb.id === 'D11500', { ptr: ptr2.id, boot: bootRb.id });

  await stopShell(dataDir, shellProc);
  const lcBefore3 = readLifecycle(dataDir).length;
  shellProc = startShell(dataDir, resourcesDir, programExe);
  const r3 = await waitReady(45000);
  record('boot.rollback.ready', r3.ok === true, `pid=${shellProc.pid}`);
  lc = readLifecycle(dataDir).slice(lcBefore3);
  const boot3 = lc.find((e) => e.event === 'boot-decision');
  const spawn3 = lc.find((e) => e.event === 'kernel-spawned');
  const bootHealthy3 = JSON.parse(fs.readFileSync(path.join(dataDir, 'boot.json'), 'utf8'));
  record('boot.rollback.D11500', !!boot3 && boot3.action && boot3.id === 'D11500' && !!spawn3 && String(spawn3.exe || '').replace(/\//g, '\\').includes('versions\\D11500\\kernel') && bootHealthy3.id === 'D11500' && bootHealthy3.attempts === 0 && !!bootHealthy3.healthyAt,
    { boot: boot3 && { action: boot3.action, id: boot3.id, message: boot3.message }, spawn: spawn3 && spawn3.exe, healthyAt: bootHealthy3.healthyAt });

  await stopShell(dataDir, shellProc);
  shellProc = null;
  const failed = steps.filter((s) => !s.ok);
  const report = {
    summary: {
      at: new Date().toISOString(),
      workDir: WORK,
      port: PORT,
      releaseSemver: '1.16.0',
      fromVersion: 'D11500',
      toVersion: 'D11600',
      total: steps.length,
      passed: steps.length - failed.length,
      failed: failed.length,
    },
    steps,
    lifecycleTail: readLifecycle(dataDir).slice(-16),
  };
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, JSON.stringify(report, null, 2));
  console.log(`[update-e2e] total=${report.summary.total} passed=${report.summary.passed} failed=${failed.length} report=${OUT}`);
  if (!KEEP) { try { fs.rmSync(WORK, { recursive: true, force: true }); } catch { /* ignore */ } }
  process.exit(failed.length ? 1 : 0);
})().catch(async (e) => {
  console.error('[update-e2e] fatal:', e && e.stack ? e.stack : e);
  try { if (shellProc) await stopShell(path.join(WORK, 'data'), shellProc); } catch { /* ignore */ }
  try { fs.writeFileSync(OUT, JSON.stringify({ summary: { at: new Date().toISOString(), error: String(e && e.message || e) }, steps }, null, 2)); } catch { /* ignore */ }
  process.exit(2);
});