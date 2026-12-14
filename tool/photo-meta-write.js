#!/usr/bin/env node
/**
 * 把 AI 描述写成照片旁的 XMP 旁车（不动照片本体）。
 *
 * 用法：
 *   node tool/photo-meta-write.js --dry-run                只看会写多少、写在哪
 *   node tool/photo-meta-write.js --library gexuan         只写葛玄库（也认库 id）
 *   node tool/photo-meta-write.js --library bibi --limit 50 小批量试跑
 *   node tool/photo-meta-write.js --force                  忽略 metaHash，全部重写
 *
 * 产物：`<原文件名>.xmp`（例如 IMG_0001.JPG.xmp），字段见
 * src/modules/photo/xmp-sidecar.ts 的注释。
 *
 * 为什么用 Electron 当 Node：better-sqlite3 是 Electron ABI（与 migrate.js 一致），
 * 直接 `node` 会报 NODE_MODULE_VERSION 不匹配。
 */
'use strict';

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawnSync } = require('node:child_process');

function exeName() {
  return process.platform === 'win32' ? 'electron.exe' : 'electron';
}

function resolveElectronExe() {
  const candidates = [
    path.join(process.cwd(), 'node_modules', 'electron', 'dist', exeName()),
    path.join(__dirname, '..', 'node_modules', 'electron', 'dist', exeName()),
  ];
  for (const c of candidates) if (fs.existsSync(c)) return c;
  return null;
}

if (!process.versions.electron) {
  const exe = resolveElectronExe();
  if (!exe) {
    console.error('[FATAL] 找不到 electron，请先 npm install');
    process.exit(2);
  }
  const r = spawnSync(exe, [__filename, ...process.argv.slice(2)], {
    stdio: 'inherit',
    env: Object.assign({}, process.env, { ELECTRON_RUN_AS_NODE: '1' }),
  });
  process.exit(typeof r.status === 'number' ? r.status : 1);
}

const root = path.join(__dirname, '..');
const { createDb } = require(path.join(root, 'dist', 'kernel', 'db'));
const { writeSidecars } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'xmp-sidecar'));

function dataDir() {
  const base = process.env.APPDATA || path.join(os.homedir(), '.config');
  return process.env.COLANAS_DATA_DIR || path.join(base, 'colanas_os_server');
}

function arg(name, fallback) {
  const i = process.argv.indexOf(name);
  if (i < 0) return fallback;
  const v = process.argv[i + 1];
  return v && !v.startsWith('--') ? v : true;
}

const log = {
  info: (o, m) => console.log(m || '', typeof o === 'string' ? o : JSON.stringify(o)),
  warn: (o, m) => console.warn(m || '', typeof o === 'string' ? o : JSON.stringify(o)),
  debug: () => {},
};

async function main() {
  const file = path.join(dataDir(), 'colanas.sqlite');
  if (!fs.existsSync(file)) {
    console.error(`[FATAL] 数据库不存在: ${file}`);
    process.exit(3);
  }
  const handle = createDb(file);
  const k = { db: handle.db, log };
  const libraryId = typeof arg('--library') === 'string' ? arg('--library') : '';
  const limit = Number(arg('--limit', 0)) || 0;
  const dryRun = process.argv.includes('--dry-run');
  const force = process.argv.includes('--force');
  const concurrency = Number(arg('--concurrency', 4)) || 4;
  const report = await writeSidecars(k, { libraryId, limit, dryRun, force, concurrency });
  console.log(JSON.stringify(report, null, 2));
  if (report.failed.length) process.exitCode = 1;
}

main().catch((err) => {
  console.error('[FATAL]', err);
  process.exit(1);
});
