#!/usr/bin/env node
/**
 * 安装器门禁（SP4-03 交付收口）：
 *   1. `electron-builder.js` 关键字段正确（appId / productName / 输出目录）
 *   2. `files` 覆盖 tsc 产物与 package.json，`extraResources` 把 Web / 契约 / 模型映射到位
 *   3. 完整包含 `vendor/models`；精简包（COLANAS_LITE=1）不含且产物名带 `-lite`
 *   4. 主进程在打包形态注入 COLANAS_WEB_DIR / COLANAS_CONTRACTS_DIR；内核启动做数据初始化
 *   5. `package.json` 提供 pack / dist / dist:lite / smoke:packaged 脚本，版本单一真源已接通
 *   6. 已产出的安装器做结构校验（无产物只提示，不算失败）
 *
 * 用法：node tool/check/installer.js
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const read = (p) => fs.readFileSync(path.join(root, p), 'utf-8');
const results = [];
const check = (name, ok, detail) => results.push({ name, ok, detail: detail || '' });

const configPath = path.join(root, 'electron-builder.js');

/** 按 LITE 模式加载配置（清 require 缓存，让环境变量重新参与计算）。 */
function loadConfig(lite) {
  const prevLite = process.env.COLANAS_LITE;
  if (lite) process.env.COLANAS_LITE = '1';
  else delete process.env.COLANAS_LITE;
  delete require.cache[require.resolve(configPath)];
  const cfg = require(configPath);
  if (prevLite === undefined) delete process.env.COLANAS_LITE;
  else process.env.COLANAS_LITE = prevLite;
  return cfg;
}

/** 1. 配置 */
let cfg = {};
let liteCfg = {};
try {
  cfg = loadConfig(false);
  liteCfg = loadConfig(true);
} catch (err) {
  check('config', false, `electron-builder.js 加载失败：${err.message}`);
}
if (cfg.appId) {
  check('app_id', cfg.appId === 'com.colanas.os', `appId=${cfg.appId}`);
  check(
    'product_name',
    cfg.productName === 'ColaNasOs 服务端',
    `productName=${cfg.productName}（安装包只是服务端，必须与客户端区分）`,
  );
  check(
    'output_dir',
    (cfg.directories || {}).output === 'dist_installer',
    `output=${(cfg.directories || {}).output}`,
  );
} else {
  check('config', false, 'electron-builder.js 缺少 appId');
}

/** 2. files / extraResources */
const files = cfg.files || [];
check(
  'files_cover',
  files.includes('dist/**/*') && files.includes('package.json'),
  files.join(','),
);
check('files_skip_maps', files.includes('!dist/**/*.map'), '源码映射不应进安装包');
check(
  'files_skip_artifacts',
  ['!dist/*.exe', '!dist/*.zip', '!dist/*.apk'].every((p) => files.includes(p)),
  'dist/ 下的历史安装包 / apk / zip 不能被塞进 app.asar（会把安装包体积翻倍）',
);

const extra = cfg.extraResources || [];
const findEntry = (list, to) => (list || []).find((e) => e && e.to === to);
const webEntry = findEntry(extra, 'web');
check(
  'web_assets',
  Boolean(webEntry) && webEntry.from === 'apps/colanas_os/build/web',
  webEntry ? `from=${webEntry.from} to=${webEntry.to}` : '缺少 Web 产物 extraResources',
);
const contractEntry = findEntry(extra, 'contracts');
check(
  'contracts_assets',
  Boolean(contractEntry) && contractEntry.from === 'contracts',
  contractEntry ? `from=${contractEntry.from} to=${contractEntry.to}` : '缺少 contracts extraResources',
);

/** 3. 完整包 / 精简包 */
const fullModels = findEntry(extra, 'models');
check(
  'models_full',
  Boolean(fullModels) && fullModels.from === 'vendor/models',
  fullModels ? `完整包含 ${fullModels.from}` : '完整包缺少 models',
);
const liteExtra = liteCfg.extraResources || [];
check('models_lite', !findEntry(liteExtra, 'models'), '精简包不应包含 models');

