import type { FastifyInstance } from 'fastify';
import { secured } from '../../../../kernel/route';
import type { KernelApi } from '../../../../kernel/types';
import type { PhotoHelpers } from '../helpers';
import { TAG } from '../util';
import {
  clearThumbs,
  readThumbsSettings,
  thumbsStats,
  writeThumbsSettings,
  type ThumbsSettings,
} from '../../files/thumbs-cache';

/**
 * 缩略图缓存：位置 / 并发 / 配额 / 占用 / 清理。
 *
 * 放在相册这一侧而不是 `/system/**`：用户是在「相册来源 → 预览设置」里改它，
 * 语义上属于相册的显示链路；但真正落盘的是 files 模块的缩略图管道，
 * 所以读写与统计都复用 `files/thumbs-cache.ts`，不另存一份。
 */
function payload(k: KernelApi) {
  const s: ThumbsSettings = readThumbsSettings(k);
  const stats = thumbsStats(s.dir);
  return {
    dir: s.dir,
    customDir: s.customDir,
    defaultDir: s.defaultDir,
    concurrency: s.concurrency,
    maxBytes: s.maxBytes,
    files: stats.files,
    bytes: stats.bytes,
  };
}

export async function registerPhotoThumbsCache(
  app: FastifyInstance,
  k: KernelApi,
  h: PhotoHelpers,
): Promise<void> {
  app.get(
    '/api/v1/photo/thumbs/cache',
    secured('photo:read', {
      schema: {
        operationId: 'photoThumbsCache',
        tags: TAG,
        summary: '缩略图缓存设置与占用（目录 / 并发 / 配额 / 文件数 / 字节数）',
        response: { 200: h.ref('PhotoThumbsCache') },
      },
    }),
    async () => payload(k),
  );

  app.post(
    '/api/v1/photo/thumbs/cache',
    secured('photo:write', {
      schema: {
        operationId: 'photoThumbsCacheSet',
        tags: TAG,
        summary: '更新缩略图缓存设置（目录 / 并发 / 配额，立即生效）',
        body: h.ref('PhotoThumbsCacheUpdateBody'),
        response: { 200: h.ref('PhotoThumbsCache'), 400: h.ref('PhotoErrorResponse') },
      },
    }),
    async (req, reply) => {
      const body = (req.body || {}) as Record<string, unknown>;
      try {
        const next = writeThumbsSettings(k, body);
        app.log.info(
          { dir: next.dir, concurrency: next.concurrency, maxBytes: next.maxBytes },
          'photo thumbs cache settings saved',
        );
        return payload(k);
      } catch (err) {
        return reply.code(400).send({ message: String((err as Error)?.message || err) });
      }
    },
  );

  app.post(
    '/api/v1/photo/thumbs/cache/clear',
    secured('photo:write', {
      schema: {
        operationId: 'photoThumbsCacheClear',
        tags: TAG,
        summary: '清空缩略图缓存（只删缓存文件，不动照片与索引）',
        response: { 200: h.ref('PhotoThumbsCacheClearResult') },
      },
    }),
    async () => {
      const s = readThumbsSettings(k);
      const freed = clearThumbs(s.dir);
      // 命中计数一并清零，否则「缓存命中率」会显示成清空前的数字
      k.cache.reset();
      app.log.info({ dir: s.dir, ...freed }, 'photo thumbs cache cleared');
      return { ok: true, files: freed.files, freedBytes: freed.bytes };
    },
  );
}
