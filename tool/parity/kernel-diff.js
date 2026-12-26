#!/usr/bin/env node
/**
 * 内核对照（P0-T3/P1 验收）：
 *   ts 后端：startKernel({ dataDir, port: 0, listen: false }) → app.inject
 *   rust 后端：spawn Rust/target/{debug,release}/colanas-server_Rust.exe（PORT=0 → 读 stdout `LISTENING <port>`）→ fetch
 *
 * 同一批请求打两套内核，归一化易变字段（traceId / pid / token）后逐字段比对：
 *   status、content-type、响应体（JSON 语义相等 / 文本逐字节）
 *
 * 用法：
 *   node tool/parity/kernel-diff.js [--rust-bin=PATH] [--verbose]
 */
'use strict';

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const crypto = require('node:crypto');
const { spawn, spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');

// TS 后端需要 Electron 运行时（better-sqlite3 是 Electron ABI）
if (!process.versions.electron) {
  const exe = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
  if (!fs.existsSync(exe)) {
    console.error('[FATAL] electron not found; run npm install');
    process.exit(2);
  }
  const r = spawnSync(exe, [__filename, ...process.argv.slice(2)], {
    stdio: 'inherit',
    env: Object.assign({}, process.env, { ELECTRON_RUN_AS_NODE: '1' }),
  });
  process.exit(typeof r.status === 'number' ? r.status : 1);
}

const SECRET = 'test-secret-0123456789abcdef';
const TEMPLATE = path.join(os.tmpdir(), 'colanas-kernel-template', '0ac056b5acba5f6e');
const WEB_DIR = path.join(root, 'apps', 'colanas_os', 'build', 'web');

function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_');
}

function makeToken(scopes, sub = 'u1') {
  const now = Math.floor(Date.now() / 1000);
  const header = b64url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const body = b64url(JSON.stringify({ sub, scopes, iat: now, exp: now + 3600 }));
  const sig = b64url(crypto.createHmac('sha256', SECRET).update(`${header}.${body}`).digest());
  return `${header}.${body}.${sig}`;
}

const tokTasksRead = makeToken(['tasks:read']);
const tokTasksWrite = makeToken(['tasks:write']);
const tokEventsRead = makeToken(['events:read']);
const tokAdmin = makeToken(['*'], 'admin');

