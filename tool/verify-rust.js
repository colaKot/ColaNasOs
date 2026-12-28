#!/usr/bin/env node
/**
 * Rust 服务端门禁（P0-T4 / 计划书 §5.10 / §9 #10）
 *
 * 依次执行：
 *   1) node tool/parity/freeze.js --check      冻结基线未被改动
 *   2) cargo fmt --all -- --check
 *   3) cargo clippy --workspace --all-targets -- -D warnings
 *   4) cargo test --workspace
 *   5) node tool/parity/kernel-diff.js          TS oracle vs Rust 内核对照（内核路由 38 项）
 *   6) node tool/sbom.js --check               SBOM/第三方许可一致性（第 7 步）
 *   7) node tool/parity/ai-golden.js --strict  AI golden（有样本全量跑；无样本 WARN SKIP；第 8 步）
 *
 * 用法：
 *   node tool/verify-rust.js                 # 全部门禁（debug 二进制；不存在时自动 cargo build）
 *   node tool/verify-rust.js --skip-diff     # 不跑 TS↔Rust 对照（无 Electron/契约文件的环境）
 *   node tool/verify-rust.js --release       # 先 cargo build --release，并把 exe 复制到 dist_installer\
 *   node tool/verify-rust.js --copy          # 仅复制已有 release exe 到 dist_installer\
 */
'use strict';

const path = require('node:path');
const fs = require('node:fs');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..');
const rustDir = path.join(root, 'Rust');
const args = process.argv.slice(2);
const has = (name) => args.includes(`--${name}`);

function findCargo() {
  const candidates = [
    process.env.CARGO,
    path.join(process.env.USERPROFILE || process.env.HOME || '', '.cargo', 'bin', 'cargo.exe'),
    path.join(process.env.USERPROFILE || process.env.HOME || '', '.cargo', 'bin', 'cargo'),
    'cargo',
  ].filter(Boolean);
  for (const c of candidates) {
    if (c === 'cargo') return c;
    if (fs.existsSync(c)) return c;
  }
  return 'cargo';
}
const cargo = findCargo();
const env = Object.assign({}, process.env, {
  PATH: `${path.dirname(cargo)}${path.delimiter}${process.env.PATH || ''}`,
});

const results = [];
function run(name, cmd, cmdArgs, cwd, est) {
  const t0 = Date.now();
  process.stdout.write(`[rust-verify] ${name} ... `);
  const r = spawnSync(cmd, cmdArgs, { cwd, env, stdio: 'pipe', encoding: 'utf-8' });
  const ms = Date.now() - t0;
  const ok = r.status === 0;
  console.log(`${ok ? 'OK' : 'FAIL'} (${ms} ms${est ? `, est ${est}` : ''})`);
  if (!ok) {
    const out = `${r.stdout || ''}\n${r.stderr || ''}`.trim();
    try {
      const failLog = path.join(require('node:os').tmpdir(), 'colanas-verify-fail.log');
      require('node:fs').writeFileSync(failLog, out);
      console.log(`[rust-verify] 完整失败输出已写入 ${failLog}`);
    } catch { /* ignore */ }
    console.log(out.split('\n').slice(-60).join('\n'));
  }
  results.push({ name, ok, ms });
  return ok;
}

function copyReleaseExe() {
  const exe = path.join(rustDir, 'target', 'release', 'colanas-server_Rust.exe');
  if (!fs.existsSync(exe)) {
    console.log('[rust-verify] release exe 不存在，先运行 --release 构建');
    return false;
  }
  const outDir = path.join(root, 'dist_installer');
  fs.mkdirSync(outDir, { recursive: true });
  const dst = path.join(outDir, 'colanas-server_Rust.exe');
  fs.copyFileSync(exe, dst);
  const mb = (fs.statSync(dst).size / 1024 / 1024).toFixed(1);
  console.log(`[rust-verify] copied ${dst} (${mb} MiB)`);
  return true;
}

