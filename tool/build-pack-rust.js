#!/usr/bin/env node
/**
 * Rust 托盘壳服务端打包（2026-12-29 起为服务端唯一发布实现）：`npm run dist` / `dist:signed` / `dist:lite` / `pack`。
 *
 * 与旧版 TS/Electron 打包（tool/build-pack.js --legacy-ts + electron-builder.js）完全分开：
 *   1. cargo build --release -p colanas-server -p colanas-shell -p colanas-cli
 *   2. 暂存到 dist_installer/win-unpacked：
 *        ColaNasOs.exe                     （托盘壳，不是 Electron）
 *        resources/rust/colanas-server.exe + onnxruntime.dll
 *        resources/{web,contracts,geo,transmission-daemon,transmission-web,sidecars/gpu,models,llama,voices,ffmpeg,cli/colanas.exe+SKILL.md,icon.*}
 *   3. 可选 --sign：用 .devcert/colanas-codesign.pfx 签名 shell / 内核 / 最终安装器
 *   4. 默认用 makensis 编译 resources/installer-rust.nsi，产出正式文件名
 *        dist_installer/ColaNasOs-Server-<version>-Setup.exe（精简版 ...-x64-lite-setup.exe）
 *   5. 打包成功后清理 Rust/target/debug 调试产物（verify/dev 构建会留下 20~30GB 的
 *      build/incremental/pdb），需要保留调试缓存时加 --keep-debug
 *
 * 注意：对外安装包文件名已去 `_Rust`，内部托盘壳/内核/安装目录/数据目录仍保留 `_Rust` 隔离名，
 * 以便 1.15.x 已有 Rust 安装可原地覆盖升级，待后续切换日再统一改名。
 *
 * 用法：
 *   node tool/build-pack-rust.js [--dir] [--lite] [--sign] [--skip-build] [--keep-debug]
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..');
const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
const version = pkg.version;

function log(msg) {
  console.log(`[build-pack-rust] ${msg}`);
}

function fail(msg) {
  console.error(`[build-pack-rust] ${msg}`);
  process.exit(1);
}

function copyFile(src, dst) {
  if (!fs.existsSync(src)) fail(`缺少文件：${src}`);
  fs.mkdirSync(path.dirname(dst), { recursive: true });
  fs.copyFileSync(src, dst);
}

function copyFiltered(srcDir, dstDir, filter, label) {
  if (!fs.existsSync(srcDir)) {
    fail(`缺少目录：${srcDir}${label ? `（${label}）` : ''}`);
  }
  let files = 0;
  let bytes = 0;
  const walk = (rel) => {
    const srcAbs = path.join(srcDir, rel);
    const entries = fs.readdirSync(srcAbs, { withFileTypes: true });
    for (const entry of entries) {
      const relPosix = rel ? `${rel}/${entry.name}` : entry.name;
      const abs = path.join(srcDir, relPosix);
      if (entry.isDirectory()) {
        if (filter && !filter(relPosix, true)) continue;
        fs.mkdirSync(path.join(dstDir, relPosix), { recursive: true });
        walk(relPosix);
      } else if (entry.isFile()) {
        if (filter && !filter(relPosix, false)) continue;
        const out = path.join(dstDir, relPosix);
        fs.mkdirSync(path.dirname(out), { recursive: true });
        fs.copyFileSync(abs, out);
        files += 1;
        bytes += fs.statSync(abs).size;
      }
    }
  };
  fs.mkdirSync(dstDir, { recursive: true });
  walk('');
  log(`暂存 ${label || path.basename(srcDir)} → ${path.relative(root, dstDir)}（${files} 文件，${(bytes / 1024 / 1024).toFixed(1)} MB）`);
}

/**
 * 清理 dev / verify 留在 Rust/target/debug 里的调试产物（当前常见 build 15GB + incremental 15GB + pdb）。
 * 只清 debug，release 产物与 dist_installer 不动；清理失败（例如调试进程占用 exe/pdb）只告警、不影响打包结果。
 */
