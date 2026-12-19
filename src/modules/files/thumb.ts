import crypto from 'node:crypto';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import type { FastifyReply, FastifyRequest } from 'fastify';
import type { KernelApi } from '../../../kernel/types';
import { createLimiter } from '../media/ffmpeg-run';
import {
  absoluteInput,
  filesRoot,
  httpError,
  isAbsoluteInput,
  relativeInRoot,
  resolveAnyPath,
} from './fs-root';
import { matchesEtag } from './download';
import { readThumbsSettings, scheduleEvict } from './thumbs-cache';
import { Err } from '../../../kernel/errors';

/**
 * GET /api/v1/files/thumb：图片缩略图（JPEG）。
 *
 * - 走 media sidecar（ffmpeg `scale=size:-2:lanczos`，一次只出首帧）
 * - 文件缓存：`<缩略图目录>/<sha1(rel|size|fileSize|mtimeMs)>.jpg`，源文件一变 key 就变
 * - 缓存目录 / 并发 / 配额都可在「相册来源 → 预览设置」里改（见 thumbs-cache.ts）
 * - 生成失败负缓存 5 分钟：坏图不该让网格每次滚动都重新起 ffmpeg
 * - 未就绪（缺 ffmpeg / sidecar）返回 503，客户端按占位图处理
 */

/**
 * 缩略图源：图片 + 视频。
 * 视频走 ffmpeg 抽帧（`at` 指定位置），相册网格的视频封面也走这里，
 * 不再需要单独一套 poster 管道。
 */
const IMAGE_EXT = new Set([
  'jpg',
  'jpeg',
  'png',
  'webp',
  'gif',
  'bmp',
  'tif',
  'tiff',
  'avif',
  'heic',
  'heif',
  // 刮削图缓存（`<hash>.img`，内容其实是 JPEG）与早期复制到片源目录的
  // `<同名>-poster.img`：不认它，列表带 `?size=` 时直接 400，
  // 表现就是「明明有海报却没有封面」。
  'img',
]);

const VIDEO_EXT = new Set([
  'mp4',
  'm4v',
  'mov',
  'mkv',
  'webm',
  'avi',
  'wmv',
  'flv',
  '3gp',
  'mpg',
  'mpeg',
  'mts',
  'm2ts',
  'ogv',
]);

/** 视频默认抽帧位置（秒）：首帧常是黑场/过渡，往后一点更像个封面 */
const DEFAULT_VIDEO_AT = 0.5;

const DEFAULT_SIZE = 256;
const MIN_SIZE = 32;
const MAX_SIZE = 2048;

/** 生成失败负缓存：坏文件不该让网格每次滚动都重新起一次 ffmpeg（默认 5 分钟）。 */
const FAIL_TTL_MS = 5 * 60_000;
/** 兜底占位图的负缓存：坏文件一天内不再重试（用户再进页面也不会重复打 ffmpeg） */
const PLACEHOLDER_TTL_MS = 24 * 3600_000;
const failed = new Map<string, number>();

/** 64x64 浅灰 JPEG（#E9EDF2）：缩略图生成失败时返回 200 + 占位图，而不是 503 破图 */
const PLACEHOLDER_JPEG = Buffer.from(
  '/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYyLjI4LjEwMwD/2wBDAAgMDA4MDhAQEBAQEBMSExQUFBMTExMUFBQVFRUZGRkVFRUUFBUVGBgZGRscGxoaGRocHB4eHiQkIiIqKiszMz7/xABMAAEBAAAAAAAAAAAAAAAAAAAABwEBAQAAAAAAAAAAAAAAAAAAAAIQAQAAAAAAAAAAAAAAAAAAAAARAQAAAAAAAAAAAAAAAAAAAAD/wAARCABAAEADASIAAhEAAxEA/9oADAMBAAIRAxEAPwC2ALQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA//Z',
  'base64',
);

