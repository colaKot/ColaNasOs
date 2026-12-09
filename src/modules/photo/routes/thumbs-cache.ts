import type { FastifyInstance } from 'fastify';
import { isFullAccess } from '../../../../kernel/access-policy';
import { Err } from '../../../../kernel/errors';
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
 *
 * **只有管理员能改**：目录 / 并发 / 配额 / 清理都是整台服务端共用的，
 * 子账号只负责用（缓存命中就行），看一眼占用即可 —— 目录本身也不外泄。
 * 读写权限沿用 `isFullAccess`（scopes 含 `*`，或令牌签发账号是管理员），
 * 与 `/auth/me` 返回的 `isAdmin` 同口径，避免「界面能点、接口 403」。
 */
const ADMIN_ONLY = '仅管理员可以修改缩略图缓存设置';

function payload(k: KernelApi, canManage: boolean) {
  const s: ThumbsSettings = readThumbsSettings(k);
  const stats = thumbsStats(s.dir);
  return {
    canManage,
    // 非管理员不下发目录：既堵住「改位置写到别人盘上」，也不暴露服务端路径
    dir: canManage ? s.dir : '',
    customDir: canManage ? s.customDir : '',
    defaultDir: canManage ? s.defaultDir : '',
    concurrency: s.concurrency,
    maxBytes: s.maxBytes,
    files: stats.files,
    bytes: stats.bytes,
  };
}

/** 只读视图（导出给单测）：非管理员拿不到任何目录信息 */
export { payload as thumbsCachePayload };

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
        summary: '缩略图缓存设置与占用（目录仅管理员可见；非管理员 canManage=false）',
        response: { 200: h.ref('PhotoThumbsCache') },
      },
    }),
    async (req) => payload(k, isFullAccess(req.user)),
  );

  app.post(
    '/api/v1/photo/thumbs/cache',
    secured('photo:write', {
      schema: {
        operationId: 'photoThumbsCacheSet',
        tags: TAG,
        summary: '更新缩略图缓存设置（目录 / 并发 / 配额，仅管理员，立即生效）',
        body: h.ref('PhotoThumbsCacheUpdateBody'),
        response: {
          200: h.ref('PhotoThumbsCache'),
          400: h.ref('PhotoErrorResponse'),
          403: h.ref('PhotoErrorResponse'),
        },
      },
    }),
    async (req, reply) => {
      if (!isFullAccess(req.user)) {
        return reply.code(403).send({ error: Err.forbidden, message: ADMIN_ONLY });
      }
      const body = (req.body || {}) as Record<string, unknown>;
      try {
        const next = writeThumbsSettings(k, body);
        app.log.info(
          { dir: next.dir, concurrency: next.concurrency, maxBytes: next.maxBytes },
          'photo thumbs cache settings saved',
        );
        return payload(k, true);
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
        summary: '清空缩略图缓存（只删缓存文件，不动照片与索引；仅管理员）',
        response: {
          200: h.ref('PhotoThumbsCacheClearResult'),
          403: h.ref('PhotoErrorResponse'),
        },
      },
    }),
    async (req, reply) => {
      if (!isFullAccess(req.user)) {
        return reply.code(403).send({ error: Err.forbidden, message: ADMIN_ONLY });
      }
      const s = readThumbsSettings(k);
      const freed = clearThumbs(s.dir);
      // 命中计数一并清零，否则「缓存命中率」会显示成清空前的数字
      k.cache.reset();
      app.log.info({ dir: s.dir, ...freed }, 'photo thumbs cache cleared');
      return { ok: true, files: freed.files, freedBytes: freed.bytes };
    },
  );
}