// 本地语音合成（Qwen3-TTS + llama.cpp）：二进制 + 内置音色 + ffmpeg 随包；
// 1.4GB 权重**不进包**（用户自己下）。少任何一项，装机版就是「点试听没反应」。
const llamaEntry = findEntry(extra, 'llama');
check(
  'tts_llama_bin',
  Boolean(llamaEntry) && llamaEntry.from === 'vendor/llama',
  llamaEntry ? `from=${llamaEntry.from}` : '完整包缺少 llama 二进制（语音合成会不可用）',
);
check(
  'tts_llama_lite',
  !findEntry(liteExtra, 'llama'),
  '精简包不含语音模型，二进制也不必带',
);
check(
  'tts_voices',
  Boolean(findEntry(extra, 'voices')) && findEntry(extra, 'voices').from === 'vendor/voices',
  '完整包缺少内置参考音色（开箱没有可用音色）',
);
check(
  'tts_ffmpeg',
  Boolean(findEntry(extra, 'ffmpeg')) && findEntry(extra, 'ffmpeg').from === 'vendor/ffmpeg',
  '完整包缺少 ffmpeg（wav → mp3 会失败，只能落 wav）',
);
const modelFilter = String((fullModels && fullModels.filter || []).join(','));
check(
  'tts_model_filter',
  !fullModels || modelFilter.includes('!qwen3-tts/**'),
  '1.4GB 的 Qwen3-TTS 权重不应进安装包（应由用户 npm run tts:model 下载）',
);
check(
  'tts_no_python',
  !findEntry(extra, 'python-runtime'),
  '不再需要 python 运行时（旧 Kokoro 方案已移除）',
);
// 一键下载：脚本不在 asar 里（files 排除 tool/**），必须由 extraResources 送到
// resources/tool/tts-model.js，否则装机版点「下载」只会报「找不到下载脚本」。
const toolEntry = findEntry(extra, 'tool');
check(
  'tts_model_script',
  Boolean(toolEntry) &&
    toolEntry.from === 'tool' &&
    (toolEntry.filter || []).includes('tts-model.js'),
  toolEntry ? `from=${toolEntry.from} filter=${(toolEntry.filter || []).join(',')}` : '缺少一键下载脚本',
);
check(
  'lite_artifact_name',
  String((liteCfg.win || {}).artifactName || '').includes('-lite-'),
  `lite artifactName=${(liteCfg.win || {}).artifactName}`,
);
check(
  'lite_web_assets',
  Boolean(findEntry(liteExtra, 'web')) && Boolean(findEntry(liteExtra, 'contracts')),
  '精简包也必须带 Web 与契约',
);

/** 4. 运行时接线 */
const main = read('electron/main.ts');
check(
  'web_dir_env',
  main.includes('COLANAS_WEB_DIR') && main.includes('app.isPackaged'),
  '主进程未在打包形态设置 COLANAS_WEB_DIR',
);
// 2026-11-10 起服务端外壳是「纯托盘 + 内核守护」：不再内嵌 BrowserWindow，
// 界面一律交给系统浏览器打开。这里校验的正是这个约定。
check(
  'tray_shell_no_window',
  main.includes('new Tray(') && !main.includes('new BrowserWindow('),
  '服务端应为纯托盘（new Tray）且不创建 BrowserWindow',
);
check(
  'tray_icon_packaged',
  main.includes("'tray16.png'") && main.includes("'tray.png'"),
  '托盘图标应使用与安装包同一套品牌图（tray16.png / tray.png）',
);
check(
  'tray_icon_shipped',
  (cfg.extraResources || []).some(
    (e) => e && e.to === '.' && (e.filter || []).includes('tray16.png'),
  ),
  'extraResources 未把 tray16.png / tray.png 送到安装目录',
);
check(
  'contracts_dir_env',
  main.includes('COLANAS_CONTRACTS_DIR') && main.includes("'contracts'"),
  '主进程未在打包形态设置 COLANAS_CONTRACTS_DIR（内核会读不到 locales.json）',
);
const host = read('electron/kernel-host.ts');
check(
  'data_init',
  host.includes('initDataDir('),
  '内核启动未执行 initDataDir（数据目录初始化）',
);

const serverNsh = read('resources/installer.nsh');