function sendPlaceholder(reply: FastifyReply, state: 'placeholder' | 'placeholder-cached'): FastifyReply {
  return reply
    .code(200)
    .header('Content-Type', 'image/jpeg')
    .header('Content-Length', String(PLACEHOLDER_JPEG.length))
    .header('x-colanas-thumb', state)
    .send(PLACEHOLDER_JPEG);
}

/** 并发闸门：条数可配（预览设置里改），改了立刻重建 limiter。 */
let limiter = createLimiter(8);
let limiterLimit = 8;

/** 最近一次前台缩略图请求时间：后台预热据此判断用户是否空闲 */
let lastThumbRequestAt = 0;
export function thumbLastRequestAt(): number {
  return lastThumbRequestAt;
}

/** 后台预热专用限速：一次只跑 1 个 ffmpeg，不和前台请求抢并发/CPU */
const bgLimiter = createLimiter(1);

function throttle<T>(fn: () => Promise<T>, want: number): Promise<T> {
  if (want !== limiterLimit) {
    limiter = createLimiter(want);
    limiterLimit = want;
  }
  return limiter(fn);
}

export interface ThumbQuery {
  path?: string;
  size?: number;
  /** 视频抽帧位置（秒）；缺省 0.5 */
  at?: number;
  /** 业务分类：photo=相册（默认），video=影视 */
  scope?: string;
}

export type ThumbScope = 'photo' | 'video';

/** 新缓存层级：<scope>/<size>px/<key 前两位>/<key>.jpg */
export function thumbCacheRelPath(scope: ThumbScope, size: number, key: string): string {
  return path.join(scope, `${size}px`, key.slice(0, 2), `${key}.jpg`);
}

