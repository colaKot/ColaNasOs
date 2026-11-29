import fs from 'node:fs';
import path from 'node:path';
import { Type } from '@sinclair/typebox';
import type { FastifyInstance, FastifyRequest } from 'fastify';
import { secured } from '../../../../kernel/route';
import type { KernelApi } from '../../../../kernel/types';
import { TAG } from '../util';
import { actorKey } from '../jp-actor';
import { ensureActorAvatar, localAvatarPath } from '../actor-avatars';

const MIME: Record<string, string> = {
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.png': 'image/png',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.avif': 'image/avif',
};

/**
 * 演员头像的唯一出口。
 *
 * 存在的理由：头像源全是第三方站点（jdbstatic / javbus / TMDB），客户端
 * 直连就是「每次临时去公网取一张 64×64 的小图」，内网 NAS 上慢到看不见。
 * 这里改成读服务端本地缓存，首次缺图时同步抓一次（最多等 6s），之后都是
 * 磁盘命中。URL 里带 `key` 而不是路径，NFO 换了头像地址也不用清客户端缓存。
 */
export async function registerVideoActorAvatar(
  app: FastifyInstance,
  k: KernelApi,
  h: { ref: (id: string) => unknown },
): Promise<void> {
  app.get(
    '/api/v1/video/actor/avatar',
    secured('video:read', {
      schema: {
        operationId: 'videoActorAvatar',
        tags: TAG,
        summary: '演员头像（读本地缓存，缺图时即时抓一次并落盘）',
        querystring: Type.Object({
          key: Type.Optional(Type.String({ description: '演员 key（actorKey）' })),
          name: Type.Optional(Type.String({ description: '演员名，key 缺省时用它算' })),
        }),
      },
    }),
    async (req: FastifyRequest, reply) => {
      const q = (req.query || {}) as { key?: string; name?: string };
      const key = String(q.key || '').trim() || actorKey(String(q.name || ''));
      if (!key) return reply.code(400).send({ error: 'bad_request', message: 'key required' });

      const abs = await ensureActorAvatar(k, key, { timeoutMs: 6000 });
      if (!abs) {
        // 没有源地址 / 抓取失败：给一个短缓存 404，客户端画占位图标，
        // 后台任务补齐后下一次请求自然命中
        return reply
          .header('cache-control', 'private, max-age=300')
          .code(404)
          .send({ error: 'not_found', message: 'no avatar' });
      }

      const etag = (() => {
        try {
          const st = fs.statSync(abs);
          return `"${path.basename(abs)}-${st.size}-${Math.floor(st.mtimeMs)}"`;
        } catch {
          return null;
        }
      })();
      const inm = String(req.headers['if-none-match'] ?? '');
      if (etag && inm && inm === etag) return reply.code(304).send();

      const mime = MIME[path.extname(abs).toLowerCase()] || 'image/jpeg';
      reply.type(mime);
      reply.header('cache-control', 'private, max-age=604800, immutable');
      if (etag) reply.header('etag', etag);
      // 本地缓存命中：直接读流（头像只有几 KB，流式即可，不必读进内存）
      const stream = fs.createReadStream(abs);
      return reply.send(stream);
    },
  );
}

/** 给别处用的「本地是否已有」判断（详情页接口可据此决定是否触发预热） */
export function hasCachedAvatar(k: KernelApi, row: Parameters<typeof localAvatarPath>[1]): boolean {
  return localAvatarPath(k, row) !== null;
}