/** 4.1 P5-T2/T3 Rust 托盘壳 + 自定义 NSIS 安装器（_Rust 包不再包含 Electron） */
const rustPackSrc = read('tool/build-pack-rust.js');
const rustNsis = read('resources/installer-rust.nsi');
const shellCargo = read('Rust/crates/colanas-shell/Cargo.toml');
const shellMain = read('Rust/crates/colanas-shell/src/main.rs');
check(
  'rust_shell_crate',
  shellCargo.includes('name = "colanas-shell"') &&
    shellCargo.includes('name = "ColaNasOs"') &&
    shellCargo.includes('tray-icon') &&
    shellCargo.includes('winit'),
  'colanas-shell 应为 tray-icon + winit 的 ColaNasOs 托盘壳',
);
check(
  'rust_shell_tray',
  shellMain.includes('TrayIconBuilder') &&
    shellMain.includes('打开 Web 页面') &&
    shellMain.includes('开机自动启动') &&
    shellMain.includes('检查更新') &&
    shellMain.includes('退出'),
  '托盘菜单应包含版本 / 打开 Web 页面 / 开机自动启动 / 检查更新 / 退出',
);
check(
  'rust_shell_single_instance',
  shellMain.includes('CreateMutexW') && shellMain.includes('GET /health HTTP/1.1'),
  '托盘壳应使用命名互斥 + /health 探活实现单实例',
);
check(
  'rust_shell_autostart',
  shellMain.includes('RegSetValueExW') &&
    shellMain.includes('colanas-codesign') === false &&
    shellMain.includes('CurrentVersion') && shellMain.includes('RegDeleteValueW'),
  '托盘壳应写 HKCU Run 开机自启注册表',
);
check(
  'rust_shell_kernel_guard',
  shellMain.includes('LISTENING ') &&
    shellMain.includes('COLANAS_SHUTDOWN_TOKEN') &&
    shellMain.includes('COLANAS_PARENT_PID') &&
    shellMain.includes('/__colanas/shutdown') &&
    shellMain.includes('MAX_RESTARTS'),
  '托盘壳应解析 LISTENING 端口、带令牌优雅关停并限制重启次数',
);
check(
  'rust_shell_lifecycle_log',
  shellMain.includes('lifecycle.log') && shellMain.includes('COLANAS_LAUNCH_LOG'),
  '托盘壳应写 lifecycle.log 并支持 COLANAS_LAUNCH_LOG',
);
check(
  'rust_pack_staging',
  rustPackSrc.includes('colanas-shell') &&
    rustPackSrc.includes('ColaNasOs.exe') &&
    rustPackSrc.includes('colanas-server.exe') &&
    rustPackSrc.includes('onnxruntime.dll') &&
    rustPackSrc.includes('!qwen3-tts') === false &&
    rustPackSrc.includes("['kokoro', 'qwen3-tts', 'mt']"),
  'build-pack-rust 应构建壳+内核并暂存完整的 resources 与模型过滤',
);
check(
  'rust_pack_rust_cli',
  rustPackSrc.includes("'-p', 'colanas-cli'") &&
    rustPackSrc.includes("path.join(res, 'cli')") &&
    rustPackSrc.includes('SKILL.md') &&
    !rustPackSrc.includes('vendor/node') &&
    !rustPackSrc.includes("'resources', 'node'") &&
    !rustPackSrc.includes('COLANAS_NODE_EXE'),
  'build-pack-rust 应内置纯 Rust CLI（resources/cli/colanas.exe + SKILL.md），不再打包 Node',
);
check(
  'rust_pack_no_electron',
  !rustPackSrc.includes("'electron-builder', 'cli.js'") &&
    !rustPackSrc.includes('require(\'electron-builder\')') &&
    rustPackSrc.includes('installer-rust.nsi') &&
    rustPackSrc.includes('makensis'),
  '_Rust 包必须走自定义 NSIS，不再经过 electron-builder',
);
check(
  'rust_nsis_meta',
  rustNsis.includes('Unicode true') &&
    rustNsis.includes('ColaNasOs 服务端') &&
    rustNsis.includes('ColaNasOsServer') &&
    rustNsis.includes('Uninstall ColaNasOs.exe') &&
    rustNsis.includes('Uninstall\\ColaNasOs'),
  'installer-rust.nsi 应使用独立安装目录与卸载注册表',
);
check(
  'rust_nsis_upgrade_rollback',
  rustNsis.includes('$INSTDIR.prev') &&
    rustNsis.includes('Rename "$INSTDIR" "$INSTDIR.prev"') &&
    rustNsis.includes('extract_failed') &&
    rustNsis.includes('WriteUninstaller'),
  '安装器应支持升级备份 / 解压失败回滚 / 写卸载器',
);
check(
  'rust_nsis_uninstall',
  rustNsis.includes('DeleteRegValue HKCU "${RUN_KEY}" "${RUN_VALUE}"') &&
    rustNsis.includes('DeleteRegKey HKCU "${REG_UNINSTALL}"') &&
    rustNsis.includes('RMDir /r "$INSTDIR"') &&
    !rustNsis.includes('Delete "$APPDATA'),
  '卸载器应删快捷方式 / 自启 / 注册表 / 安装目录，且保留 %APPDATA% 数据目录',
);
check(
  'rust_signing_support',
  rustPackSrc.includes('.devcert') &&
    rustPackSrc.includes('sign.json') &&
    rustPackSrc.includes('signtool') &&
    rustPackSrc.includes('--sign'),
  'build-pack-rust 应支持 --sign 签名壳体 / 内核 / 安装器',
);
const buildPackSrc = read('tool/build-pack.js');
check(
  'rust_pack_canonical_installer',
  rustPackSrc.includes('ColaNasOs-Server-${version}-Setup.exe') &&
    rustPackSrc.includes('ColaNasOs-Server-${version}-x64-lite-setup.exe') &&
    !rustPackSrc.includes('_Rust-Setup.exe') &&
    !rustPackSrc.includes('_Rust-setup.exe'),
  'Rust 打包输出应使用正式文件名 ColaNasOs-Server-<version>-Setup.exe（不再带 _Rust）',
);
check(
  'rust_pack_debug_cleanup',
  rustPackSrc.includes('cleanupDebugTarget') &&
    rustPackSrc.includes("'target', 'debug'") &&
    rustPackSrc.includes('--keep-debug'),
  'build-pack-rust 打包成功后应清理 Rust/target/debug（--keep-debug 可保留）',
);
check(
  'rust_default_pack',
  buildPackSrc.includes("args.includes('--legacy-ts')") &&
    buildPackSrc.includes('if (!legacyTs)') &&
    buildPackSrc.includes('build-pack-rust.js'),
  'build-pack.js 默认走 Rust 打包，旧 TS/Electron 只在显式 --legacy-ts 时本机回退',
);
check(
  'release_rust_only',
  read('tool/release/release.js').includes('buildVersionDirRust(versionDir, product)') &&
    !read('tool/release/release.js').includes('rustServer ? buildVersionDirRust'),
  'release.js 只生成 Rust 服务端版本目录，不再回退旧 TS 布局',
);
check(
  'kernel_switch_main',
  main.includes("process.env.COLANAS_KERNEL === 'ts' ? 'ts' : 'rust'") &&
    main.includes("'colanas_os_server'") &&
    main.includes('DEFAULT_PORT = RUST_MODE ? 7789 : 7788') &&
    main.includes('COLANAS_RUST_SERVER_EXE') &&
    main.includes('COLANAS_ORT_DYLIB') &&
    read('tool/build-pack.js').includes('stageElectronRustAssets') &&
    read('electron-builder.js').includes('electron-rust'),
  'main.ts 应默认 Rust（COLANAS_KERNEL=ts 回退），并在过渡 Electron 包内带上 resources/rust 内核',
);
check(
  'kernel_switch_host',
  host.includes("process.env.COLANAS_KERNEL === 'ts' ? 'ts' : 'rust'") &&
    host.includes('function startRustKernel') &&
    host.includes("spawn(exe, ['serve']") &&
    host.includes('COLANAS_SHUTDOWN_TOKEN') &&
    host.includes('COLANAS_PARENT_PID'),
  'kernel-host.ts 应默认 Rust（COLANAS_KERNEL=ts 回退）并实现 Rust 内核启动/关停/心跳',
);
const autostartSrc = read('electron/autostart.ts');
const versionedSrc = read('electron/versioned.ts');
check(
  'rust_data_dir_isolated',
  autostartSrc.includes('colanas_os_server') &&
    versionedSrc.includes('colanas_os_server') &&
    autostartSrc.includes("process.env.COLANAS_KERNEL === 'ts'") &&
    versionedSrc.includes("process.env.COLANAS_KERNEL === 'ts'"),
  'autostart.ts / versioned.ts 应默认切到 colanas_os_server（COLANAS_KERNEL=ts 才回退旧目录）',
);

