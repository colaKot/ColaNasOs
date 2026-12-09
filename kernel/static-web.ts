import fs from 'node:fs';
import path from 'node:path';
import type { FastifyInstance, FastifyReply, FastifyRequest } from 'fastify';
import { Err } from './errors';

const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.map': 'application/json; charset=utf-8',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.webp': 'image/webp',
  '.svg': 'image/svg+xml',
  '.ico': 'image/x-icon',
  '.wasm': 'application/wasm',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.txt': 'text/plain; charset=utf-8',
};

/** 构建戳：由 `tool/stamp-web.js` 在每次 Web 构建后写入产物目录。 */
const STAMP_FILE = 'build-stamp.json';

/**
 * 值得压缩的静态类型。
 *
 * Web 产物两块大头 `main.dart.js`(6.1MB) 与 `canvaskit.wasm`(5.2MB) 都是文本类，
 * 实测 brotli 分别只剩 25% / 34% —— 一次冷启动从 11.3MB 降到 3.3MB。
 * 预压文件由 `tool/stamp-web.js` 在构建后生成（`<file>.br` / `<file>.gz`），
 * 请求时只做「查文件 + 选编码」，不在请求路径上压。
 */
const COMPRESSIBLE = new Set([
  '.js',
  '.mjs',
  '.css',
  '.json',
  '.map',
  '.svg',
  '.txt',
  '.wasm',
  '.ttf',
  '.otf',
  '.symbols',
]);

/** 内容寻址 URL 的缓存策略：URL 变了才换内容，浏览器可以一年不回来问。 */
const IMMUTABLE = 'public, max-age=31536000, immutable';
/** 非版本化 URL：允许存，但每次用之前必须回源确认（有 ETag，命中就是 304 空响应）。 */
const REVALIDATE = 'no-cache';

interface WebBuildStamp {
  buildId: string;
  canvaskit: string;
  builtAt?: string;
}

/**
 * 版本化前缀 → 真实文件路径。
 *
 * 两处来源（都由引导脚本生成，见 `apps/colanas_os/web/flutter_bootstrap.js`）：
 *   - `/v/<buildId>/assets/...`：入口脚本、资源按构建号版本化（预留给 base href / 直接引用）；
 *   - `/canvaskit/<wasm 哈希前 8 位>/canvaskit.js`：引擎按内容哈希寻址，Flutter 升级自动换 URL。
 *
 * 只有前缀里的 id 与当前构建戳一致时才给 `immutable`：旧标签页拿着旧 id 回来时，
 * 仍然能拿到文件（不白屏），但走 no-cache 回源，不会把新内容当旧版本长缓存起来。
 */
const VERSION_PREFIX: Array<{
  re: RegExp;
  kind: 'build' | 'canvaskit';
  rel: (rest: string) => string;
}> = [
  { re: /^\/v\/([0-9a-z]{6,32})\/(.+)$/, kind: 'build', rel: (rest) => rest },
  {
    re: /^\/canvaskit\/([0-9a-f]{8,16})\/(.+)$/,
    kind: 'canvaskit',
    rel: (rest) => `canvaskit/${rest}`,
  },
];

/**
 * 托管 Flutter Web 产物（`apps/colanas_os/build/web`）。
 *
 * 为什么用 `setNotFoundHandler` 而不是注册 `/*` 路由：
 *   - 通配路由会出现在 OpenAPI 里（污染契约），且可能与模块路由的优先级打架；
 *   - 404 处理器只在内核**没有任何路由匹配**时触发，天然只兜 UI 静态资源。
 *
 * 行为：
 *   - `/api/**` 未匹配 → 保持内核原来的 JSON 404（body 与 Fastify 默认一致，`onSend` 仍会补 code/traceId）；
 *   - 非 GET/HEAD → 404 JSON；
 *   - 命中文件 → 按扩展名给 content-type；版本化 URL 给 immutable 长缓存，其余 `no-cache`
 *     + `ETag` / `Last-Modified`（没校验器时 `no-cache` 等于每次重下，14MB 入口/引擎全量重来）；
 *   - 未命中 → 返回 `index.html`（SPA 客户端路由兜底，`no-store`）。
 *
 * 以前用「不注册 service worker」来防旧产物，代价是每次打开都得重新下载并重新编译
 * `main.dart.js`(≈6.4MB) 与 `canvaskit.wasm`(≈7.3MB)。现在改成
 * 「URL 带构建号/内容哈希 + 长缓存」：命中缓存是 0 请求，升级后 URL 变了自然读到新产物。
 */
