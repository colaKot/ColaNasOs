#!/usr/bin/env node
/**
 * 给 Web 产物打上构建号（`build-web.bat` 在 `flutter build web` 之后自动调用）。
 *
 * 为什么要有这一步：
 *   Flutter 产出的入口与引擎是固定文件名 —— `main.dart.js`、`canvaskit.wasm`。
 *   文件名不变，浏览器就没法区分「旧产物」和「新产物」，只能靠
 *   `cache-control: no-cache` 每次回源：每次打开都要重新下载并重新编译
 *   这 ~14MB，本机也一样慢（慢的不是网络，是传输后的解析/编译）。
 *
 *   所以构建后算一个内容哈希：
 *     - 写 `build-stamp.json`（内核据此判断哪些 URL 可以给 immutable 长缓存）；
 *     - 把构建号写进 `build/web/flutter_bootstrap.js`，引导脚本再把它拼到
 *       `main.dart.js?v=<buildId>` 上。内容一变 URL 就变 → 旧缓存自然失效。
 *
 * 幂等：重复跑只会把构建号刷成最新算出来的那个。
 */
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

// tool/ 在仓库根下一层
const root = path.join(__dirname, '..');
const web = path.join(root, 'apps', 'colanas_os', 'build', 'web');
const STAMP = 'build-stamp.json';
const BOOT = 'flutter_bootstrap.js';
const VAR = /(var COLANAS_WEB_BUILD = ')([^']*)(';)/;

/** 参与构建号计算的文件：入口 + 资源清单 + 引擎。任一内容变化都算新构建。 */
const HASH_INPUTS = [
  'main.dart.js',
  'main.dart.wasm',
  'index.html',
  'manifest.json',
  'assets/AssetManifest.bin',
  'assets/AssetManifest.json',
  'canvaskit/canvaskit.wasm',
];

function fail(msg) {
  console.error(`[x] ${msg}`);
  process.exit(1);
}

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function main() {
  if (!fs.existsSync(path.join(web, 'index.html'))) {
    fail(`找不到 Web 产物：${web}（先跑 build-web.bat 或 flutter build web）`);
  }

  const hash = crypto.createHash('sha256');
  let inputs = 0;
  for (const rel of HASH_INPUTS) {
    const p = path.join(web, rel);
    if (!fs.existsSync(p)) continue;
    hash.update(rel);
    hash.update('\0');
    hash.update(fs.readFileSync(p));
    inputs += 1;
  }
  if (inputs === 0) fail('Web 产物里没有任何可识别文件（main.dart.js 缺失？）');
  const buildId = hash.digest('hex').slice(0, 12);

  const kitPath = path.join(web, 'canvaskit', 'canvaskit.wasm');
  const canvaskit = fs.existsSync(kitPath) ? sha256(kitPath).slice(0, 8) : '';

  const bootPath = path.join(web, BOOT);
  if (!fs.existsSync(bootPath)) fail(`产物里没有 ${BOOT}`);
  const boot = fs.readFileSync(bootPath, 'utf-8');
  if (!VAR.test(boot)) {
    fail(`${BOOT} 里找不到构建号占位（模板里应有 var COLANAS_WEB_BUILD = '…';）`);
  }
  const patched = boot.replace(VAR, (_m, head, _old, tail) => head + buildId + tail);
  if (patched !== boot) fs.writeFileSync(bootPath, patched, 'utf-8');

  const mainJs = path.join(web, 'main.dart.js');
  const stamp = {
    buildId,
    canvaskit,
    mainJsBytes: fs.existsSync(mainJs) ? fs.statSync(mainJs).size : 0,
    builtAt: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(web, STAMP), `${JSON.stringify(stamp, null, 2)}\n`, 'utf-8');

  console.log(
    `[ok] web build ${buildId}（canvaskit ${canvaskit || 'n/a'}，${inputs} 个输入，main.dart.js ${(stamp.mainJsBytes / 1048576).toFixed(1)}MB）`,
  );
}

main();
