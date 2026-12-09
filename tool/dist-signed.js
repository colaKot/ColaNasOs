#!/usr/bin/env node
/**
 * 带签名的服务端打包：`npm run dist:signed`
 *
 * 为什么需要它：electron-builder 只有在拿到证书时才签名（`CSC_LINK` + `CSC_KEY_PASSWORD`），
 * 而证书不能进仓库。这里把 `.devcert/colanas-codesign.pfx`（由 `npm run cert:dev` 生成）
 * 读出来喂给 electron-builder，打完再把 `dist_installer/latest.yml` 的 sha512 与实际文件核对一遍。
 *
 * 关键点：**必须在 electron-builder 内部签名**，不能打完再 `Set-AuthenticodeSignature` ——
 * 后者会让 `latest.yml` / `.blockmap` 里的哈希与文件对不上，增量更新直接坏掉。
 *
 * 没有配置证书时不会静默降级：直接报错让你先跑 `npm run cert:dev`
 * （要出未签名包就还是用 `npm run dist`）。
 */
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const CERT_DIR = path.join(ROOT, '.devcert');
const MANIFEST = path.join(CERT_DIR, 'sign.json');
const OUT_DIR = path.join(ROOT, 'dist_installer');

function die(msg) {
  console.error(`[dist:signed] ${msg}`);
  process.exit(1);
}

function readManifest() {
  if (!fs.existsSync(MANIFEST)) {
    die('没找到 .devcert/sign.json。先跑一次：npm run cert:dev');
  }
  const m = JSON.parse(fs.readFileSync(MANIFEST, 'utf8'));
  if (!m.pfx || !fs.existsSync(m.pfx)) die(`证书文件不存在：${m.pfx}（重跑 npm run cert:dev）`);
  if (!m.password) die('证书口令为空（重跑 npm run cert:dev）');
  return m;
}

/** 用 PowerShell 读签名状态：electron-builder 签完这里应该能读到 Valid + 发布者名 */
function signatureOf(file) {
  if (!fs.existsSync(file)) return { ok: false, error: '文件不存在' };
  // 注意：不要在这里写 `@{{ k = if (...) {{}} }}` 这类内联 if ——
  // 那是 PS7 语法，`powershell`（5.1）会直接解析失败，导致读出来的状态是空的。
  const ps = [
    `$s = Get-AuthenticodeSignature -LiteralPath '${file.replace(/'/g, "''")}'`,
    "$signer = ''; $tp = ''",
    'if ($s.SignerCertificate) { $signer = $s.SignerCertificate.Subject; $tp = $s.SignerCertificate.Thumbprint }',
    '$o = [pscustomobject]@{ status = [string]$s.Status; signer = $signer; thumbprint = $tp }',
    '$o | ConvertTo-Json -Compress',
  ].join('; ');
  // 优先 pwsh（7）：这台机器上 Windows PowerShell 5.1 加载 Microsoft.PowerShell.Security
  // 会失败（"module could not be loaded"），状态读出来是空串，看起来像「没签名」。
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

function sha512Of(file) {
  return crypto.createHash('sha512').update(fs.readFileSync(file)).digest('base64');
}

function latestYml() {
  const p = path.join(OUT_DIR, 'latest.yml');
  if (!fs.existsSync(p)) return null;
  const text = fs.readFileSync(p, 'utf8');
  const get = (k) => {
    const m = text.match(new RegExp(`^\\s*${k}:\\s*(.+)$`, 'm'));
    return m ? m[1].trim().replace(/^'|'$/g, '') : '';
  };
  return { path: get('path'), sha512: get('sha512'), version: get('version') };
}

const manifest = readManifest();
const verifyOnly = process.argv.includes('--verify-only');

console.log(
  `[dist:signed] 用证书签名：${manifest.subject}（${manifest.thumbprint}）${verifyOnly ? ' · 仅校验模式' : ''}`,
);
if (!verifyOnly) {
  const env = {
    ...process.env,
    CSC_LINK: manifest.pfx,
    CSC_KEY_PASSWORD: manifest.password,
  };

  const started = Date.now();
  const build = spawnSync('npm', ['run', 'dist'], {
    cwd: ROOT,
    stdio: 'inherit',
    env,
    shell: true,
  });
  if (build.status !== 0) die(`打包失败（exit=${build.status}）`);
  console.log(`[dist:signed] 打包完成，用时 ${Math.round((Date.now() - started) / 1000)}s`);
}

// ---------------------------------------------------------------- 校验
const yml = latestYml();
if (!yml) die('没找到 dist_installer/latest.yml，安装包可能没生成');
const setup = path.join(OUT_DIR, yml.path);
if (!fs.existsSync(setup)) die(`latest.yml 指向的文件不存在：${yml.path}`);

const sig = signatureOf(setup);
const local = sha512Of(setup);
const hashOk = local === yml.sha512;

const rows = [
  ['安装包', yml.path],
  ['版本', yml.version],
  ['签名状态', sig.status || sig.error || '未知'],
  ['签名者', sig.signer || '（无）'],
  [
    'latest.yml 哈希',
    hashOk
      ? '一致'
      : `不一致（文件 ${local.slice(0, 12)}… / yml ${String(yml.sha512).slice(0, 12)}…）`,
  ],
];
for (const [k, v] of rows) console.log(`[dist:signed] ${k.padEnd(14, ' ')} ${v}`);

const failures = [];
if (String(sig.status) !== 'Valid') failures.push(`签名状态 ${sig.status}（应为 Valid）`);
if (sig.thumbprint !== manifest.thumbprint) failures.push('签名者指纹与本地证书不一致');
if (!hashOk) failures.push('latest.yml 哈希与安装包不一致（增量更新会失败）');

if (failures.length > 0) {
  console.error(`\n[dist:signed] 校验未通过：\n  - ${failures.join('\n  - ')}`);
  process.exit(1);
}
console.log('\n[dist:signed] OK：安装包已用本地证书签名，哈希与 latest.yml 一致');