export function registerWebUi(app: FastifyInstance, dir: string | null): boolean {
  const indexHtml = dir ? path.join(path.resolve(dir), 'index.html') : '';
  if (!dir || !fs.existsSync(indexHtml)) {
    app.log.info({ dir }, 'web ui not bundled: skip static hosting');
    return false;
  }
  const root = path.resolve(dir);
  const stampPath = path.join(root, STAMP_FILE);

  // 构建戳缓存：按 mtime 失效，重新构建后内核不必重启也能立刻按新构建号给缓存策略。
  const stampState: { mtimeMs: number; stamp: WebBuildStamp | null } = { mtimeMs: -1, stamp: null };
  const stamp = (): WebBuildStamp | null => {
    let stat: fs.Stats;
    try {
      stat = fs.statSync(stampPath);
    } catch {
      stampState.mtimeMs = -1;
      stampState.stamp = null;
      return null;
    }
    if (stat.mtimeMs !== stampState.mtimeMs) {
      stampState.mtimeMs = stat.mtimeMs;
      stampState.stamp = null;
      try {
        const raw = JSON.parse(fs.readFileSync(stampPath, 'utf-8')) as Partial<WebBuildStamp>;
        if (raw && typeof raw.buildId === 'string' && raw.buildId) {
          stampState.stamp = { buildId: raw.buildId, canvaskit: String(raw.canvaskit || '') };
        }
      } catch {
        // 构建戳坏了就当没有：资源照发，只是退回 no-cache
      }
    }
    return stampState.stamp;
  };

  app.setNotFoundHandler((req, reply) => {
    const urlPath = (req.url || '/').split('?')[0];

    if (urlPath.startsWith('/api/')) {
      // 与 Fastify 默认 404 保持同一形态，避免破坏既有冒烟断言
      return reply.code(404).send({
        message: `Route ${req.method}:${urlPath} not found`,
        error: 'Not Found',
        statusCode: 404,
      });
    }
    if (req.method !== 'GET' && req.method !== 'HEAD') {
      return reply.code(404).send({ error: Err.notFound, message: 'not found' });
    }

    let decoded: string;
    try {
      decoded = decodeURIComponent(urlPath);
    } catch {
      return reply.code(400).send({ error: Err.badRequest, message: 'bad path' });
    }

    let rel = decoded.replace(/^[/\\]+/, '');
    let immutable = false;
    const current = stamp();
    for (const rule of VERSION_PREFIX) {
      const m = decoded.match(rule.re);
      if (!m) continue;
      immutable =
        !!current &&
        (rule.kind === 'canvaskit' ? current.canvaskit === m[1] : current.buildId === m[1]);
      rel = rule.rel(m[2]);
      break;
    }

    // `?v=<buildId>`：入口脚本用这一招（main.dart.js?v=…），命中当前构建才长缓存。
    if (!immutable && current) {
      const v = (req.query as { v?: unknown } | undefined)?.v;
      if (typeof v === 'string' && v && v === current.buildId) immutable = true;
    }

    const file = path.join(root, rel);
    if (file !== root && !file.startsWith(root + path.sep)) {
      return reply.code(403).send({ error: Err.forbidden, message: 'path escapes web root' });
    }

    let stat: fs.Stats | null = null;
    try {
      const s = fs.statSync(file);
      if (s.isFile()) stat = s;
    } catch {
      stat = null;
    }
    if (stat) return sendFile(req, reply, file, stat, immutable);

    // SPA 兜底：`/files`、`/settings` 这类前端路由一律给 index.html。
    // 但**带扩展名的资源**（`.woff2`/`.js`/`.wasm`…）缺失时必须 404：
    // 否则浏览器会把 HTML 当字体/脚本解析，出现「Failed to parse font data」
    // 这类看着像损坏、其实是被兜底页顶替的怪问题。
    const ext = path.extname(rel).toLowerCase();
    if (ext && ext !== '.html') {
      reply.header('content-type', 'text/plain; charset=utf-8');
      return reply.code(404).send('not found');
    }
    reply.header('content-type', MIME['.html']);
    reply.header('cache-control', 'no-store');
    return reply.send(fs.createReadStream(indexHtml));
  });

  app.log.info({ dir: root }, 'web ui static hosting enabled');
  return true;
}

function weakEtag(size: number, mtimeMs: number, enc: 'br' | 'gzip' | 'identity'): string {
  const tag = enc === 'identity' ? '' : `-${enc}`;
  return `W/"${size.toString(16)}${tag}-${Math.floor(mtimeMs).toString(16)}"`;
}

/** 客户端能接哪个压缩编码（`q=0` 视为明确拒绝）。 */
function pickEncoding(
  header: string | string[] | undefined,
  ext: string,
): 'br' | 'gzip' | 'identity' {
  if (!COMPRESSIBLE.has(ext)) return 'identity';
  const ae = (Array.isArray(header) ? header.join(',') : String(header || '')).toLowerCase();
  if (!ae) return 'identity';
  const rejects = (name: string): boolean => new RegExp(`(^|[,;\\s])${name}\\s*;\\s*q=0`).test(ae);
  if (ae.includes('br') && !rejects('br')) return 'br';
  if (ae.includes('gzip') && !rejects('gzip')) return 'gzip';
  return 'identity';
}

