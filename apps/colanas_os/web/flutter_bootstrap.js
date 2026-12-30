// 自定义 Flutter Web 引导脚本：Flutter 构建时会替换下面两个占位符。
//
// 为什么自定义（而不是用默认模板）：
//   1. 默认配置拿不到本地 engineRevision，会去 `www.gstatic.com/flutter-canvaskit`
//      下载 canvaskit；内网/无外网时取不到，页面就是一片空白。
//   2. 回退字体走本地镜像（`tool/fetch-fallback-fonts.js` 生成 `fonts_fallback/s/**`），
//      否则汉字会渲染成「方块里一个 X」。
//   3. 入口与引擎的 URL 带构建号 / 内容哈希，让内核能给它们 immutable 长缓存。
//
// 缓存策略（2026-12-09 起，替代以前「干脆不注册 service worker、全部 no-cache」）：
//   - 小文件（index.html、本脚本）不长缓存，每次回源、304 即可；
//   - 真正的大件 —— wasm 路径的 `main.dart.wasm`、`main.dart.mjs`、`canvaskit/<hash>/skwasm*.wasm`，
//     以及回退路径的 `main.dart.js`、`canvaskit/<hash>/…` —— URL 里带构建号或内容哈希，
//     内核回 `public, max-age=31536000, immutable`：再次打开是 0 请求，既省下载也省
//     WebAssembly / JS 的重新编译；重新构建后 URL 变了，不会读到旧产物 ——
//     旧缓存不需要 SW，也就不需要靠「禁用 SW」来防。
//   - 构建号由 `tool/stamp-web.js` 在 `flutter build web` 之后写回；没跑过时
//     占位符还在，这里自动退回不带版本的 URL（退化为 no-cache，页面照常能开）。
//
// wasm（2026-12-29 起）：`build-web.bat` 用 `flutter build web --release --wasm --no-wasm-dry-run`
// 产出 dart2wasm + skwasm 与 JS 回退双构建；Flutter 3.50 默认只让 Chromium 引擎走 wasm，
// 这里显式放行 Safari 26.2+ / Firefox 147+（不支持的浏览器仍自动回退到 JS 构建）。
{{flutter_js}}
{{flutter_build_config}}

(function () {
  var COLANAS_WEB_BUILD = '__COLNAS_WEB_BUILD__';
  var BUILD = /^[0-9a-f]{8,32}$/.test(COLANAS_WEB_BUILD) ? COLANAS_WEB_BUILD : '';

  var cfg = (window._flutter && _flutter.buildConfig) || {};
  var builds = cfg.builds || [];

  function withVersion(url) {
    if (!BUILD || !url || url.indexOf('v=') >= 0) return url;
    return url + (url.indexOf('?') >= 0 ? '&' : '?') + 'v=' + BUILD;
  }

  for (var i = 0; i < builds.length; i++) {
    var b = builds[i];
    b.mainJsPath = withVersion(b.mainJsPath || 'main.dart.js');
    if (b.mainWasmPath) b.mainWasmPath = withVersion(b.mainWasmPath);
    // wasm 的 JS 胶水（main.dart.mjs）：同样带版本号，升级后不命中旧缓存
    if (b.jsSupportRuntimePath) b.jsSupportRuntimePath = withVersion(b.jsSupportRuntimePath);
  }

  // CanvasKit 用 wasm 的内容哈希作目录（内核 7788 映射回扁平的 canvaskit/）：Flutter / 引擎
  // 升级时哈希自动变，不必依赖构建号，也不会把旧引擎当新引擎长缓存下来。
  //
  // 只在**已 stamp 的正式产物**里这么做：`flutter run`（5173）把同一份 web/ 交给 Flutter 的
  // dev server，它只提供扁平的 `canvaskit/`，不认哈希目录；而 debug 构建的 build config 里
  // 同样会带 wasmHashes —— 照搬就会 `canvaskit/<hash>/…` 404，整页白屏。
  // BUILD 为空正好是「没走 stamp-web.js」的情形（dev / 裸 flutter build），此时退回扁平路径。
  var kit = BUILD ? (cfg.wasmHashes && cfg.wasmHashes['canvaskit.wasm']) || '' : '';
  var canvasKitBaseUrl = /^[0-9a-f]{8,64}$/.test(kit)
    ? 'canvaskit/' + kit.slice(0, 8) + '/'
    : 'canvaskit/';

  _flutter.loader.load({
    config: {
      canvasKitBaseUrl: canvasKitBaseUrl,
      fontFallbackBaseUrl: 'fonts_fallback/s/',
      // Flutter 3.50 默认只有 blink（Chrome/Edge）走 wasm；显式放行 Safari 26.2+ / Firefox 147+。
      // 不满足 WasmGC/SIMD/js-string 等特性的浏览器仍由 loader 自动回退到 JS 构建。
      wasmAllowList: { blink: true, webkit: true, gecko: true },
      // 内核未下发 COOP/COEP（非跨源隔离），skwasm 以单线程运行；关掉控制台的多线程提示。
      suppressMultithreadingWarning: true,
    },
  });
})();
