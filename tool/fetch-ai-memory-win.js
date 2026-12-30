'use strict';

/**
 * 取出 ai-memory 官方 Windows 发行包（单二进制 `ai-memory.exe`，MIT）。
 *
 * 为什么要脚本：二进制不进 git（约 30MB+），开发与打包都从 `vendor/ai-memory-win/` 取。
 * 来源：https://github.com/akitaonrails/ai-memory/releases（默认固定版本 3.8.4）。
 * 校验：同时下载 `.sha256` 资产并与 zip 的 sha256 比对，不匹配直接失败。
 *
 * 用法：node tool/fetch-ai-memory-win.js [版本]
 *   AI_MEMORY_VERSION=3.8.4（默认）
 *   AI_MEMORY_ZIP=<本地 zip 路径>（离线时用）
 *   FORCE=1 强制重下
 */
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');
const https = require('node:https');

const VERSION = process.argv[2] || process.env.AI_MEMORY_VERSION || '3.8.4';
const OUT = path.resolve(__dirname, '..', 'vendor', 'ai-memory-win');
const ASSET = 'ai-memory-windows-x86_64.zip';
const BASE = `https://github.com/akitaonrails/ai-memory/releases/download/v${VERSION}`;

function download(url, dest, redirects = 0) {
  return new Promise((resolve, reject) => {
    const file = fs.createWriteStream(dest);
    const get = (u, left) => {
      https
        .get(u, { headers: { 'user-agent': 'ColaNasOs-fetch' } }, (res) => {
          if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location && left > 0) {
            res.resume();
            return get(new URL(res.headers.location, u).toString(), left - 1);
          }
          if (res.statusCode !== 200) {
            res.resume();
            return reject(new Error(`HTTP ${res.statusCode} for ${u}`));
          }
          res.pipe(file);
          file.on('finish', () => file.close(() => resolve(dest)));
        })
        .on('error', reject);
    };
    get(url, redirects);
  });
}

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

(async () => {
  if (fs.existsSync(path.join(OUT, 'ai-memory.exe')) && !process.env.FORCE) {
    console.log(`[ai-memory] 已存在：${OUT}（要重下加 FORCE=1）`);
    return;
  }

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nas-aim-'));
  const zip = process.env.AI_MEMORY_ZIP || path.join(tmp, ASSET);
  if (!process.env.AI_MEMORY_ZIP) {
    const url = `${BASE}/${ASSET}`;
    console.log(`[ai-memory] 下载 ${url}`);
    await download(url, zip);
    const sumUrl = `${BASE}/${ASSET}.sha256`;
    const sumFile = path.join(tmp, `${ASSET}.sha256`);
    await download(sumUrl, sumFile);
    const expected = fs.readFileSync(sumFile, 'utf8').trim().split(/\s+/)[0].toLowerCase();
    const actual = sha256(zip);
    if (!/^[0-9a-f]{64}$/.test(expected) || expected !== actual) {
      throw new Error(`sha256 校验失败：expected=${expected} actual=${actual}`);
    }
    console.log(`[ai-memory] sha256 ok：${actual}`);
  }

  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(OUT, { recursive: true });
  // Windows 自带 bsdtar 可解 zip；解完只保留 exe / 说明 / 许可（若包里有）。
  execFileSync('tar', ['-xf', zip, '-C', OUT], { stdio: 'inherit' });

  // 有些发行包会多套一层目录：把根目录里的文件拍平到 OUT。
  const entries = fs.readdirSync(OUT, { withFileTypes: true });
  const onlyDir = entries.length === 1 && entries[0].isDirectory();
  const srcDir = onlyDir ? path.join(OUT, entries[0].name) : OUT;
  const want = ['ai-memory.exe', 'LICENSE', 'LICENSE.txt', 'README.md'];
  const found = [];
  for (const name of want) {
    const from = path.join(srcDir, name);
    if (fs.existsSync(from) && from !== path.join(OUT, name)) {
      fs.copyFileSync(from, path.join(OUT, name));
    }
  }
  if (onlyDir) {
    fs.rmSync(path.join(OUT, entries[0].name), { recursive: true, force: true });
  }
  for (const e of fs.readdirSync(OUT)) found.push(e);
  if (!fs.existsSync(path.join(OUT, 'ai-memory.exe'))) {
    throw new Error(`压缩包里没找到 ai-memory.exe，实际内容：${found.join(', ')}`);
  }
  fs.writeFileSync(
    path.join(OUT, 'VERSION'),
    `ai-memory ${VERSION}\n来源：${BASE}\n资产：${ASSET}\n许可证：MIT（Copyright (c) 2026 Fabio Akita）\n`,
    'utf8',
  );
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(`[ai-memory] 完成 → ${OUT}：${fs.readdirSync(OUT).join(', ')}`);
})().catch((err) => {
  console.error('[ai-memory] 失败：', err.message);
  process.exit(1);
});