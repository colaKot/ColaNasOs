#!/usr/bin/env node
/**
 * Web 产物自检：确认 `apps/colanas_os/build/web` 能在外网不可用、无缓存的内网环境里
 * 直接被内核（`http://127.0.0.1:7788/`）托管起来，而不是一片空白。
 *
 * 只查静态事实，不启动内核，因此可以进 CI：
 *   1. `index.html` 只引用 `flutter_bootstrap.js`，且没有劫持 `window._flutter`
 *      （劫持后 bootstrap 会复用假 loader，真 loader 永不创建 → 白屏）；
 *   2. `flutter_bootstrap.js` 把 `canvasKitBaseUrl` 指到本地 `canvaskit/`
 *      （默认会去 gstatic CDN，取不到引擎 → 白屏）；
 *   3. `fontFallbackBaseUrl` 指到本地 `fonts_fallback/s/`（汉字不出方块）；
 *   4. canvaskit / 字体镜像 / 入口脚本确实在产物里，且体积非零；
 *   5. 产物带构建戳（`build-stamp.json` 与 `flutter_bootstrap.js` 里的构建号一致），
 *      内核据此给 `main.dart.js?v=…` / `canvaskit/<hash>/…` 长缓存 ——
 *      缺了它只是退回 no-cache（每次打开全量重下 ≈14MB），页面仍能开，但要报出来。
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const web = path.join(root, 'apps', 'colanas_os', 'build', 'web');

let passed = 0;
let failed = 0;
const ok = (n, d) => {
  passed += 1;
  console.log('[OK]  ', n.padEnd(32), d === undefined ? '' : d);
};
const bad = (n, d) => {
  failed += 1;
  console.log('[FAIL]', n.padEnd(32), d);
};
const check = (n, c, d) => (c ? ok(n, d) : bad(n, d));

function readText(rel) {
  const p = path.join(web, rel);
  return fs.existsSync(p) ? fs.readFileSync(p, 'utf-8') : null;
}

function fileSize(rel) {
  const p = path.join(web, rel);
  return fs.existsSync(p) ? fs.statSync(p).size : 0;
}

function main() {
  const index = readText('index.html');
  const boot = readText('flutter_bootstrap.js');

  check('bundle_present', index !== null && boot !== null, web);
  if (index === null || boot === null) return;

  check('index_links_bootstrap', index.includes('flutter_bootstrap.js'));
  check(
    'index_no_flutter_hijack',
    !/Object\.defineProperty\(\s*window\s*,\s*['"]_flutter['"]/.test(index),
    '不要在 index.html 里改写 window._flutter',
  );
  // 只看我们自己的引导逻辑（`{{flutter_build_config}}` 之后），
  // 前面内联的 flutter.js 运行时本身就含 gstatic / serviceWorkerSettings 字样。
  const appPart = boot.slice(Math.max(0, boot.indexOf('_flutter.buildConfig')));

  check(
    'bootstrap_local_canvaskit',
    /canvasKitBaseUrl/.test(appPart) && /'canvaskit\/'/.test(appPart),
    'canvasKitBaseUrl 必须指到本地 canvaskit/',
  );
  check(
    'bootstrap_local_fonts',
    /fontFallbackBaseUrl\s*:\s*['"]fonts_fallback\/s\/['"]/.test(boot),
    'fontFallbackBaseUrl 必须指到本地 fonts_fallback/s/',
  );
  check(
    'bootstrap_no_service_worker',
    !/serviceWorkerSettings/.test(appPart),
    '入口不再靠 service worker 缓存，旧产物由构建号 URL 淘汰',
  );
  check('bootstrap_placeholders_filled', !boot.includes('{{'), '仍存在未替换的模板占位符');

  // 模板源文件里的口径：canvaskit 的哈希目录只能由「构建号非空」（= 走过 stamp-web.js）门控。
  // `flutter run`（5173）把同一份 web/ 交给 Flutter dev server，它只提供扁平 `canvaskit/`，
  // 而 debug 的 build config 里同样有 wasmHashes —— 照搬哈希目录就是 404 + 整页白屏。
  // 查模板而不是查产物：产物可能还没重建，这条要能在改完源码后立刻生效。
  const tplPath = path.join(root, 'apps', 'colanas_os', 'web', 'flutter_bootstrap.js');
  const tpl = fs.existsSync(tplPath) ? fs.readFileSync(tplPath, 'utf-8') : null;
  check(
    'bootstrap_kit_gated_by_build',
    !!tpl && /var kit = BUILD \?/.test(tpl),
    'canvaskit 哈希目录必须由构建号门控，否则 `flutter run`（5173）404 白屏',
  );

  // 构建戳：`main.dart.js?v=<buildId>` 与 `canvaskit/<hash>/` 是缓存命中/升级不读旧产物的前提。
  const parseStamp = (raw) => {
    if (raw === null) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  };
  const stamp = parseStamp(readText('build-stamp.json'));
  const buildInBoot = /var COLANAS_WEB_BUILD = '([0-9a-f]+)'/.exec(boot);
  check(
    'build_stamp_present',
    !!stamp &&
      /^[0-9a-f]{8,32}$/.test(String(stamp.buildId)) &&
      /^[0-9a-f]{8,16}$/.test(String(stamp.canvaskit)),
    stamp
      ? 'build-stamp.json 字段不合法'
      : '缺 build-stamp.json：先跑 build-web.bat（内部会跑 web:stamp）',
  );
  check(
    'bootstrap_build_id',
    !!stamp && !!buildInBoot && buildInBoot[1] === stamp.buildId,
    buildInBoot
      ? `bootstrap=${buildInBoot[1]} stamp=${stamp && stamp.buildId}`
      : '引导脚本里没有构建号',
  );

  check('main_dart_js', fileSize('main.dart.js') > 100_000, `${fileSize('main.dart.js')} bytes`);
  check(
    'canvaskit_js',
    fileSize('canvaskit/canvaskit.js') > 10_000,
    `${fileSize('canvaskit/canvaskit.js')} bytes`,
  );
  check(
    'canvaskit_wasm',
    fileSize('canvaskit/canvaskit.wasm') > 100_000,
    `${fileSize('canvaskit/canvaskit.wasm')} bytes`,
  );

  const fontsManifest = readText('fonts_fallback/manifest.json');
  check('fonts_manifest', fontsManifest !== null, '先跑 npm run fonts:fetch');
  if (fontsManifest !== null) {
    let count;
    try {
      const parsed = JSON.parse(fontsManifest);
      if (typeof parsed.count === 'number') count = parsed.count;
      else if (Array.isArray(parsed.items)) count = parsed.items.length;
      else if (Array.isArray(parsed)) count = parsed.length;
      else count = Object.keys(parsed).length;
    } catch {
      count = -1;
    }
    check('fonts_manifest_parse', count > 0, `entries=${count}`);
  }

  // ---- wasm（dart2wasm + skwasm）就绪检查（2026-12-29） ----
  // 源码级：前端不允许残留 dart:html（dart2wasm 分支不编译它），年度导出必须走 js_interop 分支。
  const libDir = path.join(root, 'apps', 'colanas_os', 'lib');
  const dartFiles = [];
  (function walkDart(dir) {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const abs = path.join(dir, e.name);
      if (e.isDirectory()) walkDart(abs);
      else if (e.name.endsWith('.dart')) dartFiles.push(abs);
    }
  })(libDir);
  const dartHtmlHits = dartFiles.filter((f) =>
    /^\s*import\s+['"]dart:html['"]/m.test(fs.readFileSync(f, 'utf-8')),
  );
  check(
    'no_dart_html',
    dartHtmlHits.length === 0,
    dartHtmlHits.length ? dartHtmlHits.map((f) => path.relative(root, f)).join(', ') : '0 处 import dart:html',
  );
  const annualExportPath = path.join(libDir, 'features', 'photo', 'annual', 'photo_annual_export.dart');
  const annualExport = fs.existsSync(annualExportPath) ? fs.readFileSync(annualExportPath, 'utf-8') : null;
  const annualExportCode = (annualExport || '').replace(/\/\/.*$/gm, '');
  check(
    'annual_export_guard',
    !!annualExport &&
      /if\s*\(dart\.library\.js_interop\)/.test(annualExportCode) &&
      !/if\s*\(dart\.library\.html\)/.test(annualExportCode),
    'photo_annual_export.dart 必须用 dart.library.js_interop 守卫（wasm 下才会编进 Web 实现）',
  );

  // 模板级（查 web/ 源码而不是产物：改完模板立刻生效，不依赖是否已重建产物）
  check(
    'bootstrap_wasm_allowlist',
    !!tpl && /wasmAllowList/.test(tpl),
    'web/flutter_bootstrap.js 需配置 wasmAllowList（Safari/Firefox 才会走 wasm）',
  );
  check(
    'bootstrap_wasm_paths_versioned',
    !!tpl &&
      tpl.includes('b.mainWasmPath = withVersion') &&
      tpl.includes('b.jsSupportRuntimePath = withVersion'),
    'mainWasmPath 与 jsSupportRuntimePath 都要拼 ?v=<buildId>',
  );

  // 产物级：build-web.bat 切到 --wasm 后，wasm 入口 / skwasm 渲染器必须齐全且被 stamp-web 预压缩过
  const wasmSize = fileSize('main.dart.wasm');
  check('main_dart_wasm', wasmSize > 100_000, `${wasmSize} bytes（先跑 build-web.bat：--wasm 构建 + stamp-web.js）`);
  const mjsSize = fileSize('main.dart.mjs');
  check('main_dart_mjs', mjsSize > 1_000, `${mjsSize} bytes`);
  const skwasmSize = Math.max(fileSize('canvaskit/skwasm.wasm'), fileSize('canvaskit/skwasm_heavy.wasm'));
  check('skwasm_wasm', skwasmSize > 100_000, `${skwasmSize} bytes`);
  const wasmBr = fileSize('main.dart.wasm.br');
  const skwasmBr = Math.max(
    fileSize('canvaskit/skwasm.wasm.br'),
    fileSize('canvaskit/skwasm_heavy.wasm.br'),
  );
  check(
    'wasm_precompressed',
    wasmBr > 0 && wasmBr < wasmSize && skwasmBr > 0,
    `main.dart.wasm.br=${wasmBr} skwasm*.br=${skwasmBr}（缺就先跑 build-web.bat，内部会跑 stamp-web.js）`,
  );
  check('stamp_wasm', !!stamp && stamp.wasm === true, stamp ? `stamp.wasm=${stamp.wasm}` : '缺 build-stamp.json');

  console.log(`[summary] ${passed}/${passed + failed} passed`);
  process.exit(failed === 0 ? 0 : 1);
}

main();
