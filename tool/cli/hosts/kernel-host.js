#!/usr/bin/env node
/**
 * 测试台内核宿主：给 `colanas test kernel-boot` 起一个**隔离**内核用。
 *
 * 必须用 Electron 运行时启动（better-sqlite3 是 Electron ABI）：
 *   ELECTRON_RUN_AS_NODE=1 node_modules/electron/dist/electron.exe tool/cli/hosts/kernel-host.js
 *
 * 环境变量：
 *   COLANAS_TEST_PORT       必填，监听端口（会写进 PORT，否则被设置页 httpPort 覆盖）
 *   COLANAS_TEST_DATA_DIR   数据目录（默认系统临时目录下的随机目录）
 *   COLANAS_TEST_FILES      文件根（默认 <dataDir>/files，并写入少量样例文件）
 *   COLANAS_TEST_SEED=0     跳过样例文件
 *
 * stdout 只写一行 JSON `{"event":"listening","port":N}`，其余日志走 stderr。
 */
'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..', '..');
const PORT = Number(process.env.COLANAS_TEST_PORT || 0);
if (!PORT) {
  console.error('[kernel-host] 缺少 COLANAS_TEST_PORT');
  process.exit(2);
}

const dataDir =
  process.env.COLANAS_TEST_DATA_DIR || fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-mcptest-'));
const filesRoot = process.env.COLANAS_TEST_FILES || path.join(dataDir, 'files');
fs.mkdirSync(filesRoot, { recursive: true });

if (process.env.COLANAS_TEST_SEED !== '0') {
  const seed = [
    ['电影/样片A.mkv', 'x'],
    ['电影/样片B.mp4', 'x'],
    ['音乐/专辑/01 - 曲目.flac', 'x'],
    ['照片/2026/01/IMG_0001.jpg', 'x'],
    ['文档/说明.txt', 'hello colanas'],
  ];
  for (const [rel, body] of seed) {
    const abs = path.join(filesRoot, rel.split('/').join(path.sep));
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    if (!fs.existsSync(abs)) fs.writeFileSync(abs, body);
  }
}

// 端口优先级：PORT > 设置页 httpPort > 默认 7788，所以必须显式给 PORT
process.env.PORT = String(PORT);
process.env.COLANAS_DEV_TOKEN = '1';
process.env.COLANAS_FILES_ROOT = filesRoot;
process.env.COLANAS_LOG_FILE = '0';
process.env.COLANAS_JWT_SECRET =
  process.env.COLANAS_JWT_SECRET || 'colanas-test-secret-0123456789abcdef';

process.chdir(ROOT);
const { startKernel } = require(path.join(ROOT, 'dist', 'kernel', 'index'));

(async () => {
  const k = await startKernel({
    dataDir,
    port: PORT,
    listen: true,
    onListening: (p) => {
      process.stdout.write(
        JSON.stringify({ event: 'listening', port: p, dataDir, filesRoot }) + '\n',
      );
    },
  });
  const stop = async () => {
    try {
      await k.app.close();
    } catch {
      /* ignore */
    } finally {
      process.exit(0);
    }
  };
  process.on('SIGINT', stop);
  process.on('SIGTERM', stop);
})().catch((e) => {
  console.error('[kernel-host] failed:', e && e.stack);
  process.exit(1);
});