/** target 是否在 base 目录内（含 base 本身） */
function isInsideDir(base: string, target: string): boolean {
  const rel = path.relative(path.resolve(base), path.resolve(target));
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/** 同一张图的并发请求共享一次 ffmpeg（避免滚动时重复转码） */
const inflight = new Map<string, Promise<void>>();

export function clampThumbSize(input: unknown): number {
  const n = Math.round(Number(input));
  if (!Number.isFinite(n) || n <= 0) return DEFAULT_SIZE;
  return Math.min(Math.max(n, MIN_SIZE), MAX_SIZE);
}

async function generate(
  k: KernelApi,
  src: string,
  out: string,
  size: number,
  atSec: number,
  concurrency: number,
  background = false,
): Promise<void> {
  const existing = inflight.get(out);
  if (existing) return existing;

  const job = (async () => {
    const tmp = `${out}.${process.pid}-${Date.now()}.tmp.jpg`;
    k.watchdog?.enterBusy('thumb');
    try {
      if (background) {
        await bgLimiter(() => k.media.thumb(src, tmp, size, atSec));
      } else {
        await throttle(() => k.media.thumb(src, tmp, size, atSec), concurrency);
      }
      await fsp.rename(tmp, out);
    } catch (err) {
      await fsp.rm(tmp, { force: true }).catch(() => undefined);
      throw err;
    } finally {
      k.watchdog?.leaveBusy('thumb');
    }
  })();

  inflight.set(out, job);
  try {
    await job;
  } finally {
    inflight.delete(out);
  }
}

export interface ThumbTarget {
  abs: string;
  rel: string;
  key: string;
  out: string;
  /** 旧平铺缓存路径 <dir>/<key>.jpg（兼容读取） */
  legacyFlat: string;
  /** 已迁移旧缓存路径 <dir>/legacy/<key 前两位>/<key>.jpg */
  legacySharded: string;
  dir: string;
  scope: ThumbScope;
  size: number;
  atSec: number;
  settings: ReturnType<typeof readThumbsSettings>;
}

export function existingThumbPath(target: Pick<ThumbTarget, 'out' | 'legacyFlat' | 'legacySharded'>): string | null {
  if (fs.existsSync(target.out)) return target.out;
  if (fs.existsSync(target.legacyFlat)) return target.legacyFlat;
  if (fs.existsSync(target.legacySharded)) return target.legacySharded;
  return null;
}

/**
 * 解析缩略图请求的源文件与缓存路径（前台 handler 与后台预热共用）。
 * 路径越界 / 不支持的扩展名 / 文件不存在时抛出与原来一致的 HttpError。
 */
export async function thumbTarget(
  k: KernelApi,
  inputPath: string | undefined,
  rawSize: unknown,
  rawAt: unknown,
  rawScope?: unknown,
): Promise<ThumbTarget> {
  if (!inputPath) throw httpError(400, 'path required');

  const scope: ThumbScope = rawScope === 'video' ? 'video' : 'photo';
  const size = clampThumbSize(rawSize);
  const root = filesRoot();
  let abs: string;
  let rel: string;
  let ownCache = false;
  try {
    ({ abs, rel } = relativeInRoot(root, inputPath));
  } catch (err) {
    if (!isAbsoluteInput(inputPath)) throw err;
    const direct = path.resolve(absoluteInput(inputPath));
    ownCache = isInsideDir(k.paths.dataDir, direct);
    if (!ownCache) {
      resolveAnyPath(root, inputPath);
    }
    abs = direct;
    rel = path.relative(root, abs).split(path.sep).join('/');
  }

  const ext = path.extname(abs).slice(1).toLowerCase();
  if (!ownCache && !IMAGE_EXT.has(ext) && !VIDEO_EXT.has(ext)) {
    throw httpError(400, `unsupported thumbnail source: .${ext || 'unknown'}`);
  }
  const isVideo = VIDEO_EXT.has(ext);
  const rawAtNum = Number(rawAt);
  const atSec = isVideo
    ? Number.isFinite(rawAtNum) && rawAtNum > 0
      ? Math.min(rawAtNum, 10800)
      : DEFAULT_VIDEO_AT
    : 0;

  let st;
  try {
    st = await fsp.stat(abs);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code === 'ENOENT') throw httpError(404, 'path not found');
    if (code === 'EACCES') throw httpError(403, 'permission denied');
    throw err;
  }
  if (st.isDirectory()) throw httpError(400, 'path is a directory');

  const key = crypto
    .createHash('sha1')
    .update(`${rel}|${size}|${st.size}|${Math.floor(st.mtimeMs)}|${atSec}`)
    .digest('hex');
  const settings = readThumbsSettings(k);
  const dir = settings.dir;
  return {
    abs,
    rel,
    key,
    out: path.join(dir, thumbCacheRelPath(scope, size, key)),
    legacyFlat: path.join(dir, `${key}.jpg`),
    legacySharded: path.join(dir, 'legacy', key.slice(0, 2), `${key}.jpg`),
    dir,
    scope,
    size,
    atSec,
    settings,
  };
}

/** 后台预热：只负责把某个源文件指定尺寸的缩略图生成到磁盘缓存 */
export async function warmThumbCache(
  k: KernelApi,
  inputPath: string,
  size: number,
): Promise<'cached' | 'generated' | 'skipped'> {
  let target: ThumbTarget;
  try {
    target = await thumbTarget(k, inputPath, size, 0, 'photo');
  } catch {
    return 'skipped';
  }
  if (existingThumbPath(target)) return 'cached';
  if (!k.media.available()) return 'skipped';
  const failUntil = failed.get(target.key);
  if (failUntil && failUntil > Date.now()) return 'skipped';
  try {
    await fsp.mkdir(path.dirname(target.out), { recursive: true });
    await generate(
      k,
      target.abs,
      target.out,
      target.size,
      target.atSec,
      target.settings.concurrency,
      true,
    );
    failed.delete(target.key);
    scheduleEvict(k, target.settings);
    return 'generated';
  } catch {
    if (failed.size > 5000) failed.clear();
    failed.set(target.key, Date.now() + PLACEHOLDER_TTL_MS);
    return 'skipped';
  }
}