function cleanupDebugTarget(keepDebug) {
  if (keepDebug) {
    log('--keep-debug：保留 Rust/target/debug 调试产物');
    return;
  }
  const debugDir = path.join(root, 'Rust', 'target', 'debug');
  if (!fs.existsSync(debugDir)) return;
  try {
    fs.rmSync(debugDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
    log('已清理 Rust/target/debug 调试产物');
  } catch (e) {
    log(`[!] 清理 Rust/target/debug 失败（可能被占用，可稍后手动删除）：${e.message}`);
  }
}

function findTool(envName, globRoot, pattern) {
  if (process.env[envName] && fs.existsSync(process.env[envName])) {
    return process.env[envName];
  }
  if (!fs.existsSync(globRoot)) return null;
  const stack = [globRoot];
  while (stack.length) {
    const dir = stack.pop();
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const abs = path.join(dir, entry.name);
      if (entry.isDirectory()) stack.push(abs);
      else if (entry.isFile() && pattern.test(entry.name)) return abs;
    }
  }
  return null;
}

function findCargo() {
  if (process.env.CARGO && fs.existsSync(process.env.CARGO)) return process.env.CARGO;
  const home = process.env.USERPROFILE || process.env.HOME || '';
  const exe = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
  const candidate = path.join(home, '.cargo', 'bin', exe);
  return fs.existsSync(candidate) ? candidate : 'cargo';
}

function cargoEnvFor(cargo) {
  const env = { ...process.env };
  const binDir = path.dirname(cargo);
  if (binDir && binDir !== '.') {
    const current = env.PATH || env.Path || '';
    if (!current.toLowerCase().includes(binDir.toLowerCase())) {
      env.PATH = `${binDir}${path.delimiter}${current}`;
      if ('Path' in env) env.Path = env.PATH;
    }
  }
  return env;
}

function runChecked(cmd, args, opts, label) {
  const shown = args.map((a, i) => (i > 0 && args[i - 1] === '/p' ? '***' : a));
  log(`${label}: ${cmd} ${shown.join(' ')}`);
  const r = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (r.error) fail(`${label} 启动失败：${r.error.message}`);
  if (r.status !== 0) fail(`${label} 失败（exit ${r.status}）`);
}

function signFile(file) {
  if (!fs.existsSync(file)) fail(`签名目标不存在：${file}`);
  const signJsonPath = path.join(root, '.devcert', 'sign.json');
  if (!fs.existsSync(signJsonPath)) fail(`缺少签名配置 ${signJsonPath}（先运行 npm run cert:dev）`);
  const cfg = JSON.parse(fs.readFileSync(signJsonPath, 'utf8'));
  const pfx = cfg.pfx || path.join(root, '.devcert', 'colanas-codesign.pfx');
  if (!fs.existsSync(pfx)) fail(`缺少签名证书 ${pfx}`);
  const signtool =
    (process.env.SIGNTOOL && fs.existsSync(process.env.SIGNTOOL) && process.env.SIGNTOOL) ||
    findTool(
      'SIGNTOOL',
      path.join(process.env.LOCALAPPDATA || '', 'electron-builder', 'Cache'),
      /^signtool\.exe$/i,
    ) ||
    findTool(
      'SIGNTOOL',
      path.join(process.env.ProgramFiles || '', 'Windows Kits'),
      /^signtool\.exe$/i,
    );
  if (!signtool) fail('找不到 signtool.exe，可设置 SIGNTOOL 环境变量');
  runChecked(
    signtool,
    [
      'sign',
      '/fd',
      'SHA256',
      '/f',
      pfx,
      '/p',
      String(cfg.password || ''),
      '/d',
      'ColaNasOs',
      '/du',
      'https://cola.gexuan.net',
      file,
    ],
    { cwd: root },
    `签名 ${path.basename(file)}`,
  );
}

function findMakensis() {
  if (process.env.MAKENSIS && fs.existsSync(process.env.MAKENSIS)) return process.env.MAKENSIS;
  const found = findTool(
    'MAKENSIS',
    path.join(process.env.LOCALAPPDATA || '', 'electron-builder', 'Cache', 'nsis-3.0.4.1'),
    /^makensis\.exe$/i,
  );
  return found || 'makensis';
}