/** 5. 脚本与版本 */
const pkg = JSON.parse(read('package.json'));
const scripts = pkg.scripts || {};
check(
  'npm_scripts',
  Boolean(scripts.pack) &&
    Boolean(scripts.dist) &&
    Boolean(scripts['dist:lite']) &&
    Boolean(scripts['dist:rust']) &&
    Boolean(scripts['dist:rust:signed']) &&
    Boolean(scripts['pack:rust']) &&
    Boolean(scripts['smoke:packaged']) &&
    Boolean(scripts['smoke:install:rust']),
  `pack=${Boolean(scripts.pack)} dist=${Boolean(scripts.dist)} lite=${Boolean(scripts['dist:lite'])} rust=${Boolean(scripts['dist:rust'])}`,
);
check(
  'config_not_in_package',
  !pkg.build,
  'package.json#build 与 electron-builder.js 只能留一份',
);
check(
  'version_scripts',
  Boolean(scripts['version:sync']) && Boolean(scripts['version:check']),
  `version:check=${Boolean(scripts['version:check'])}`,
);

/**
 * 5.1 产物命名必须标清「服务端 / 客户端」
 *
 * 用户装完分不清装的是哪一个，是实打实踩过的坑（服务端和客户端都叫 ColaNasOs）。
 * 这里把命名钉在门禁上：服务端带 `Server`、PC 客户端带 `Client`、安卓也带 `Client`，
 * 且都落在 `dist_installer/`，找产物只有一个目录。
 */