/** `If-None-Match` 宽松匹配：允许列表、`*`、以及强弱标签混用（浏览器会原样回送我们给的 W/ 值）。 */
function etagMatches(header: string | undefined, etag: string): boolean {
  if (!header) return false;
  const bare = (t: string): string => t.trim().replace(/^W\//, '');
  const target = bare(etag);
  return header.split(',').some((t) => {
    const v = t.trim();
    return v === '*' || bare(v) === target;
  });
}

function sendFile(
  req: FastifyRequest,
  reply: FastifyReply,
  file: string,
  stat: fs.Stats,
  immutable: boolean,
): FastifyReply {
  const ext = path.extname(file).toLowerCase();
  let enc = pickEncoding(req.headers['accept-encoding'], ext);
  // 预压文件缺失就退回下一个可用的：老的构建产物里没有 .br，不该因此报错
  let body = file;
  let bodySize = stat.size;
  let bodyStat = stat;
  if (enc !== 'identity') {
    // 编码名与文件后缀不是一一对应：gzip 的预压件叫 `.gz`
    const candidate = `${file}${enc === 'br' ? '.br' : '.gz'}`;
    try {
      const s = fs.statSync(candidate);
      if (s.isFile() && s.size > 0) {
        body = candidate;
        bodyStat = s;
        bodySize = s.size;
      } else {
        enc = 'identity';
      }
    } catch {
      enc = 'identity';
    }
  }

  const etag = weakEtag(stat.size, stat.mtimeMs, enc);
  reply.header('content-type', MIME[ext] || 'application/octet-stream');
  reply.header('cache-control', immutable ? IMMUTABLE : REVALIDATE);
  reply.header('etag', etag);
  reply.header('last-modified', new Date(stat.mtimeMs).toUTCString());
  // 同一 URL 会因 Accept-Encoding 返回不同字节：不声明 Vary，中间缓存会把
  // 压缩体和原文串味，表现为「某些浏览器拿到乱码」。
  if (COMPRESSIBLE.has(ext)) reply.header('vary', 'accept-encoding');
  if (enc !== 'identity') reply.header('content-encoding', enc);

  const inm = req.headers['if-none-match'];
  const ims = req.headers['if-modified-since'];
  let fresh = etagMatches(typeof inm === 'string' ? inm : undefined, etag);
  if (!fresh && !inm && typeof ims === 'string') {
    const since = Date.parse(ims);
    // HTTP 时间只有秒精度，mtime 向下取整再比
    if (Number.isFinite(since) && Math.floor(bodyStat.mtimeMs / 1000) * 1000 <= since) fresh = true;
  }
  if (fresh) return reply.code(304).send();

  reply.header('content-length', String(bodySize));
  if (req.method === 'HEAD') return reply.code(200).send();
  return reply.send(fs.createReadStream(body));
}

/**
 * 解析 Web 产物目录：`COLANAS_WEB_DIR` 优先，否则用仓库内的 `apps/colanas_os/build/web`。
 * 内核编译后在 `dist/kernel/`，所以仓库根是 `__dirname/../..`。
 */
export function resolveWebDir(): string | null {
  if (process.env.COLANAS_WEB_DIR) return process.env.COLANAS_WEB_DIR;
  const root = path.resolve(__dirname, '..', '..');
  const dir = path.join(root, 'apps', 'colanas_os', 'build', 'web');
  return fs.existsSync(path.join(dir, 'index.html')) ? dir : null;
}

/**
 * 开发期 CORS：Flutter 的 `flutter run -d chrome --web-port 5173` 页面与内核不同源，
 * 浏览器会拦截；这里按请求的 origin 放行（**只在非 production 调用**）。
 */
export function registerDevCors(app: FastifyInstance): void {
  const allowHeaders =
    'authorization,content-type,range,if-none-match,x-requested-with,x-colanas-client';
  app.addHook('onRequest', async (req, reply) => {
    const origin = req.headers.origin;
    if (!origin) return;
    reply.header('access-control-allow-origin', origin);
    reply.header('vary', 'origin');
    reply.header('access-control-allow-headers', allowHeaders);
    reply.header('access-control-allow-methods', 'GET,POST,PUT,PATCH,DELETE,OPTIONS');
    reply.header(
      'access-control-expose-headers',
      'etag,content-range,accept-ranges,content-length',
    );
    reply.header('access-control-max-age', '600');
    if (req.method === 'OPTIONS') reply.code(204).send();
  });
}
