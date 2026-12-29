#!/usr/bin/env node
/**
 * 带签名的服务端打包：`npm run dist:signed`
 *
 * 2026-12-29 起服务端发布已转正为 Rust：这里调用 `tool/build-pack-rust.js --sign`，
 * 用 `.devcert/colanas-codesign.pfx`（由 `npm run cert:dev` 生成）依次签名
 * 托盘壳 `ColaNasOs_Rust.exe` → 内核 `colanas-server_Rust.exe` → NSIS 安装包
 * `ColaNasOs-Server-<version>-Setup.exe`，最后用 Authenticode 校验签名状态与指纹。
 *
 * 不再走旧 Electron/electron-builder 的 `latest.yml` 校验（那套只覆盖旧 TS 过渡包，
 * 已退出发布链路）。想构建未签名包用 `npm run dist`。
 *
 * 用法：
 *   node tool/dist-signed.js
 *   node tool/dist-signed.js --verify-only [--installer=<setup.exe>]
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const CERT_DIR = path.join(ROOT, '.devcert');
const MANIFEST = path.join(CERT_DIR, 'sign.json');
const OUT_DIR = path.join(ROOT, 'dist_installer');
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const VERSION = pkg.version;

function die(msg) {
  console.error(`[dist:signed] ${msg}`);
  process.exit(1);
}

function readArg(name) {
  const prefix = `--${name}=`;
  const hit = process.argv.slice(2).find((a) => a.startsWith(prefix));
  return hit ? hit.slice(prefix.length) : '';
}

function readManifest({ signing }) {
  if (!fs.existsSync(MANIFEST)) {
    die('没找到 .devcert/sign.json。先跑一次：npm run cert:dev');
  }
  const m = JSON.parse(fs.readFileSync(MANIFEST, 'utf8'));
  if (!m.thumbprint) die('sign.json 缺 thumbprint（重跑 npm run cert:dev）');
  if (signing) {
    const pfx = m.pfx || path.join(CERT_DIR, 'colanas-codesign.pfx');
    if (!fs.existsSync(pfx)) die(`证书文件不存在：${pfx}（重跑 npm run cert:dev）`);
    if (!m.password) die('证书口令为空（重跑 npm run cert:dev）');
  }
  return m;
}

/** 用 PowerShell 读签名状态；优先 pwsh 7（Windows PowerShell 5.1 在本机会加载失败）。 */
function signatureOf(file) {
  if (!fs.existsSync(file)) return { ok: false, error: '文件不存在' };
  const ps = [
    `$s = Get-AuthenticodeSignature -LiteralPath '${file.replace(/'/g, "''")}'`,
    "$signer = ''; $tp = ''",
    'if ($s.SignerCertificate) { $signer = $s.SignerCertificate.Subject; $tp = $s.SignerCertificate.Thumbprint }',
    '$o = [pscustomobject]@{ status = [string]$s.Status; signer = $signer; thumbprint = $tp }',
    '$o | ConvertTo-Json -Compress',
  ].join('; ');
  let last = { ok: false, error: '无法调用 PowerShell' };
  for (const exe of ['pwsh', 'powershell']) {
    const res = spawnSync(exe, ['-NoProfile', '-NonInteractive', '-Command', ps], {
      encoding: 'utf8',
    });
    const raw = (res.stdout || '').replace(/^\uFEFF/, '').trim();
    if (res.status !== 0 || !raw) {
      last = { ok: false, error: (res.stderr || '').trim() || `${exe} 无输出` };
      continue;
    }
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      last = { ok: false, error: raw };
      continue;
    }
    if (parsed.status) return parsed;
    last = { ok: false, error: (res.stderr || '').trim() || '签名状态为空' };
  }
  return last;
}

const verifyOnly = process.argv.includes('--verify-only');
const manifest = readManifest({ signing: !verifyOnly });

console.log(
  `[dist:signed] ${verifyOnly ? '仅校验模式' : '用证书签名'}：${manifest.subject || 'ColaNasOs'}（${manifest.thumbprint}）`,
);

if (!verifyOnly) {
  const started = Date.now();
  const build = spawnSync(process.execPath, [path.join(__dirname, 'build-pack-rust.js'), '--sign'], {
    cwd: ROOT,
    stdio: 'inherit',
  });
  if (build.status !== 0) die(`Rust 服务端签名打包失败（exit=${build.status}）`);
  console.log(`[dist:signed] 打包完成，用时 ${Math.round((Date.now() - started) / 1000)}s`);
}

// ---------------------------------------------------------------- 校验
const setup = path.resolve(
  ROOT,
  readArg('installer') || path.join('dist_installer', `ColaNasOs-Server-${VERSION}-Setup.exe`),
);
if (!fs.existsSync(setup)) {
  die(
    `找不到服务端安装包：${path.relative(ROOT, setup)}（先执行 npm run dist:signed，或确认 package.json 版本与产物一致）`,
  );
}

const targets = [{ label: '安装包', file: setup }];
const stagedShell = path.join(OUT_DIR, 'win-unpacked', 'ColaNasOs_Rust.exe');
const stagedKernel = path.join(
  OUT_DIR,
  'win-unpacked',
  'resources',
  'rust',
  'colanas-server_Rust.exe',
);
for (const [label, file] of [
  ['托盘壳', stagedShell],
  ['内核', stagedKernel],
]) {
  if (fs.existsSync(file)) targets.push({ label, file });
}

const failures = [];
for (const t of targets) {
  const sig = signatureOf(t.file);
  const status = sig.status || sig.error || '未知';
  const match = sig.thumbprint === manifest.thumbprint;
  console.log(`[dist:signed] ${t.label.padEnd(6, ' ')} ${path.basename(t.file)}`);
  console.log(`[dist:signed]   ${'签名状态'.padEnd(8, ' ')} ${status}`);
  console.log(`[dist:signed]   ${'签名者'.padEnd(8, ' ')} ${sig.signer || '（无）'}`);
  console.log(`[dist:signed]   ${'指纹匹配'.padEnd(8, ' ')} ${match ? '一致' : `不一致（${sig.thumbprint || '空'}）`}`);
  if (status !== 'Valid') failures.push(`${path.basename(t.file)} 签名状态 ${status}（应为 Valid）`);
  if (!match) failures.push(`${path.basename(t.file)} 签名者指纹与本地证书不一致`);
}

if (failures.length > 0) {
  console.error(`\n[dist:signed] 校验未通过：\n  - ${failures.join('\n  - ')}`);
  process.exit(1);
}
console.log(`\n[dist:signed] OK：Rust 服务端安装包已签名并通过 Authenticode 校验：${path.basename(setup)}`);