/**
 * 把缓存根目录里的旧平铺 `<32位hex>.jpg` 移到 legacy/<前两位>/ 下。
 * 只移动不删除、失败跳过；可在后台反复调用。
 */
export async function migrateLegacyFlatThumbs(k: KernelApi): Promise<number> {
  const { dir } = readThumbsSettings(k);
  let entries: fs.Dirent[];
  try {
    entries = await fsp.readdir(dir, { withFileTypes: true });
  } catch {
    return 0;
  }
  let moved = 0;
  for (const e of entries) {
    if (!e.isFile() || !/^[0-9a-f]{32}\.jpg$/i.test(e.name)) continue;
    const sub = e.name.slice(0, 2);
    const destDir = path.join(dir, 'legacy', sub);
    const dest = path.join(destDir, e.name);
    try {
      if (fs.existsSync(dest)) continue;
      await fsp.mkdir(destDir, { recursive: true });
      await fsp.rename(path.join(dir, e.name), dest);
      moved += 1;
    } catch {
      /* 并发请求或权限问题：保持原处，兼容读取仍能命中 */
    }
  }
  return moved;
}

export async function thumbHandler(
  req: FastifyRequest,
  reply: FastifyReply,
  q: ThumbQuery,
  k: KernelApi,
): Promise<unknown> {
  if (!q.path) throw httpError(400, 'path required');
  lastThumbRequestAt = Date.now();

  const target = await thumbTarget(k, q.path, q.size, q.at, q.scope);
  const { abs, rel, key, out, dir, size, atSec, settings } = target;
  const etag = `"${key}"`;

  reply.header('ETag', etag).header('Cache-Control', 'private, max-age=86400');

  let cachedPath = existingThumbPath(target);
  const cached = cachedPath !== null;
  k.cache.record('files.thumb', cached);

  const ifNoneMatch = req.headers['if-none-match'];
  if (cached && typeof ifNoneMatch === 'string' && matchesEtag(ifNoneMatch, etag)) {
    return reply.code(304).send();
  }

  if (cached && cachedPath) {
    // 命中就当「最近用过」：配额淘汰按 mtime 挑最旧的删，不刷新会把常看的那批删掉
    const now = new Date();
    void fsp.utimes(cachedPath, now, now).catch(() => undefined);
  }

  if (!cached) {
    if (!k.media.available()) {
      return reply.code(503).send({
        error: Err.unavailable,
        message: '缩略图不可用：未找到 ffmpeg 或 media sidecar（npm run ffmpeg:fetch）',
      });
    }
    const failUntil = failed.get(key);
    if (failUntil && failUntil > Date.now()) {
      return sendPlaceholder(reply, 'placeholder-cached');
    }
    try {
      await fsp.mkdir(path.dirname(out), { recursive: true });
      await generate(k, abs, out, size, atSec, settings.concurrency);
      failed.delete(key);
      cachedPath = out;
      scheduleEvict(k, settings);
    } catch (err) {
      const message = String((err as Error).message || err);
      // 负缓存：刷新一次就是几十个同样的坏文件，不拦就会一直重起 ffmpeg
      if (failed.size > 5000) failed.clear();
      failed.set(key, Date.now() + PLACEHOLDER_TTL_MS);
      k.log.warn({ err: message, path: rel, size }, 'thumbnail generation failed');
      // 坏文件也返回 200 + 占位图：UI 不再破图，且 24h 内不再重试 ffmpeg
      return sendPlaceholder(reply, 'placeholder');
    }
  }

  const finalPath = cachedPath ?? out;
  let outStat;
  try {
    outStat = await fsp.stat(finalPath);
  } catch {
    return sendPlaceholder(reply, 'placeholder');
  }

  reply
    .code(200)
    .header('Content-Type', 'image/jpeg')
    .header('Content-Length', String(outStat.size));
  return reply.send(fs.createReadStream(finalPath));
}
