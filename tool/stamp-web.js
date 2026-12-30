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
const zlib = require('node:zlib');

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
  'main.dart.mjs',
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

/**
 * 预压缩：给静态资源留一份 `.br` / `.gz`，内核按 `Accept-Encoding` 直接发。
 *
 * 内核完全不做运行期压缩 —— 打包时付一次 CPU，换每次冷启动 11.3MB → 3.3MB
 * （实测 main.dart.js 6.13MB→1.52MB、canvaskit.wasm 5.18MB→1.77MB）。
 * 小于 1KB 的不压：头开销比省下的多。
 */
const COMPRESSIBLE = new Set([
  '.js', '.mjs', '.css', '.json', '.map', '.svg', '.txt', '.wasm', '.ttf', '.otf', '.symbols',
]);

function walk(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const abs = path.join(dir, e.name);
    if (e.isDirectory()) walk(abs, out);
    else if (e.isFile()) out.push(abs);
  }
  return out;
}

function precompress() {
  const files = walk(web).filter((f) => {
    const ext = path.extname(f).toLowerCase();
    if (!COMPRESSIBLE.has(ext) || f.endsWith('.br') || f.endsWith('.gz')) return false;
    return fs.statSync(f).size >= 1024;
  });
  let saved = 0;
  let made = 0;
  for (const f of files) {
    const st = fs.statSync(f);
    for (const [suffix, encode] of [
      ['.br', (b) => zlib.brotliCompressSync(b, {
        params: {
          [zlib.constants.BROTLI_PARAM_QUALITY]: 9,
          [zlib.constants.BROTLI_PARAM_SIZE_HINT]: b.length,
        },
      })],
      ['.gz', (b) => zlib.gzipSync(b, { level: 9 })],
    ]) {
      const out = f + suffix;
      // 幂等：产物比源新就不重复压（一次全量压约 5s）
      try {
        if (fs.statSync(out).mtimeMs >= st.mtimeMs) continue;
      } catch {
        /* 没有就压 */
      }
      const raw = fs.readFileSync(f);
      const packed = encode(raw);
      if (packed.length >= raw.length) continue;
      fs.writeFileSync(out, packed);
      made += 1;
      if (suffix === '.br') saved += raw.length - packed.length;
    }
  }
  return { files: files.length, made, savedMB: +(saved / 1048576).toFixed(2) };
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
  const mainWasm = path.join(web, 'main.dart.wasm');
  const mainMjs = path.join(web, 'main.dart.mjs');
  const sizeOf = (p) => (fs.existsSync(p) ? fs.statSync(p).size : 0);
  const stamp = {
    buildId,
    canvaskit,
    wasm: fs.existsSync(mainWasm),
    mainJsBytes: sizeOf(mainJs),
    mainWasmBytes: sizeOf(mainWasm),
    mainMjsBytes: sizeOf(mainMjs),
    builtAt: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(web, STAMP), `${JSON.stringify(stamp, null, 2)}\n`, 'utf-8');

  // 构建号写进 bootstrap 之后再压：引导脚本本身也要跟着版本化 URL 一起走压缩
  const zip = precompress();

  console.log(
    `[ok] web build ${buildId}（canvaskit ${canvaskit || 'n/a'}，${inputs} 个输入，` +
      `main.dart.js ${(stamp.mainJsBytes / 1048576).toFixed(1)}MB` +
      (stamp.wasm ? `，main.dart.wasm ${(stamp.mainWasmBytes / 1048576).toFixed(1)}MB` : '，JS-only') +
      '）',
  );
  console.log(
    `[ok] 预压缩 ${zip.files} 个资源，新生成 ${zip.made} 份，brotli 省下 ${zip.savedMB}MB`,
  );
}

main();
