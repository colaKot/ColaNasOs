#!/usr/bin/env node
/**
 * 安装器验收（SP4-03 的「干净机器」环节，Windows）：
 *
 *   npm run dist            # 先出安装器（或 dist:lite / dist:rust）
 *   npm run smoke:install            # 旧版 Electron 服务端安装包
 *   npm run smoke:install:rust       # 新版 Rust 托盘壳自定义 NSIS 安装包
 *
 * 流程：
 *   1. 用 NSIS 静默安装到隔离目录（`/S /D=`）
 *   2. 校验安装目录结构（旧版：exe / app.asar / web / contracts；
 *      Rust 版：ColaNasOs_Rust.exe / resources/rust/colanas-server_Rust.exe + onnxruntime.dll /
 *      web / contracts / 无 Electron app.asar / 卸载器）
 *   3. 对**安装后的程序**跑一遍 `smoke:packaged` 探针（health / Web 首页 / 未登录 401 / 首启初始化）
 *   4. 升级链路：在同一隔离数据目录跑 `smoke:updater`（版本目录 D101→D102 + 指针切换 + 回滚 + 签名）
 *      Rust 版额外做一次真实覆盖升级：重新静默安装到同一目录，校验旧文件被替换、用户数据保留
 *   5. 静默卸载并等待安装目录被清理；Rust 版额外核对注册表/快捷方式/自启清理与数据目录保留
 *
 * 说明：NSIS 安装会写入 HKCU（开始菜单/桌面快捷方式、卸载项），卸载会一并清理；
 * 脚本只删除自己指定的隔离目录，不触碰用户已有安装与真实数据目录。
 *
 * 用法：node tool/check/install-smoke.js [--rust] [--installer=<setup.exe>] [--keep]
 *   --rust      测试 Rust 服务端安装包（ColaNasOs-Server-<ver>-Setup.exe，兼容历史 _Rust-Setup.exe）
 *   --keep      卸载后保留隔离目录（排查用）
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { TextDecoder } = require('node:util');

const root = path.join(__dirname, '..', '..');
const args = Object.fromEntries(
  process.argv
    .slice(2)
    .map((a) => /^--([^=]+)(?:=(.*))?$/.exec(a))
    .filter(Boolean)
    .map((m) => [m[1], m[2] === undefined ? '1' : m[2]]),
);
const keep = args.keep === '1';
const pkgVersion = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')).version;
const rust = args.rust === '1' || (args.installer && /_Rust/i.test(args.installer));

const outDir = path.join(root, 'dist_installer');
const workDir = path.join(root, '.devdata', rust ? 'install-smoke-rust' : 'install-smoke');
const targetDir = path.join(workDir, 'app');
const dataDir = path.join(workDir, 'data');
const port = Number(args.port || (rust ? 7801 : 7800));

const results = [];
const check = (name, ok, detail) => results.push({ name, ok, detail: detail || '' });

function findInstaller() {
  if (args.installer) {
    const p = path.resolve(args.installer);
    return fs.existsSync(p) ? p : null;
  }
  if (!fs.existsSync(outDir)) return null;
  const setups = fs
    .readdirSync(outDir)
    // 只测服务端安装包：客户端安装包（ColaNasOs-Client-*）不装内核，测它没有意义
    .filter(
      (f) =>
        /setup[^\\/]*\.exe$/i.test(f) &&
        !/uninstall/i.test(f) &&
        !/^ColaNasOs-Client-/i.test(f) &&
        // 2026-12-29 起 Rust 服务端安装包使用正式名 ColaNasOs-Server-<ver>-Setup.exe（不带 _Rust）；
        // 同时兼容历史 _Rust 命名的已签名产物。
        (rust
          ? /_Rust/i.test(f) || f.startsWith(`ColaNasOs-Server-${pkgVersion}-`)
          : !/_Rust/i.test(f)),
    )
    .sort((a, b) => {
      // 优先完整包（ColaNasOs-Server-*），其次精简包（*-lite-setup.exe）；同版本优先正式名。
      const rank = (n) => (/-lite-/.test(n) ? 1 : 0);
      const legacyName = (n) => (rust && /_Rust/i.test(n) ? 1 : 0);
      return (
        rank(a) - rank(b) ||
        legacyName(a) - legacyName(b) ||
        fs.statSync(path.join(outDir, b)).mtimeMs - fs.statSync(path.join(outDir, a)).mtimeMs
      );
    });
  return setups.length ? path.join(outDir, setups[0]) : null;
}

const installer = findInstaller();
if (!installer) {
  console.error(
    `[smoke:install] 找不到安装器；先执行 ${rust ? 'npm run dist（Rust，或 dist:lite）' : 'npm run build && node tool/build-pack.js --legacy-ts --dir（旧 TS 回退）'}`,
  );
  process.exit(1);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(predicate, timeoutMs, stepMs = 500) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    await sleep(stepMs);
  }
  return predicate();
}

function regQuery(key, valueName) {
  const argv = ['query', key, '/reg:64'];
  if (valueName) argv.push('/v', valueName);
  const r = spawnSync('reg', argv, { windowsHide: true });
  const buf = Buffer.concat([r.stdout || Buffer.alloc(0), r.stderr || Buffer.alloc(0)]);
  let out = buf.toString('utf8');
  if (out.includes('\uFFFD')) {
    try {
      out = new TextDecoder('gbk').decode(buf);
    } catch {
      /* 保留 utf8 结果 */
    }
  }
  return { status: r.status, out };
}

