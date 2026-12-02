import fs from 'node:fs';
import path from 'node:path';
import { Type } from '@sinclair/typebox';
import { secured } from '../../../../kernel/route';
import { Err } from '../../../../kernel/errors';
import { TAG } from '../util';
import { trickplayConf } from './settings';
import { absoluteInput, httpError, isAbsoluteInput } from '../../files/fs-root';
import {
  TRICKPLAY_MIN_DURATION_MS,
  readTrickplayIndex,
  resolveTrickplayRelocateTarget,
  trickplayDir,
  trickplayKey,
} from '../trickplay';
import type { FastifyInstance } from 'fastify';
import type { KernelApi } from '../../../../kernel/types';
import type { VideoHelpers } from '../helpers';

/**
 * 进度条缩略图预览（Trickplay）的两条只读接口。
 *
 * 生成只由后台任务 `video.trickplay` 负责，这里**不会**触发生成：
 * 拖动进度条是高频行为，绝不能因为一句 HTTP 请求就去开 ffmpeg。
 *
 * - `index`：返回图集元数据；未生成 / 开关关闭 / 时长不足一律 `ready:false`，
 *   客户端据此降级为只显示时间（不用 404，避免拖动时刷一堆错误日志）。
 * - `sprite`：返回单张雪碧图（webp / jpg）。`<img>` 带不了 Authorization 头，
 *   所以这两条路径都进了 `kernel/index.ts` 的 QUERY_TOKEN_PATHS 白名单。
 */
export async function registerVideoTrickplay(
  app: FastifyInstance,
  k: KernelApi,
  h: VideoHelpers,
): Promise<void> {
  app.get(
    '/api/v1/video/trickplay/index',
    secured('video:read', {
      schema: {
        operationId: 'videoTrickplayIndex',
        tags: TAG,
        summary: '进度条缩略图图集索引（未生成时 ready=false）',
        querystring: h.ref('VideoTrickplayQuery'),
        response: { 200: h.ref('VideoTrickplayIndex') },
      },
    }),
    async (req, reply) => {
      reply.header('cache-control', 'no-store');
      const q = (req.query || {}) as { id?: string };
      const row = q.id ? await h.loadAnyItem(q.id) : null;
      if (!row) return { ready: false };
      if (!trickplayConf(k).enabled) return { ready: false };
      if (String(row.media_type || '') !== 'video') return { ready: false };
      if (Number(row.duration || 0) < TRICKPLAY_MIN_DURATION_MS) return { ready: false };
      const index = readTrickplayIndex(
        trickplayDir(k, row.library_id, trickplayKey(row)),
      );
      if (!index) return { ready: false };
      return {
        ready: true,
        intervalMs: index.intervalMs,
        cellW: index.cellW,
        cellH: index.cellH,
        cols: index.cols,
        rows: index.rows,
        count: index.count,
        sprites: index.sprites,
        ext: index.ext,
        durationMs: index.durationMs,
      };
    },
  );

  app.get(
    '/api/v1/video/trickplay/sprite',
    secured('video:read', {
      schema: {
        operationId: 'videoTrickplaySprite',
        tags: TAG,
        summary: '进度条缩略图雪碧图（按索引切格显示）',
        querystring: h.ref('VideoTrickplaySpriteQuery'),
      },
    }),
    async (req, reply) => {
      const q = (req.query || {}) as { id?: string; n?: number | string };
      const n = Math.floor(Number(q.n));
      if (!q.id || !Number.isFinite(n) || n < 0) {
        return reply.code(400).send({ error: Err.badRequest, message: 'id/n required' });
      }
      const row = q.id ? await h.loadAnyItem(q.id) : null;
      if (!row || String(row.media_type || '') !== 'video') {
        return reply.code(404).send({ error: Err.notFound, message: 'item not found' });
      }
      if (!trickplayConf(k).enabled) {
        return reply.code(404).send({ error: Err.notFound, message: 'trickplay disabled' });
      }
      const key = trickplayKey(row);
      const dir = trickplayDir(k, row.library_id, key);
      const index = readTrickplayIndex(dir);
      if (!index || n >= index.sprites) {
        return reply.code(404).send({ error: Err.notFound, message: 'sprite not found' });
      }
      const file = path.join(dir, `s${String(n).padStart(3, '0')}.${index.ext}`);
      let size: number;
      try {
        size = fs.statSync(file).size;
      } catch {
        return reply.code(404).send({ error: Err.notFound, message: 'sprite not found' });
      }
      reply
        .code(200)
        .header('content-type', index.ext === 'jpg' ? 'image/jpeg' : 'image/webp')
        .header('content-length', String(size))
        .header('etag', `"${key}-${n}"`)
        .header('cache-control', 'public, max-age=604800, immutable');
      return reply.send(fs.createReadStream(file));
    },
  );

  // 缓存目录迁移：入队后台任务并把 taskId 交回客户端轮询进度。
  // 目录配置只在迁移成功后写回（见 `relocateTrickplayCache`），避免半途失败
  // 出现「配置指向新目录、旧缓存成孤儿」。
  app.post(
    '/api/v1/video/trickplay/relocate',
    secured('video:write', {
      schema: {
        operationId: 'videoTrickplayRelocate',
        tags: TAG,
        summary: '迁移进度条缩略图缓存目录（后台任务，返回 taskId）',
        body: Type.Object({
          to: Type.String({
            minLength: 1,
            maxLength: 400,
            description: '缓存父目录（绝对路径）；实际缓存根为 <to>/trickplay',
          }),
        }),
        response: {
          200: Type.Object({
            taskId: Type.String(),
            from: Type.String({ description: '当前缓存根' }),
            to: Type.String({ description: '迁移后的缓存根（<to>/trickplay）' }),
          }),
        },
      },
    }),
    async (req) => {
      const body = (req.body || {}) as { to?: string };
      const raw = String(body.to || '').trim();
      if (!raw) throw httpError(400, 'to required');
      if (!isAbsoluteInput(raw)) throw httpError(400, 'to must be an absolute path');
      let resolved: { from: string; target: string };
      try {
        resolved = resolveTrickplayRelocateTarget(k, absoluteInput(raw));
      } catch (err) {
        throw httpError(400, String((err as Error)?.message || err));
      }
      const taskId = await k.tasks.enqueue(
        'video.trickplay.relocate',
        { to: path.resolve(absoluteInput(raw)) },
        { maxAttempts: 1 },
      );
      return { taskId, from: resolved.from, to: resolved.target };
    },
  );
}
