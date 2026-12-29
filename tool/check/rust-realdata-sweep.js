#!/usr/bin/env node
'use strict';
/**
 * R3-5 实库只读全接口复测（OpenAPI 全部 GET 操作）。
 *
 * 用真实用户数据库的**副本**启动 Rust 内核（不改动原库），用管理员 JWT 逐条请求 OpenAPI 里
 * 的 225 条 GET 操作，记录 status / 耗时 / 响应字节；只要出现 5xx 或连接错误即视为失败。
 * 流式响应最多读 64KB 即断开，避免下载大文件。
 *
 * 用法：node tool/check/rust-realdata-sweep.js --data=<复制的数据目录> [--bin=<exe>] [--out=report.json] [--token-sub=<uid>]
 * 退出码：0 全通过（无 5xx/error）；1 有失败。
 */
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');
const args = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = /^--([^=]+)=(.*)$/.exec(a);
  return m ? [m[1], m[2]] : [a.replace(/^--/, ''), '1'];
}));
const DATA = args.data || process.env.COLANAS_REALDATA_DIR;
if (!DATA || !fs.existsSync(path.join(DATA, 'colanas.sqlite'))) {
  console.error('missing --data=<dir containing colanas.sqlite copy>');
  process.exit(2);
}
const BIN = args.bin || (fs.existsSync(path.join(ROOT, 'Rust', 'target', 'release', 'colanas-server_Rust.exe'))
  ? path.join(ROOT, 'Rust', 'target', 'release', 'colanas-server_Rust.exe')
  : path.join(ROOT, 'Rust', 'target', 'debug', 'colanas-server_Rust.exe'));
const OUT = args.out || path.join(ROOT, 'docs', 'design', 'rust-realdata-sweep.json');
const SECRET = 'realdata-sweep-secret';
const TIMEOUT_MS = Number(args.timeout || 30000);

function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_');
}
function makeToken(sub, scopes) {
  const now = Math.floor(Date.now() / 1000);
  const h = b64url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const b = b64url(JSON.stringify({ sub, scopes, iat: now, exp: now + 7200 }));
  const sig = b64url(crypto.createHmac('sha256', SECRET).update(`${h}.${b}`).digest());
  return `${h}.${b}.${sig}`;
}

function collectSamples() {
  const out = {};
  try {
    const { DatabaseSync } = require('node:sqlite');
    const db = new DatabaseSync(path.join(DATA, 'colanas.sqlite'), { readOnly: true });
    const tables = db.prepare("select name from sqlite_master where type='table'").all().map((r) => r.name);
    const pick = (t, col) => {
      if (!tables.includes(t)) return undefined;
      try {
        const row = db.prepare(`select "${col}" as v from "${t}" limit 1`).get();
        return row ? String(row.v) : undefined;
      } catch { return undefined; }
    };
    const map = {
      photoId: pick('photo_items', 'id'),
      photoItemId: pick('photo_items', 'id'),
      albumId: pick('photo_albums', 'id') || pick('photo_items', 'album_id'),
      videoId: pick('video_items', 'id'),
      musicId: pick('music_tracks', 'id') || pick('music_items', 'id'),
      trackId: pick('music_tracks', 'id') || pick('music_items', 'id'),
      taskId: pick('tasks', 'id'),
      fileId: pick('files_meta', 'id'),
      userId: pick('auth_users', 'id'),
      clusterId: pick('photo_faces', 'cluster_id'),
      faceId: pick('photo_faces', 'id'),
      id: pick('auth_users', 'id'),
    };
    for (const [k, v] of Object.entries(map)) if (v) out[k] = v;
    const firstUser = db.prepare("select id, scopes from auth_users where disabled = 0 order by (scopes like '%\"*\"%') desc, last_login_at desc limit 1").get();
    if (firstUser) out.__sub = firstUser.id;
    db.close();
  } catch (e) {
    console.error('collectSamples failed:', e.message);
  }
  return out;
}

function fillPath(p, samples) {
  return p.replace(/\{([^}]+)\}/g, (_, k) => {
    const v = samples[k] || samples.id || 'x';
    return encodeURIComponent(v);
  });
}

