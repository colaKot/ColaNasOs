#!/usr/bin/env node
'use strict';
/**
 * 批量运行 tool/check 下接入 `_backend.js` 的 smoke 脚本（默认 TS 内核；`--backend=rust` 跑 Rust 内核）。
 * 用法：node tool/check/smoke-matrix.js [--backend=rust] [--only=a,b] [--skip=c] [--timeout=180] [--json=out.json]
 */
const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const ROOT = path.resolve(__dirname, '..', '..');
const args = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = /^--([^=]+)=(.*)$/.exec(a);
  return m ? [m[1], m[2]] : [a.replace(/^--/, ''), '1'];
}));
const backend = args.backend || process.env.COLANAS_BACKEND || 'ts';
const timeoutMs = Number(args.timeout || 180) * 1000;
const dir = __dirname;
let files = fs.readdirSync(dir).filter((f) => f.endsWith('-smoke.js')).sort()
  .filter((f) => fs.readFileSync(path.join(dir, f), 'utf8').includes('_backend.js'));
if (args.only) {
  const set = new Set(args.only.split(',').map((s) => s.trim().replace(/-smoke(\.js)?$/, '')));
  files = files.filter((f) => set.has(f.replace('-smoke.js', '')));
}
if (args.skip) {
  const set = new Set(args.skip.split(',').map((s) => s.trim().replace(/-smoke(\.js)?$/, '')));
  files = files.filter((f) => !set.has(f.replace('-smoke.js', '')));
}
function runOne(file) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const child = spawn(process.execPath, [path.join(dir, file)], {
      cwd: ROOT,
      env: Object.assign({}, process.env, { COLANAS_BACKEND: backend }),
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let out = '';
    const onData = (c) => { out += String(c); if (out.length > 400000) out = out.slice(-200000); };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      try {
        if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
        else child.kill('SIGKILL');
      } catch { /* ignore */ }
    }, timeoutMs);
    child.on('exit', (code) => {
      clearTimeout(timer);
      const lines = out.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
      const summary = lines.filter((l) => /通过|passed|失败|FAIL|error/i.test(l)).slice(-2).join(' | ');
      resolve({ file, code, timedOut, ms: Date.now() - t0, ok: !timedOut && code === 0, summary: summary.slice(0, 260), tail: timedOut ? lines.slice(-4).join(' | ').slice(0, 500) : '' });
    });
    child.on('error', (e) => { clearTimeout(timer); resolve({ file, code: -1, timedOut, ms: Date.now() - t0, ok: false, summary: e.message, tail: '' }); });
  });
}
(async () => {
  console.log(`[smoke-matrix] backend=${backend} files=${files.length}`);
  const rows = [];
  for (const f of files) {
    const r = await runOne(f);
    rows.push(r);
    console.log(`${r.ok ? 'PASS' : 'FAIL'} ${f} ${(r.ms / 1000).toFixed(1)}s ${r.summary}${r.timedOut ? ' [TIMEOUT] ' + r.tail : ''}`);
  }
  const ok = rows.filter((r) => r.ok).length;
  console.log(`[smoke-matrix] ${ok}/${rows.length} passed backend=${backend}`);
  const failed = rows.filter((r) => !r.ok).map((r) => r.file);
  if (failed.length) console.log(`[smoke-matrix] failed: ${failed.join(', ')}`);
  if (args.json) fs.writeFileSync(args.json, JSON.stringify({ backend, at: new Date().toISOString(), total: rows.length, passed: ok, failed, rows }, null, 2));
  process.exit(ok === rows.length ? 0 : 1);
})();