function stagePackage({ lite, skipBuild, sign }) {
  const cargo = findCargo();
  if (!skipBuild) {
    runChecked(
      cargo,
      ['build', '--release', '-p', 'colanas-server', '-p', 'colanas-shell', '-p', 'colanas-cli'],
      { cwd: path.join(root, 'Rust'), env: cargoEnvFor(cargo) },
      '构建 Rust release（colanas-server + colanas-shell + colanas-cli）',
    );
  } else {
    log('--skip-build：跳过 cargo build，直接复用 Rust/target/release 产物');
  }

  const exeSuffix = process.platform === 'win32' ? '.exe' : '';
  const builtShell = path.join(root, 'Rust', 'target', 'release', `ColaNasOs${exeSuffix}`);
  const builtServer = path.join(root, 'Rust', 'target', 'release', `colanas-server${exeSuffix}`);
  const builtCli = path.join(root, 'Rust', 'target', 'release', `colanas${exeSuffix}`);
  if (!fs.existsSync(builtShell)) fail(`找不到构建产物 ${builtShell}`);
  if (!fs.existsSync(builtServer)) fail(`找不到构建产物 ${builtServer}`);
  if (!fs.existsSync(builtCli)) fail(`找不到构建产物 ${builtCli}`);

  const outDir = path.join(root, 'dist_installer');
  fs.mkdirSync(outDir, { recursive: true });
  const outShell = path.join(outDir, path.basename(builtShell));
  const outServer = path.join(outDir, path.basename(builtServer));
  fs.copyFileSync(builtShell, outShell);
  fs.copyFileSync(builtServer, outServer);
  log(`已复制构建产物到 ${path.relative(root, outShell)}、${path.relative(root, outServer)}`);

  const stageDir = path.join(outDir, 'win-unpacked');
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(stageDir, 'resources', 'rust'), { recursive: true });
  fs.copyFileSync(builtShell, path.join(stageDir, 'ColaNasOs.exe'));
  fs.copyFileSync(builtServer, path.join(stageDir, 'resources', 'rust', 'colanas-server.exe'));

  const ortDll = path.join(
    root,
    'node_modules',
    'onnxruntime-node',
    'bin',
    'napi-v3',
    'win32',
    'x64',
    'onnxruntime.dll',
  );
  if (fs.existsSync(ortDll)) {
    fs.copyFileSync(ortDll, path.join(stageDir, 'resources', 'rust', 'onnxruntime.dll'));
  } else {
    console.warn(`[build-pack-rust] [!] 缺少 ${path.relative(root, ortDll)}，包内 AI 推理会不可用`);
  }

  const res = path.join(stageDir, 'resources');
  copyFiltered(
    path.join(root, 'apps', 'colanas_os', 'build', 'web'),
    path.join(res, 'web'),
    null,
    'web',
  );
  copyFiltered(
    path.join(root, 'contracts'),
    path.join(res, 'contracts'),
    (rel) => rel === 'locales.json',
    'contracts/locales.json',
  );
  const cliDir = path.join(res, 'cli');
  fs.mkdirSync(cliDir, { recursive: true });
  fs.copyFileSync(builtCli, path.join(cliDir, `colanas${exeSuffix}`));
  copyFile(path.join(root, 'tool', 'cli', 'SKILL.md'), path.join(cliDir, 'SKILL.md'));
  log(`已暂存纯 Rust CLI：colanas${exeSuffix} + SKILL.md → resources/cli`);
  copyFiltered(
    path.join(root, 'vendor', 'transmission-win'),
    path.join(res, 'transmission-daemon'),
    null,
    'transmission-daemon',
  );
  copyFiltered(
    path.join(root, 'vendor', 'transmission-web'),
    path.join(res, 'transmission-web'),
    null,
    'transmission-web',
  );
  const aiMemoryDir = path.join(root, 'vendor', 'ai-memory-win');
  if (!fs.existsSync(path.join(aiMemoryDir, 'ai-memory.exe'))) {
    fail(`缺少 ${path.join(aiMemoryDir, 'ai-memory.exe')}；先运行 node tool/fetch-ai-memory-win.js`);
  }
  copyFiltered(
    aiMemoryDir,
    path.join(res, 'ai-memory'),
    (rel) => ['ai-memory.exe', 'LICENSE', 'VERSION'].includes(rel),
    'ai-memory',
  );
  copyFiltered(
    path.join(root, 'vendor', 'geo'),
    path.join(res, 'geo'),
    (rel) => rel === 'geonames.sqlite' || rel === 'china-divisions.json',
    'geo',
  );
  copyFiltered(
    path.join(root, 'sidecars'),
    path.join(res, 'sidecars'),
    (rel) => rel === 'gpu' || rel === 'gpu/gpu-probe.ps1',
    'sidecars（仅 GPU PowerShell 探针）',
  );
  copyFiltered(
    path.join(root, 'resources'),
    res,
    (rel) => ['tray.png', 'tray16.png', 'icon.png', 'icon.ico'].includes(rel),
    'resources 图标',
  );

  if (!lite) {
    const modelsSrc = path.join(root, 'vendor', 'models');
    if (!fs.existsSync(modelsSrc)) {
      fail(`缺少 ${modelsSrc}；精简包请加 --lite`);
    }
    copyFiltered(
      modelsSrc,
      path.join(res, 'models'),
      (rel) => {
        const parts = rel.split('/');
        const top = parts[0];
        if (['kokoro', 'qwen3-tts', 'mt'].includes(top)) return false;
        if (parts.some((p) => p.startsWith('_'))) return false;
        return true;
      },
      'models',
    );
    copyFiltered(path.join(root, 'vendor', 'llama'), path.join(res, 'llama'), null, 'llama');
    copyFiltered(
      path.join(root, 'vendor', 'voices'),
      path.join(res, 'voices'),
      (rel) => rel.toLowerCase().endsWith('.wav'),
      'voices',
    );
    copyFiltered(path.join(root, 'vendor', 'ffmpeg'), path.join(res, 'ffmpeg'), null, 'ffmpeg');
  } else {
    log('--lite：不打包 vendor/models、llama、voices、ffmpeg');
  }

  if (sign) {
    signFile(path.join(stageDir, 'ColaNasOs.exe'));
    signFile(path.join(stageDir, 'resources', 'rust', 'colanas-server.exe'));
  }
  return { stageDir, outShell, outServer };
}