let failed = 0;
const ok1 = run('parity 基线校验', process.execPath, [path.join(root, 'tool', 'parity', 'freeze.js'), '--check'], root);
if (!ok1) failed++;

if (has('release')) {
  if (!run('cargo build --release', cargo, ['build', '--release'], rustDir)) failed++;
  copyReleaseExe();
} else if (has('copy')) {
  copyReleaseExe();
}

if (!run('cargo fmt --check', cargo, ['fmt', '--all', '--', '--check'], rustDir)) failed++;
if (!run('cargo clippy -D warnings', cargo, ['clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'], rustDir)) failed++;
if (!run('cargo test --workspace', cargo, ['test', '--workspace'], rustDir)) failed++;

// 对照用二进制：默认 debug（保证是最新代码；release 产物可能是上一次构建的陈旧版本），--release 时用 release。
// 曾踩坑：target/release 下留着 P1 的旧 exe，verify 默认优先 release → files 域全部 404。
if (has('release')) {
  if (!has('skip-diff')) {
    const releaseBin = path.join(rustDir, 'target', 'release', 'colanas-server_Rust.exe');
    if (!run('TS↔Rust 内核对照 (kernel-diff)', process.execPath, [path.join(root, 'tool', 'parity', 'kernel-diff.js'), `--rust-bin=${releaseBin}`], root)) {
      failed++;
    }
  }
} else {
  if (!run('cargo build (debug)', cargo, ['build'], rustDir)) failed++;
  if (!has('skip-diff')) {
    const debugBin = path.join(rustDir, 'target', 'debug', 'colanas-server_Rust.exe');
    if (!run('TS↔Rust 内核对照 (kernel-diff)', process.execPath, [path.join(root, 'tool', 'parity', 'kernel-diff.js'), `--rust-bin=${debugBin}`], root)) {
      failed++;
    }
  }
}

// 第 7 步：cargo deny 依赖门禁（Rust/deny.toml：漏洞库 / 许可证 / 来源 / bans）
if (!run('cargo deny 依赖门禁', cargo, ['deny', 'check'], rustDir)) failed++;

// 第 8 步：依赖许可/组件清单一致性（SBOM 由 node tool/sbom.js 重新生成）
if (!run('sbom 依赖许可检查', process.execPath, [path.join(root, 'tool', 'sbom.js'), '--check'], root)) failed++;

// 第 9 步：AI golden（有真实样本时全量对比；无样本机器 SKIP 但打印 WARN；已单独跑过可用 COLANAS_VERIFY_SKIP_GOLDEN=1 跳过）
{
  const goldenDir = process.env.COLANAS_AI_GOLDEN_DIR || path.join(root, '.devdata', 'golden');
  let hasSamples = false;
  try {
    hasSamples = fs.existsSync(goldenDir) && fs.readdirSync(goldenDir).some((f) => /\.(jpe?g|png|webp|heic|bmp)$/i.test(f));
  } catch { /* ignore */ }
  if (process.env.COLANAS_VERIFY_SKIP_GOLDEN === '1') {
    console.log('[rust-verify] AI golden 对比 ... SKIP (COLANAS_VERIFY_SKIP_GOLDEN=1)');
    results.push({ name: 'AI golden 对比', ok: true, ms: 0 });
  } else if (!hasSamples) {
    console.log('[rust-verify] AI golden 对比 ... WARN 无真实样本（' + goldenDir + ' 为空），SKIP');
    results.push({ name: 'AI golden 对比', ok: true, ms: 0 });
  } else if (!run('AI golden 对比 (真实样本)', process.execPath, [path.join(root, 'tool', 'parity', 'ai-golden.js'), '--strict'], root)) {
    failed++;
  }
}

const total = results.reduce((a, r) => a + r.ms, 0);
console.log(`\n[rust-verify] ${results.length - failed}/${results.length} 步通过，总耗时 ${(total / 1000).toFixed(1)}s`);
process.exit(failed ? 1 : 0);