function regAdd(key, valueName, data) {
  return spawnSync(
    'reg',
    ['add', key, '/v', valueName, '/t', 'REG_SZ', '/d', data, '/f', '/reg:64'],
    { encoding: 'utf8', windowsHide: true },
  );
}

function regDeleteValue(key, valueName) {
  return spawnSync('reg', ['delete', key, '/v', valueName, '/f', '/reg:64'], {
    encoding: 'utf8',
    windowsHide: true,
  });
}

function shellKnownFolder(name) {
  const r = spawnSync(
    'powershell',
    ['-NoProfile', '-NonInteractive', '-Command', `[Environment]::GetFolderPath('${name}')`],
    { encoding: 'utf8', windowsHide: true },
  );
  return (r.stdout || '').trim();
}

(async () => {
  console.log(`[smoke:install] 模式=${rust ? 'rust' : 'electron'} 安装器=${path.relative(root, installer)}`);
  fs.rmSync(workDir, { recursive: true, force: true });
  fs.mkdirSync(targetDir, { recursive: true });

  // 1. 静默安装（NSIS：/D 必须是最后一个参数且不带引号）
  const install = spawnSync(installer, ['/S', `/D=${targetDir}`], {
    cwd: path.dirname(installer),
    stdio: 'ignore',
    timeout: 240000,
  });
  const exeName = rust ? 'ColaNasOs_Rust.exe' : 'ColaNasOs.exe';
  const exe = path.join(targetDir, exeName);
  const installed = await waitFor(() => fs.existsSync(exe), 120000);
  check('silent_install', install.status === 0 && installed, `status=${install.status} exe=${installed}`);
  if (!installed) {
    finish();
    return;
  }

  // 2. 安装目录结构
  const web = path.join(targetDir, 'resources', 'web', 'index.html');
  const locales = path.join(targetDir, 'resources', 'contracts', 'locales.json');
  const models = path.join(targetDir, 'resources', 'models');
  const uninstaller = path.join(
    targetDir,
    rust ? 'Uninstall ColaNasOs_Rust.exe' : 'Uninstall ColaNasOs.exe',
  );
  if (rust) {
    const kernel = path.join(targetDir, 'resources', 'rust', 'colanas-server_Rust.exe');
    const ort = path.join(targetDir, 'resources', 'rust', 'onnxruntime.dll');
    const cliExe = path.join(targetDir, 'resources', 'cli', 'colanas.exe');
    const cliSkill = path.join(targetDir, 'resources', 'cli', 'SKILL.md');
    check('installed_rust_kernel', fs.existsSync(kernel), 'resources/rust/colanas-server_Rust.exe');
    check('installed_rust_ort', fs.existsSync(ort), 'resources/rust/onnxruntime.dll');
    check(
      'installed_rust_cli',
      fs.existsSync(cliExe) && fs.existsSync(cliSkill) && !fs.existsSync(path.join(targetDir, 'resources', 'node', 'node.exe')),
      'resources/cli/colanas.exe + SKILL.md（无 resources/node）',
    );
    check(
      'installed_no_electron',
      !fs.existsSync(path.join(targetDir, 'resources', 'app.asar')) &&
        !fs.existsSync(path.join(targetDir, 'ffmpeg.dll')),
      '不应包含 Electron app.asar / ffmpeg.dll',
    );
  } else {
    const asar = path.join(targetDir, 'resources', 'app.asar');
    check('installed_asar', fs.existsSync(asar), `resources/app.asar ${fs.existsSync(asar) ? '存在' : '缺失'}`);
  }
  check('installed_web', fs.existsSync(web), `resources/web/index.html ${fs.existsSync(web) ? '存在' : '缺失'}`);
  check(
    'installed_contracts',
    fs.existsSync(locales),
    `resources/contracts/locales.json ${fs.existsSync(locales) ? '存在' : '缺失'}`,
  );
  check(
    'installed_uninstaller',
    fs.existsSync(uninstaller),
    `${path.basename(uninstaller)} ${fs.existsSync(uninstaller) ? '存在' : '缺失'}`,
  );
  console.log(`[info]   installed_models      ${fs.existsSync(models) ? '存在（完整包）' : '缺失（精简包）'}`);

  // 3. 对安装后的程序跑运行探针（复用 packaged-runtime，独立端口 + 同区数据目录）
  const probeArgs = [
    path.join(root, 'tool', 'check', 'packaged-runtime.js'),
    `--bin=${exe}`,
    `--port=${port}`,
    `--data=${dataDir}`,
  ];
  if (rust) probeArgs.push('--rust');
  const probe = spawnSync(process.execPath, probeArgs, {
    cwd: root,
    stdio: 'inherit',
    timeout: 180000,
  });
  check('runtime_probe', probe.status === 0, `packaged-runtime exit=${probe.status}`);

  // 3.4 Rust 壳首装播种（seedIfNeeded）：packaged-runtime 首次启动应在数据目录生成受管版本目录。
  const versionsDir = path.join(dataDir, 'versions');
  if (rust) {
    let seededId;
    try {
      seededId = JSON.parse(fs.readFileSync(path.join(versionsDir, 'current.json'), 'utf8')).id;
    } catch {
      seededId = null;
    }
    check(
      'seed_version_dir',
      typeof seededId === 'string' &&
        /^D\d+$/.test(seededId) &&
        fs.existsSync(path.join(versionsDir, seededId, 'kernel', 'colanas-server_Rust.exe')) &&
        fs.existsSync(path.join(versionsDir, seededId, 'version.json')) &&
        fs.existsSync(path.join(dataDir, 'boot.json')),
      `current=${seededId} boot=${fs.existsSync(path.join(dataDir, 'boot.json'))}`,
    );
    // 下面 updater-smoke 用 D101/D102 独立夹具验证版本目录逻辑；先清掉首装播种的 D11500，
    // 否则 activate(101) 会被「禁止降级」挡住、list 数量也不等于 2。
    fs.rmSync(versionsDir, { recursive: true, force: true });
  }

  // 3.5 升级/回滚链路：在同一个隔离数据目录下落版本目录（D101 → D102），
  //     与安装目录一起构成「安装 → 升级 → 回滚」可复现链路。
  const upgrade = spawnSync(
    process.execPath,
    [path.join(root, 'tool', 'check', 'updater-smoke.js'), `--root=${dataDir}`],
    { cwd: root, stdio: 'inherit', timeout: 120000 },
  );
  check('upgrade_smoke', upgrade.status === 0, `updater-smoke exit=${upgrade.status}`);

  let currentId;
  try {
    currentId = JSON.parse(fs.readFileSync(path.join(versionsDir, 'current.json'), 'utf8')).id;
  } catch {
    currentId = null;
  }
  check(
    'upgrade_versions_layout',
    fs.existsSync(path.join(versionsDir, 'D101')) && fs.existsSync(path.join(versionsDir, 'D102')),
    'versions/D101 + D102',
  );
  check('upgrade_current_pointer', currentId === 'D102', 'current=' + currentId);
  check(
    'upgrade_manifest_signed',
    fs.existsSync(path.join(versionsDir, 'D102', 'manifest.json')),
    'versions/D102/manifest.json',
  );

  if (rust) {
    const regApp = 'HKCU\\Software\\ColaNasOs_Rust';
    const regUninstall =
      'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\ColaNasOs_Rust';
    const runKey = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run';

    // 4a. 安装元数据 / 快捷方式
    const loc = regQuery(regApp, 'InstallLocation');
    check(
      'registry_install_location',
      loc.status === 0 && loc.out.toLowerCase().includes(targetDir.toLowerCase()),
      loc.out.trim().replace(/\s+/g, ' ').slice(0, 160),
    );
    const unReg = regQuery(regUninstall);
    check(
      'registry_uninstall_entry',
      unReg.status === 0 &&
        unReg.out.includes('ColaNasOs 服务端_Rust') &&
        unReg.out.includes('Uninstall ColaNasOs_Rust.exe'),
      unReg.out.trim().split('\n').length + ' 行',
    );
    const desktop = shellKnownFolder('Desktop');
    const programs = shellKnownFolder('Programs');
    const desktopLnk = path.join(desktop, 'ColaNasOs 服务端_Rust.lnk');
    const startLnk = path.join(programs, 'ColaNasOs 服务端_Rust', 'ColaNasOs 服务端_Rust.lnk');
    check(
      'shortcuts_created',
      Boolean(desktop) && Boolean(programs) && fs.existsSync(desktopLnk) && fs.existsSync(startLnk),
      `desktop=${fs.existsSync(desktopLnk)} startMenu=${fs.existsSync(startLnk)}`,
    );

    // 4b. 真实覆盖升级（复制升级）：重装同一安装包到同一目录
    const dataMarker = path.join(dataDir, 'upgrade-preserve.txt');
    const staleFile = path.join(targetDir, 'resources', 'stale-old-version.txt');
    fs.writeFileSync(dataMarker, 'keep-me');
    fs.writeFileSync(staleFile, 'old-version-leftover');
    const reinstall = spawnSync(installer, ['/S', `/D=${targetDir}`], {
      cwd: path.dirname(installer),
      stdio: 'ignore',
      timeout: 240000,
    });
    check('upgrade_reinstall_exit', reinstall.status === 0, `status=${reinstall.status}`);
    check(
      'upgrade_replaced_files',
      !fs.existsSync(staleFile) && fs.existsSync(exe) && fs.existsSync(uninstaller),
      '旧安装目录文件应被替换为新版本',
    );
    check('upgrade_preserved_data', fs.readFileSync(dataMarker, 'utf8') === 'keep-me', '用户数据目录保留');
    check(
      'upgrade_cleanup_backup',
      !fs.existsSync(`${targetDir}.prev`) && fs.existsSync(exe),
      `${targetDir}.prev 应清理`,
    );

    // 4c. 卸载演练（含伪造自启项清理）
    regAdd(runKey, 'ColaNasOs_Rust', `"${exe}"`);
    const un = spawnSync(uninstaller, ['/S'], {
      cwd: path.dirname(uninstaller),
      stdio: 'ignore',
      timeout: 120000,
    });
    const removed = await waitFor(() => !fs.existsSync(exe) && !fs.existsSync(targetDir), 90000);
    check('silent_uninstall', un.status === 0 && removed, `status=${un.status} removed=${removed}`);
    check('uninstall_registry_clean', regQuery(regApp).status !== 0 && regQuery(regUninstall).status !== 0, '两个注册表键应删除');
    check(
      'uninstall_shortcuts_clean',
      !fs.existsSync(desktopLnk) &&
        !fs.existsSync(path.dirname(startLnk)),
      '桌面与开始菜单快捷方式应删除',
    );
    const runAfter = regQuery(runKey, 'ColaNasOs_Rust');
    check('uninstall_autostart_clean', runAfter.status !== 0, 'Run 自启值应删除');
    check('uninstall_keeps_data', fs.existsSync(dataMarker), '用户数据目录应保留');
    regDeleteValue(runKey, 'ColaNasOs_Rust'); // 双保险，避免测试污染真实自启
  } else {
    // 4. 静默卸载（旧版 Electron 安装包）
    const un = spawnSync(uninstaller, ['/S'], {
      cwd: path.dirname(uninstaller),
      stdio: 'ignore',
      timeout: 120000,
    });
    const removed = await waitFor(() => !fs.existsSync(exe), 90000);
    check('silent_uninstall', un.status === 0 && removed, `status=${un.status} removed=${removed}`);
  }

  if (!keep) fs.rmSync(workDir, { recursive: true, force: true });
  finish();
})();

function finish() {
  for (const r of results) console.log(`${r.ok ? '[OK]  ' : '[FAIL]'} ${r.name.padEnd(24)} ${r.detail}`);
  const failed = results.filter((r) => !r.ok);
  console.log(`\n[smoke:install] ${results.length - failed.length}/${results.length} passed`);
  if (failed.length) {
    console.error('[smoke:install] 若安装目录残留，请手动检查：' + path.relative(root, workDir));
  }
  process.exit(failed.length ? 1 : 0);
}