function main() {
  const args = process.argv.slice(2);
  const lite = args.includes('--lite');
  const dirOnly = args.includes('--dir');
  const sign = args.includes('--sign');
  const skipBuild = args.includes('--skip-build');
  const keepDebug = args.includes('--keep-debug');

  const { stageDir } = stagePackage({ lite, skipBuild, sign });
  if (dirOnly) {
    log(`免安装暂存完成：${path.relative(root, stageDir)}`);
    cleanupDebugTarget(keepDebug);
    return 0;
  }

  const outFile = path.join(
    root,
    'dist_installer',
    lite
      ? `ColaNasOs-Server-${version}-x64-lite-setup.exe`
      : `ColaNasOs-Server-${version}-Setup.exe`,
  );
  const nsisScript = path.join(root, 'resources', 'installer-rust.nsi');
  const icon = path.join(root, 'resources', 'icon.ico');
  if (!fs.existsSync(nsisScript)) fail(`缺少 NSIS 脚本 ${nsisScript}`);
  if (!fs.existsSync(icon)) fail(`缺少安装器图标 ${icon}`);
  if (fs.existsSync(outFile)) fs.rmSync(outFile, { force: true });

  const makensis = findMakensis();
  runChecked(
    makensis,
    [
      '/V2',
      '/INPUTCHARSET',
      'UTF8',
      `/DSTAGE_DIR=${stageDir}`,
      `/DOUT_FILE=${outFile}`,
      `/DVERSION=${version}`,
      `/DICON=${icon}`,
      nsisScript,
    ],
    { cwd: root },
    '编译 NSIS 安装器',
  );
  if (!fs.existsSync(outFile)) fail(`NSIS 未产出安装器：${outFile}`);
  if (sign) signFile(outFile);
  const stat = fs.statSync(outFile);
  log(`安装器完成：${path.relative(root, outFile)}（${(stat.size / 1024 / 1024).toFixed(1)} MB${sign ? '，已签名' : '，未签名'}）`);
  cleanupDebugTarget(keepDebug);
  return 0;
}

module.exports = { main, stagePackage };

if (require.main === module) {
  process.exit(main());
}