const requests = [
  { name: '401 no token', method: 'GET', url: '/api/v1/files/list' },
  { name: '401 unknown api no token', method: 'GET', url: '/api/v1/nope' },
  { name: '401 tasks no token', method: 'GET', url: '/api/v1/tasks' },
  { name: 'GET /nope → static index.html', method: 'GET', url: '/nope', rawText: true },
  { name: 'POST /nope → 404 json', method: 'POST', url: '/nope' },
  { name: 'dev-token bad json', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/json' }, body: '{bad' },
  { name: 'dev-token empty json', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/json' }, body: '' },
  { name: 'dev-token no ctype with body', method: 'POST', url: '/api/v1/auth/dev-token', body: 'x' },
  { name: 'dev-token form ctype', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'a=1' },
  { name: 'dev-token proto poison', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/json' }, body: '{"__proto__":{"a":1}}' },
  { name: 'dev-token ok', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ sub: 'u1', scopes: ['tasks:read'] }) },
  { name: 'dev-token defaults', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/json' }, body: '{}' },
  { name: 'dev-token text/plain body', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'text/plain' }, body: 'hello' },
  { name: 'events recent wrong scope', method: 'GET', url: '/api/v1/events/recent', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list limit=2', method: 'GET', url: '/api/v1/tasks?limit=2', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list limit=abc', method: 'GET', url: '/api/v1/tasks?limit=abc', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list state=pending', method: 'GET', url: '/api/v1/tasks?state=pending', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list bad token', method: 'GET', url: '/api/v1/tasks', headers: { authorization: 'Bearer abc.def.ghi' } },
  { name: 'task get missing', method: 'GET', url: '/api/v1/tasks/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'unknown api authed', method: 'GET', url: '/api/v1/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'unknown api authed POST', method: 'POST', url: '/api/v1/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks cancel no id', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': 'application/json' }, body: '{}' },
  { name: 'tasks cancel unknown id', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': 'application/json' }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'tasks cancel wrong scope', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksRead, 'content-type': 'application/json' }, body: '{}' },
  { name: 'tasks pause empty', method: 'POST', url: '/api/v1/tasks/pause', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': 'application/json' }, body: '{}' },
  { name: 'tasks resume empty', method: 'POST', url: '/api/v1/tasks/resume', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': 'application/json' }, body: '{}' },
  { name: 'events recent ok', method: 'GET', url: '/api/v1/events/recent', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent since=-1', method: 'GET', url: '/api/v1/events/recent?since=-1', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent limit=abc', method: 'GET', url: '/api/v1/events/recent?limit=abc', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent limit=101', method: 'GET', url: '/api/v1/events/recent?limit=101', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'ready', method: 'GET', url: '/ready' },
  { name: 'health', method: 'GET', url: '/health' },
  { name: 'HEAD health', method: 'HEAD', url: '/health' },
  { name: 'HEAD openapi', method: 'HEAD', url: '/openapi.json' },
  { name: 'openapi.json', method: 'GET', url: '/openapi.json', deepJson: true },
  { name: 'admin tasks list', method: 'GET', url: '/api/v1/tasks?limit=5', headers: { authorization: 'Bearer ' + tokAdmin } },
  { name: 'dev CORS preflight', method: 'OPTIONS', url: '/api/v1/tasks', headers: { origin: 'http://localhost:5173' }, headersOnly: true },
  { name: 'dev CORS simple', method: 'GET', url: '/health', headers: { origin: 'http://localhost:5173' }, corsCheck: true },
];

function norm(value) {
  if (Array.isArray(value)) return value.map(norm);
  if (value && typeof value === 'object') {
    const out = {};
    for (const k of Object.keys(value)) {
      if (k === 'traceId' || k === 'token') out[k] = `<${k}>`;
      else if (k === 'pid') out[k] = '<pid>';
      else out[k] = norm(value[k]);
    }
    return out;
  }
  return value;
}

function canonical(v) {
  if (Array.isArray(v)) return '[' + v.map(canonical).join(',') + ']';
  if (v && typeof v === 'object') {
    return '{' + Object.keys(v).sort().map((k) => JSON.stringify(k) + ':' + canonical(v[k])).join(',') + '}';
  }
  return JSON.stringify(v);
}

function interestingHeaders(headers) {
  const pick = [
    'content-type',
    'cache-control',
    'etag',
    'vary',
    'access-control-allow-origin',
    'access-control-allow-headers',
    'access-control-allow-methods',
    'access-control-expose-headers',
    'access-control-max-age',
    'content-encoding',
  ];
  const out = {};
  for (const k of pick) if (headers[k] !== undefined) out[k] = headers[k];
  return out;
}

async function startTs(dataDir) {
  process.env.COLANAS_LOG_FILE = '0';
  process.env.LOG_LEVEL = 'silent';
  process.env.COLANAS_DEV_TOKEN = '1';
  process.env.COLANAS_JWT_SECRET = SECRET;
  process.env.COLANAS_DEV_INSTANCE = '';
  process.env.COLANAS_KERNEL_TEMPLATE = TEMPLATE;
  delete process.env.COLANAS_WEB_DIR;
  process.chdir(root);
  const { startKernel } = require(path.join(root, 'dist', 'kernel', 'index.js'));
  const k = await startKernel({ dataDir, port: 0, listen: false });
  return {
    async request(r) {
      const headers = Object.assign({}, r.headers || {});
      if (r.deepJson) headers['accept-encoding'] = 'identity';
      const res = await k.app.inject({ method: r.method, url: r.url, headers, payload: r.body });
      return { status: res.statusCode, headers: res.headers, body: res.body };
    },
    async close() {
      await k.app.close();
    },
  };
}

function startRust(dataDir) {
  const binArg = process.argv.find((a) => a.startsWith('--rust-bin='));
  const bin = binArg
    ? binArg.slice('--rust-bin='.length)
    : path.join(root, 'Rust', 'target', 'debug', 'colanas-server_Rust.exe');
  if (!fs.existsSync(bin)) throw new Error('rust binary not found: ' + bin);
  const env = Object.assign({}, process.env, {
    COLANAS_DATA_DIR: dataDir,
    PORT: '0',
    COLANAS_DEV_TOKEN: '1',
    COLANAS_JWT_SECRET: SECRET,
    COLANAS_CONTRACTS_DIR: path.join(root, 'contracts'),
    COLANAS_LOG_FILE: '0',
    LOG_LEVEL: 'warn',
    COLANAS_KERNEL_TEMPLATE: fs.existsSync(TEMPLATE) ? TEMPLATE : '',
    COLANAS_WEB_DIR: WEB_DIR,
  });
  delete env.COLANAS_DEV_INSTANCE;
  const child = spawn(bin, ['serve'], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (d) => (stderr += d.toString()));
  return new Promise((resolve, reject) => {
    let buf = '';
    let settled = false;
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        child.kill();
        reject(new Error('rust server did not start in 20s; stderr=' + stderr.slice(0, 2000)));
      }
    }, 20000);
    child.stdout.on('data', (d) => {
      buf += d.toString();
      const m = /LISTENING (\d+)/.exec(buf);
      if (m && !settled) {
        settled = true;
        clearTimeout(timer);
        const port = Number(m[1]);
        resolve({
          port,
          async request(r) {
            const headers = Object.assign({}, r.headers || {});
            const init = { method: r.method, headers, redirect: 'manual' };
            if (r.body !== undefined && r.method !== 'GET' && r.method !== 'HEAD') {
              // fetch 会给字符串 body 自动补 text/plain；用 Buffer 保持「无 Content-Type 但有 body」的原样
              const hasCtype = Object.keys(headers).some((k) => k.toLowerCase() === 'content-type');
              init.body = hasCtype ? r.body : Buffer.from(r.body);
            }
            const res = await fetch(`http://127.0.0.1:${port}${r.url}`, init);
            const text = await res.text();
            const h = {};
            res.headers.forEach((v, k) => (h[k.toLowerCase()] = v));
            return { status: res.status, headers: h, body: text };
          },
          async close() {
            child.kill();
          },
        });
      }
    });
    child.on('exit', (code) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`rust server exited early code=${code}; stderr=${stderr.slice(0, 2000)}`));
      }
    });
  });
}

