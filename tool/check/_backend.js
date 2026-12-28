#!/usr/bin/env node
'use strict';
/**
 * R3-1 双后端兼容层：`startKernel()` 可在 TS 内核与 Rust 内核之间切换。
 *
 * 默认（未设 COLANAS_BACKEND 或 =ts）：原样委托 `dist/kernel/index.startKernel`，行为零变化。
 * `COLANAS_BACKEND=rust`：启动 `Rust/target/{release,debug}/colanas-server_Rust.exe serve`（随机端口），
 * 返回与 TS kernel 形状兼容的对象：
 *   - `app.inject(req)`：把 Fastify inject 请求转成真实 HTTP 请求，响应提供 statusCode/headers/body/json()/rawPayload；
 *   - `app.close()` / `k.close()`：杀掉 Rust 内核进程；
 *   - `k.db`（Kysely + better-sqlite3 直连同一 SQLite 文件，只用于测试夹具/断言）与 `k.handle.raw`（better-sqlite3 原始句柄）；
 *   - `k.config.get/set`：直接读写 config 表；set 后自动重启 Rust 内核对齐其内存缓存（TS 为共享内存缓存）；
 *   - `k.media.available()`、`k.queue.registered()` 的只读兼容实现。
 * 依赖 TS 内部实现的 `k.queue` 写操作（register/enqueue/claim/recover/stop）不支持，会抛出明确错误。
 *
 * 环境变量：COLANAS_BACKEND=rust|ts；COLANAS_RUST_BIN 可指定 exe；COLANAS_RUST_START_TIMEOUT_MS 启动超时（默认 90000）。
 */
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { spawn, spawnSync } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');

function backendName() {
  return String(process.env.COLANAS_BACKEND || 'ts').toLowerCase() === 'rust' ? 'rust' : 'ts';
}

function findRustBin() {
  if (process.env.COLANAS_RUST_BIN && fs.existsSync(process.env.COLANAS_RUST_BIN)) return process.env.COLANAS_RUST_BIN;
  // 默认优先 debug：verify-rust 跑的是 debug 二进制，避免测试打到上一次 release 的旧代码。
  // 需要指定时用 COLANAS_RUST_BIN 显式覆盖。
  for (const prof of ['debug', 'release']) {
    for (const name of ['colanas-server_Rust.exe', 'colanas-server_Rust']) {
      const p = path.join(ROOT, 'Rust', 'target', prof, name);
      if (fs.existsSync(p)) return p;
    }
  }
  throw new Error('[backend:rust] 找不到 colanas-server_Rust 可执行文件，请先构建 Rust 工作区');
}

function killTree(child) {
  if (!child || child.exitCode !== null) return;
  try {
    if (process.platform === 'win32') {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    } else {
      child.kill('SIGKILL');
    }
  } catch { /* ignore */ }
}

function openSqlite(dataDir) {
  const Database = require(path.join(ROOT, 'node_modules', 'better-sqlite3'));
  const db = new Database(path.join(dataDir, 'colanas.sqlite'));
  db.pragma('busy_timeout = 5000');
  return db;
}

function makeKysely(db) {
  const { Kysely, SqliteDialect } = require(path.join(ROOT, 'node_modules', 'kysely'));
  return new Kysely({
    dialect: new SqliteDialect({ database: db, timeout: 5000 }),
  });
}