check(
  'server_artifact_name',
  String((cfg.win || {}).artifactName || '').startsWith('ColaNasOs-Server-'),
  `win.artifactName=${(cfg.win || {}).artifactName}（服务端文件名必须带 Server）`,
);
const clientScript = read('tool/build-client-installer.js');
check(
  'client_artifact_name',
  clientScript.includes("'dist_installer'") &&
    clientScript.includes('ColaNasOs-Client-${version}-Setup.exe'),
  '客户端安装包应输出到 dist_installer/ 且文件名带 Client',
);
check(
  'client_installer_name',
  clientScript.includes("'ColaNasOs 客户端'"),
  '客户端安装包的显示名必须是「ColaNasOs 客户端」',
);
// 默认安装目录不能带中文：命令行 / 脚本 / 备份工具处理非 ASCII 路径都要额外转码。
// 显示名仍保留「服务端 / 客户端」，只有目录名是 ASCII。
check(
  'install_dir_ascii_server',
  serverNsh.includes('!macro customInit') && serverNsh.includes('ColaNasOsServer'),
  '服务端默认安装目录必须是 ASCII 的 ColaNasOsServer（resources/installer.nsh#customInit）',
);
check(
  'install_dir_ascii_client',
  clientScript.includes('Programs\\\\ColaNasOsClient'),
  '客户端默认安装目录必须是 ASCII 的 ColaNasOsClient（tool/build-client-installer.js#InstallDir）',
);
const androidScript = fs.existsSync(path.join(root, 'build-android.bat'))
  ? read('build-android.bat')
  : '';
check(
  'android_artifact_name',
  androidScript.includes('ColaNasOs-Client-%VER%-android-arm64.apk'),
  '安卓包应输出到 dist_installer/ 且文件名带 Client（安卓包是客户端）',
);

/** 6. 产物（可选） */
const outDir = path.join(root, 'dist_installer');
const unpackedDir = path.join(outDir, 'win-unpacked');
// 过渡期 win-unpacked 可能是旧版 ColaNasOs.exe 或 Rust 分支 ColaNasOs.exe，两者都按同一标准验收。
const unpackedExeName = ['ColaNasOs.exe', 'ColaNasOs.exe'].find((name) =>
  fs.existsSync(path.join(unpackedDir, name)),
);
const unpacked = unpackedExeName ? path.join(unpackedDir, unpackedExeName) : path.join(unpackedDir, 'ColaNasOs.exe');
const installers = fs.existsSync(outDir)
  ? fs.readdirSync(outDir).filter((f) => /setup\.exe$|\.dmg$|\.AppImage$|\.deb$/i.test(f))
  : [];