function request(port, method, urlPath, headers) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    let bytes = 0;
    let done = false;
    const finish = (r) => { if (!done) { done = true; resolve(r); } };
    const req = http.request({ host: '127.0.0.1', port, method, path: urlPath, headers }, (res) => {
      res.on('data', (c) => {
        bytes += c.length;
        if (bytes > 65536) { res.destroy(); }
      });
      res.on('end', () => finish({ status: res.statusCode, ms: Date.now() - t0, bytes }));
      res.on('close', () => finish({ status: res.statusCode, ms: Date.now() - t0, bytes }));
      res.on('error', () => finish({ status: res.statusCode, ms: Date.now() - t0, bytes }));
    });
    req.setTimeout(TIMEOUT_MS, () => { req.destroy(new Error('timeout')); });
    req.on('error', (e) => finish({ error: e.message, ms: Date.now() - t0, bytes }));
    req.end();
  });
}

async function main() {
  const samples = collectSamples();
  const sub = args['token-sub'] || samples.__sub;
  if (!sub) throw new Error('no auth user found in DB');
  const token = makeToken(sub, ['*']);
  const spec = JSON.parse(fs.readFileSync(path.join(ROOT, 'contracts', 'openapi.json'), 'utf8'));
  const ops = [];
  for (const [p, item] of Object.entries(spec.paths)) {
    if (item.get) ops.push(p);
  }
  // 跳过纯 WebSocket 升级端点（HTTP GET 无意义）
  const skip = new Set(['/api/v1/system/terminal/ws']);
  const targets = ops.filter((p) => !skip.has(p)).map((p) => fillPath(p, samples));

  const env = Object.assign({}, process.env, {
    COLANAS_DATA_DIR: DATA,
    PORT: '0',
    COLANAS_JWT_SECRET: SECRET,
    COLANAS_CONTRACTS_DIR: path.join(ROOT, 'contracts'),
    COLANAS_LOG_FILE: '0',
    LOG_LEVEL: 'warn',
    COLANAS_TASK_CONCURRENCY: '4',
  });
  delete env.COLANAS_DEV_TOKEN;
  delete env.COLANAS_DEV_INSTANCE;
  delete env.COLANAS_KERNEL_TEMPLATE;
  const child = spawn(BIN, ['serve'], { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let outBuf = '';
  let errBuf = '';
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('kernel start timeout\n' + errBuf.slice(-2000))), 60000);
    const onData = (c) => {
      const s = String(c);
      outBuf += s;
      const m = /^LISTENING (\d+)/m.exec(outBuf);
      if (m) { clearTimeout(timer); resolve(Number(m[1])); }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', (c) => { errBuf += String(c); });
    child.on('exit', (code) => { clearTimeout(timer); reject(new Error('kernel exited early code=' + code + '\n' + errBuf.slice(-2000))); });
  });
  console.log(`[sweep] kernel pid=${child.pid} port=${port} binary=${path.basename(BIN)} GET ops=${targets.length} sub=${sub}`);
  const results = [];
  const failures = [];
  for (const url of targets) {
    const r = await request(port, 'GET', url, { authorization: 'Bearer ' + token });
    const row = { url, status: r.status || 0, ms: r.ms, bytes: r.bytes, error: r.error || '' };
    results.push(row);
    const bad = r.error || (r.status >= 500);
    if (bad) failures.push(row);
    if (bad || args.verbose) console.log(`${bad ? 'FAIL' : ' ok '} ${r.error ? 'ERR ' + r.error : r.status} ${r.ms}ms ${url}`);
  }
  try { child.kill(); } catch { /* ignore */ }
  const byStatus = {};
  for (const r of results) byStatus[r.error ? 'error:' + r.error : String(r.status)] = (byStatus[r.error ? 'error:' + r.error : String(r.status)] || 0) + 1;
  const summary = {
    at: new Date().toISOString(),
    binary: BIN,
    dataDir: DATA,
    sub,
    total: results.length,
    failed: failures.length,
    byStatus,
  };
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, JSON.stringify({ summary, failures, results }, null, 2));
  console.log(`[summary] total=${summary.total} failed=${summary.failed} byStatus=${JSON.stringify(byStatus)}`);
  console.log(`[report] ${OUT}`);
  if (failures.length) {
    for (const f of failures) console.log(`[FAIL] ${f.error || f.status} ${f.url}`);
  }
  process.exit(failures.length ? 1 : 0);
}

main().catch((e) => { console.error('[sweep] fatal:', e && e.stack || e); process.exit(2); });