async function startRustKernel(options = {}) {
  const dataDir = options.dataDir;
  if (!dataDir) throw new Error('[backend:rust] startKernel 需要 dataDir');
  fs.mkdirSync(dataDir, { recursive: true });
  const filesRoot = options.filesRoot || process.env.COLANAS_FILES_ROOT || path.join(path.dirname(dataDir), 'files');
  fs.mkdirSync(filesRoot, { recursive: true });
  process.env.COLANAS_FILES_ROOT = filesRoot;
  const bin = findRustBin();
  const timeoutMs = Number(process.env.COLANAS_RUST_START_TIMEOUT_MS || 90000);
  let child = null;
  let port = 0;
  let stopped = false;
  let stderrBuf = '';
  let stdoutBuf = '';
  /** 可热更新的子进程环境（对应 TS 同进程 `process.env` 运行期改动，如 COLANAS_TTS_DISABLED）。 */
  const extraEnv = {};

  function launch() {
    return new Promise((resolve, reject) => {
      stderrBuf = '';
      stdoutBuf = '';
      const env = Object.assign({}, process.env, {
        COLANAS_DATA_DIR: dataDir,
        PORT: '0',
        COLANAS_CONTRACTS_DIR: path.join(ROOT, 'contracts'),
        COLANAS_LOG_FILE: process.env.COLANAS_LOG_FILE || '0',
        LOG_LEVEL: process.env.LOG_LEVEL || 'warn',
        COLANAS_KERNEL_TEMPLATE: process.env.COLANAS_KERNEL_TEMPLATE || '',
        COLANAS_FILES_ROOT: filesRoot,
      }, extraEnv);
      if (!env.COLANAS_JWT_SECRET) env.COLANAS_JWT_SECRET = 'test-secret-0123456789abcdef';
      child = spawn(bin, ['serve'], { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
      let settled = false;
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        killTree(child);
        reject(new Error(`[backend:rust] 内核启动超时（${timeoutMs}ms）\n${stderrBuf.slice(-1500)}\n${stdoutBuf.slice(-1500)}`));
      }, timeoutMs);
      const onData = (c) => {
        stdoutBuf += String(c);
        const m = /^LISTENING (\d+)/m.exec(stdoutBuf);
        if (m && !settled) {
          settled = true;
          clearTimeout(timer);
          port = Number(m[1]);
          unrefChild();
          resolve();
        }
        if (stdoutBuf.length > 200000) stdoutBuf = stdoutBuf.slice(-50000);
      };
      child.stdout.on('data', onData);
      child.stderr.on('data', (c) => {
        stderrBuf += String(c);
        if (stderrBuf.length > 200000) stderrBuf = stderrBuf.slice(-50000);
      });
      // 就绪后 unref，避免不调用 close() 的脚本被管道句柄挂住；进程退出钩子兜底杀掉内核树，防止残留进程
      const unrefChild = () => {
        try { child.unref(); } catch { /* ignore */ }
        try { child.stdout.unref?.(); } catch { /* ignore */ }
        try { child.stderr.unref?.(); } catch { /* ignore */ }
      };
      process.once('exit', () => { if (child) killTree(child); });
      child.on('error', (e) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(new Error('[backend:rust] 启动失败: ' + e.message));
      });
      child.on('exit', (code) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(new Error(`[backend:rust] 内核提前退出 code=${code}\n${stderrBuf.slice(-1500)}\n${stdoutBuf.slice(-1500)}`));
      });
    });
  }

  await launch();
  const db = openSqlite(dataDir);
  const kysely = makeKysely(db);

  async function inject(req = {}) {
    const method = String(req.method || 'GET').toUpperCase();
    let urlPath = String(req.url || '/');
    // 统一做一次 URL 规范化：与 Fastify inject 一样接受未转义的中文/空格路径（Rust HTTP 客户端要求合法 URI）
    try {
      const u = new URL(urlPath, 'http://127.0.0.1');
      urlPath = u.pathname + u.search;
    } catch { /* 保留原样 */ }
    // 适配：TS 内核与测试同进程，/system/processes/kill 传 process.pid 会被内核识别为“自身”并 400；
    // Rust 内核是独立进程，会把测试进程当成普通进程杀掉。这里在兼容层对测试进程自身 pid 返回同样的 400。
    if (method === 'POST' && urlPath.split('?')[0] === '/api/v1/system/processes/kill' && req.payload && typeof req.payload === 'object' && req.payload.pid === process.pid) {
      const text = JSON.stringify({ ok: false, error: '不能终止内核自身进程' });
      const raw = Buffer.from(text);
      return { statusCode: 400, status: 400, headers: { 'content-type': 'application/json; charset=utf-8' }, body: text, rawPayload: raw, payload: raw, json() { return JSON.parse(text); }, text() { return text; } };
    }
    const headers = {};
    for (const [k, v] of Object.entries(req.headers || {})) {
      if (v === undefined || v === null) continue;
      headers[k.toLowerCase()] = v;
    }
    let body = null;
    const p = req.payload;
    if (p !== undefined && p !== null) {
      if (Buffer.isBuffer(p)) body = p;
      else if (typeof p === 'string') body = Buffer.from(p);
      else if (p instanceof Uint8Array) body = Buffer.from(p);
      else {
        body = Buffer.from(JSON.stringify(p));
        if (!headers['content-type']) headers['content-type'] = 'application/json';
      }
      headers['content-length'] = String(body.length);
    }
    return new Promise((resolve, reject) => {
      const r = http.request({ host: '127.0.0.1', port, method, path: urlPath, headers }, (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const raw = Buffer.concat(chunks);
          const text = raw.toString('utf8');
          if (process.env.COLANAS_BACKEND_DEBUG) console.error(`[backend:rust] ${method} ${urlPath} -> ${res.statusCode}`);
          resolve({
            statusCode: res.statusCode,
            status: res.statusCode,
            headers: res.headers,
            body: text,
            rawPayload: raw,
            payload: raw,
            json() { return JSON.parse(text); },
            text() { return text; },
          });
        });
        res.on('error', reject);
      });
      r.on('error', reject);
      if (body && body.length) r.write(body);
      r.end();
    });
  }

  async function stop() {
    if (stopped) return;
    stopped = true;
    const c = child;
    child = null;
    if (c) {
      await new Promise((resolve) => {
        if (c.exitCode !== null) return resolve();
        const t = setTimeout(() => { killTree(c); resolve(); }, 4000);
        c.once('exit', () => { clearTimeout(t); resolve(); });
        try { killTree(c); } catch { clearTimeout(t); resolve(); }
      });
    }
    try { await kysely.destroy(); } catch { /* ignore */ }
    try { db.close(); } catch { /* ignore */ }
  }

  async function restart() {
    const c = child;
    child = null;
    stopped = false;
    if (c && c.exitCode === null) {
      killTree(c);
      await new Promise((resolve) => {
        const t = setTimeout(resolve, 3000);
        c.once('exit', () => { clearTimeout(t); resolve(); });
      });
    }
    await launch();
  }

  /** 模拟 TS 同进程运行期改 process.env：更新子进程环境并重启 Rust 内核。 */
  async function restartWithEnv(patch = {}) {
    for (const [k, v] of Object.entries(patch || {})) {
      if (v === undefined || v === null) delete extraEnv[k];
      else extraEnv[k] = String(v);
    }
    await restart();
  }

  const app = {
    inject,
    async close() { await stop(); },
    async listen() { return `http://127.0.0.1:${port}`; },
    async ready() { return `http://127.0.0.1:${port}`; },
    server: { address() { return { address: '127.0.0.1', family: 'IPv4', port }; } },
  };

  const config = {
    async get(key) {
      const row = db.prepare('select value from config where key = ?').get(key);
      if (!row) return undefined;
      try { return JSON.parse(row.value); } catch { return undefined; }
    },
    async set(key, value) {
      const v = JSON.stringify(value === undefined ? null : value);
      db.prepare('insert into config (key, value, updated_at) values (?, ?, ?) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at')
        .run(key, v, Date.now());
      await restart();
    },
    async all() {
      const out = {};
      for (const row of db.prepare('select key, value from config').all()) {
        try { out[row.key] = JSON.parse(row.value); } catch { /* skip */ }
      }
      return out;
    },
  };

  const media = {
    available() { return true; },
    pid: undefined,
  };

  const RUST_TASK_TYPES = [
    'files.index', 'music.scan', 'offline.encode', 'photo.ai.scan', 'photo.scan',
    'pt.download-sync', 'pt.favorite-scan', 'pt.subscription',
    'video.scan', 'video.scrape.auto', 'video.scrape.progress', 'video.subtitle.fetch',
    'video.trickplay', 'video.trickplay.relocate', 'video.items.delete',
    'video.actor.avatarCache', 'video.actor.gfriendsThumbs', 'video.actor.profile',
    'video.actor.thumbs', 'video.actor.tmdbThumbs',
  ];
  const queue = {
    registered() { return RUST_TASK_TYPES.slice(); },
    register() { throw new Error('[backend:rust] k.queue.register 依赖 TS 内部实现，Rust 后端不支持'); },
    async enqueue() { throw new Error('[backend:rust] k.queue.enqueue 依赖 TS 内部实现，Rust 后端不支持'); },
    async claim() { throw new Error('[backend:rust] k.queue.claim 依赖 TS 内部实现，Rust 后端不支持'); },
    async get() { throw new Error('[backend:rust] k.queue.get 依赖 TS 内部实现，Rust 后端不支持'); },
    async recover() { throw new Error('[backend:rust] k.queue.recover 依赖 TS 内部实现，Rust 后端不支持'); },
    async stop() { throw new Error('[backend:rust] k.queue.stop 依赖 TS 内部实现，Rust 后端不支持'); },
  };

  const k = {
    app,
    db: kysely,
    handle: { raw: db },
    config,
    media,
    queue,
    restartWithEnv,
    get port() { return port; },
    async close() { await stop(); },
  };
  return k;
}

async function startKernel(options) {
  if (backendName() === 'rust') return startRustKernel(options);
  const { startKernel: tsStart } = require(path.join(ROOT, 'dist', 'kernel', 'index'));
  return tsStart(options);
}

module.exports = { startKernel, backendName, ROOT };