if (fs.existsSync(unpacked)) {
  const resWeb = path.join(unpackedDir, 'resources', 'web', 'index.html');
  const resLocales = path.join(unpackedDir, 'resources', 'contracts', 'locales.json');
  const resModels = path.join(unpackedDir, 'resources', 'models');
  const asar = path.join(unpackedDir, 'resources', 'app.asar');
  check('unpacked_web', fs.existsSync(resWeb), `resources/web/index.html ${fs.existsSync(resWeb) ? '存在' : '缺失'}`);
  check(
    'unpacked_contracts',
    fs.existsSync(resLocales),
    `resources/contracts/locales.json ${fs.existsSync(resLocales) ? '存在' : '缺失（内核启动会 ENOENT）'}`,
  );
  if (unpackedExeName === 'ColaNasOs.exe') {
    const rustKernel = path.join(unpackedDir, 'resources', 'rust', 'colanas-server.exe');
    const rustOrt = path.join(unpackedDir, 'resources', 'rust', 'onnxruntime.dll');
    check(
      'unpacked_rust_kernel',
      fs.existsSync(rustKernel),
      `resources/rust/colanas-server.exe ${fs.existsSync(rustKernel) ? '存在' : '缺失'}`,
    );
    const rustCli = path.join(unpackedDir, 'resources', 'cli', 'colanas.exe');
    const rustSkill = path.join(unpackedDir, 'resources', 'cli', 'SKILL.md');
    const rustNode = path.join(unpackedDir, 'resources', 'node', 'node.exe');
    const rustJsCli = path.join(unpackedDir, 'resources', 'cli', 'colanas_cli.js');
    check(
      'unpacked_rust_ort',
      fs.existsSync(rustOrt),
      `resources/rust/onnxruntime.dll ${fs.existsSync(rustOrt) ? '存在' : '缺失'}`,
    );
    const rustJsSidecar = path.join(unpackedDir, 'resources', 'sidecars', 'photo-ai', 'main.js');
    const rustToolJs = path.join(unpackedDir, 'resources', 'tool', 'tts-model.js');
    check(
      'unpacked_rust_cli',
      fs.existsSync(rustCli) &&
        fs.existsSync(rustSkill) &&
        !fs.existsSync(rustJsCli) &&
        !fs.existsSync(rustNode) &&
        !fs.existsSync(rustJsSidecar) &&
        !fs.existsSync(rustToolJs),
      `resources/cli/colanas.exe+SKILL.md ${fs.existsSync(rustCli) && fs.existsSync(rustSkill) ? '存在' : '缺失'}；无 Node/JS CLI/JS 下载脚本`,
    );
    check(
      'unpacked_rust_no_electron',
      !fs.existsSync(asar) && !fs.existsSync(path.join(unpackedDir, 'ffmpeg.dll')),
      'Rust 托盘壳包不应再包含 Electron 运行时 / app.asar',
    );
  } else {
    check('unpacked_asar', fs.existsSync(asar), `app.asar ${fs.existsSync(asar) ? '存在' : '缺失'}`);
  }
  console.log(`[info]   unpacked_models     ${fs.existsSync(resModels) ? '存在（完整包）' : '缺失（精简包）'}`);
}
if (installers.length) {
  const sizes = installers.map(
    (f) => `${f}=${(fs.statSync(path.join(outDir, f)).size / 1048576).toFixed(1)}MB`,
  );
  check('installer_artifact', true, sizes.join(', '));
} else {
  console.log('[info]   installer_artifact   尚未产出（npm run dist / dist:lite 生成，默认 Rust）');
}

for (const r of results) console.log(`${r.ok ? '[OK]  ' : '[FAIL]'} ${r.name.padEnd(20)} ${r.detail}`);
const failed = results.filter((r) => !r.ok);
console.log(`\n[installer] ${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);