function compareOne(spec, a, b) {
  const diffs = [];
  if (a.status !== b.status) diffs.push(`status ts=${a.status} rust=${b.status}`);
  const ctA = a.headers['content-type'] || '';
  const ctB = b.headers['content-type'] || '';
  if (ctA !== ctB) diffs.push(`content-type ts=${ctA} rust=${ctB}`);

  if (!spec.headersOnly && !spec.corsCheck) {
    const isJson = ctA.includes('application/json') && ctB.includes('application/json');
    if (spec.deepJson && isJson) {
      try {
        const ja = JSON.parse(a.body);
        const jb = JSON.parse(b.body);
        if (canonical(ja) !== canonical(jb)) {
          // find first differing path
          const d = firstJsonDiff(ja, jb, '$');
          diffs.push('json diff at ' + (d || '?'));
        }
      } catch (e) {
        diffs.push('json parse: ' + e.message);
      }
    } else if (isJson && a.body.length > 0 && b.body.length > 0) {
      const ja = norm(JSON.parse(a.body));
      const jb = norm(JSON.parse(b.body));
      if (canonical(ja) !== canonical(jb)) {
        const d = firstJsonDiff(ja, jb, '$');
        diffs.push('json diff at ' + (d || '?'));
      }
    } else if (spec.rawText || !isJson) {
      if (a.body !== b.body) {
        diffs.push(`text body differs ts.len=${a.body.length} rust.len=${b.body.length} ts.head=${JSON.stringify(a.body.slice(0, 120))} rust.head=${JSON.stringify(b.body.slice(0, 120))}`);
      }
    }
  }
  if (spec.corsCheck || spec.headersOnly) {
    const ha = interestingHeaders(a.headers);
    const hb = interestingHeaders(b.headers);
    if (canonical(ha) !== canonical(hb)) diffs.push(`headers ts=${JSON.stringify(ha)} rust=${JSON.stringify(hb)}`);
  }
  return diffs;
}

function firstJsonDiff(a, b, p) {
  if (typeof a !== typeof b) return `${p}: type ts=${typeof a} rust=${typeof b} (${JSON.stringify(a)} vs ${JSON.stringify(b)})`;
  if (a === null || b === null || typeof a !== 'object') {
    return a === b ? null : `${p}: ts=${JSON.stringify(a)} rust=${JSON.stringify(b)}`;
  }
  if (Array.isArray(a) !== Array.isArray(b)) return `${p}: array vs object`;
  if (Array.isArray(a)) {
    if (a.length !== b.length) return `${p}: len ts=${a.length} rust=${b.length}`;
    for (let i = 0; i < a.length; i++) {
      const d = firstJsonDiff(a[i], b[i], `${p}[${i}]`);
      if (d) return d;
    }
    return null;
  }
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const k of keys) {
    if (!(k in a)) return `${p}.${k}: missing in ts`;
    if (!(k in b)) return `${p}.${k}: missing in rust`;
    const d = firstJsonDiff(a[k], b[k], `${p}.${k}`);
    if (d) return d;
  }
  return null;
}

(async () => {
  const tsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-diff-ts-'));
  const rsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-diff-rs-'));
  const ts = await startTs(tsDir);
  let rs;
  try {
    rs = await startRust(rsDir);
  } catch (e) {
    console.error('[FATAL]', e.message);
    await ts.close();
    process.exit(1);
  }
  let failed = 0;
  const verbose = process.argv.includes('--verbose');
  for (const spec of requests) {
    let a, b;
    try {
      a = await ts.request(spec);
      b = await rs.request(spec);
    } catch (e) {
      failed++;
      console.log(`[ERR ] ${spec.name}: ${e.message}`);
      continue;
    }
    const diffs = compareOne(spec, a, b);
    if (diffs.length === 0) {
      console.log(`[OK  ] ${spec.name}`);
    } else {
      failed++;
      console.log(`[DIFF] ${spec.name}`);
      for (const d of diffs.slice(0, 4)) console.log('       ' + d);
      if (verbose) {
        console.log('       ts  :', a.status, JSON.stringify(a.body).slice(0, 400));
        console.log('       rust:', b.status, JSON.stringify(b.body).slice(0, 400));
      }
    }
  }
  await ts.close();
  await rs.close();
  for (const d of [tsDir, rsDir]) {
    try {
      fs.rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    } catch {}
  }
  console.log(`[summary] ${requests.length - failed}/${requests.length} matched`);
  process.exit(failed ? 1 : 0);
})().catch((e) => {
  console.error('[FATAL]', e);
  process.exit(1);
});