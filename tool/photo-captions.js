#!/usr/bin/env node
/**
 * 照片描述交接工具（截图 / 批量打标的外部 VLM 流程）。
 *
 * 用法：
 *   node tool/photo-captions.js export     把待描述清单刷到各照片源根目录 _colanas_ai/manifest.jsonl
 *   node tool/photo-captions.js import     读回各源根目录的 captions.jsonl，导入 photo_captions
 *   node tool/photo-captions.js status     查看当前描述覆盖情况（有描述 / 缺描述 / 缺 md5）
 *
 * 说明：
 * - 清单里的 md5 来自数据库（照片首次入库时固化的内容指纹），不是现算的。
 * - 导出后，主力机读 manifest.jsonl 生成描述；导入前它把 captions.jsonl 写回同一个 _colanas_ai 目录。
 * - 需 Electron 运行时（better-sqlite3 为 Electron ABI），脚本自动自举，与 migrate.js 一致。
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
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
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
const { createDb, closeDb } = require(path.join(root, 'dist', 'kernel', 'db'));
const { exportManifests, importCaptions } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'captions'));
const { listLabelBackups, restoreLabelBatch, countLockedLabels, unlockImportedLabels } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'label-backup'));

function dataDir() {
  const base = process.env.APPDATA || path.join(os.homedir(), '.config');
  return process.env.COLANAS_DATA_DIR || path.join(base, 'colanas_os_server');
}

const log = {
  info: (o, m) => console.log(m || '', typeof o === 'string' ? o : JSON.stringify(o)),
  warn: (o, m) => console.warn(m || '', typeof o === 'string' ? o : JSON.stringify(o)),
  debug: () => {},
};

async function main() {
  const cmd = process.argv[2] || 'status';
  const dir = dataDir();
  const file = path.join(dir, 'colanas.sqlite');
  if (!fs.existsSync(file)) {
    console.error(`[FATAL] 数据库不存在: ${file}（先启动一次内核）`);
    process.exit(3);
  }

  const handle = createDb(file);
  const k = { db: handle.db, log };
  try {
    if (cmd === 'export') {
      const r = await exportManifests(k);
      console.log(JSON.stringify(r, null, 2));
      if (r.failed.length) process.exitCode = 1;
      return;
    }
    if (cmd === 'import') {
      const r = await importCaptions(k);
      console.log(JSON.stringify(r, null, 2));
      if (r.failed.length) process.exitCode = 1;
      return;
    }
    if (cmd === 'backups') {
      const r = await listLabelBackups(k, '', true, 20);
      console.table(r);
      console.log('锁定中的照片:', await countLockedLabels(k, '', true));
      return;
    }
    if (cmd === 'unlock') {
      const n = await unlockImportedLabels(k, '', true);
      console.log(`已解除锁定: ${n} 张`);
      return;
    }
    if (cmd === 'restore') {
      const batchId = process.argv[3];
      if (!batchId) {
        console.error('用法: node tool/photo-captions.js restore <batchId>');
        process.exitCode = 2;
        return;
      }
      const r = await restoreLabelBatch(k, '', true, batchId);
      console.log(JSON.stringify(r, null, 2));
      if (!r.ok) process.exitCode = 1;
      return;
    }
    if (cmd === 'status') {
      const { sql } = require('kysely');
      const total = (
        await sql`select count(*) as n from photo_items`.execute(handle.db)
      ).rows[0];
      let captioned = { n: 0 };
      try {
        captioned = (await sql`select count(*) as n from photo_captions`.execute(handle.db)).rows[0];
      } catch {
        captioned = { n: 0 };
      }
      const t = Number(total && total.n) || 0;
      const c = Number(captioned && captioned.n) || 0;
      console.log(`照片总数      : ${t}`);
      console.log(`已有描述      : ${c}`);
      console.log(`待生成        : ${Math.max(0, t - c)}`);
      return;
    }
    console.error(`未知命令: ${cmd}（可用：export / import / status / backups / restore / unlock）`);
    process.exitCode = 2;
  } finally {
    await closeDb(handle);
  }
}

main().catch((err) => {
  console.error('[FATAL]', err && err.stack ? err.stack : err);
  process.exit(1);
});
