import { Type } from '@sinclair/typebox';
import { secured } from '../../../../kernel/route';
import {
  checkPathAccess,
  effectivePathRules,
  isFullAccess,
  readPolicy,
} from '../../../../kernel/access-policy';
import { filesRoot } from '../../files/fs-root';
import { Err } from '../../../../kernel/errors';
import type { FastifyInstance, FastifyRequest } from 'fastify';
import type { KernelApi } from '../../../../kernel/types';
import type { SyncHelpers } from '../helpers';
import { ErrorResponse, TAG } from '../util';
import {
  clearVersions,
  deleteVersions,
  listVersions,
  pruneVersions,
  restoreVersion,
} from '../versions';

const VersionItem = Type.Object({
  id: Type.String(),
  path: Type.String(),
  /** overwrite = 覆盖前留底，delete = 删除前留底 */
  reason: Type.String(),
  size: Type.Integer(),
  mtimeMs: Type.Integer(),
  createdAt: Type.Integer({ description: '留底时间（毫秒时间戳）' }),
});
const VersionListResponse = Type.Object(
  {
    items: Type.Array(VersionItem),
    usage: Type.Object({ count: Type.Integer(), bytes: Type.Integer() }),
    next: Type.Union([Type.String(), Type.Null()]),
  },
  { additionalProperties: true },
);

/** 恢复 / 删除 / 清空 / 清理共用：`ok` + 若干可选回执字段 */
const VersionOpResponse = Type.Object(
  {
    ok: Type.Boolean(),
    removed: Type.Optional(Type.Integer()),
    path: Type.Optional(Type.String()),
    snapshotId: Type.Optional(Type.Union([Type.String(), Type.Null()])),
  },
  { additionalProperties: true },
);

/**
 * NAS 端历史版本（任务维度）。
 *
 * 版本库只服务「覆盖 / 删除 NAS 文件」这两个场景，所以 4 个接口都挂在任务下：
 * 恢复要知道往哪个远端根写，清理要知道清哪个任务。路径 ACL 与
 * `syncDeleteRemote` 同口径（任务远端目录需要 write 权限）。
 */
export async function registerSyncVersions(
  app: FastifyInstance,
  k: KernelApi,
  h: SyncHelpers,
): Promise<void> {
  const needOfMode = (mode: string): 'read' | 'write' =>
    mode === 'download_only' ? 'read' : 'write';
  const pathAllowed = (req: FastifyRequest, relPath: string, need: 'read' | 'write'): boolean => {
    const policy = readPolicy(k.config, h.uidOf(req));
    const rules = effectivePathRules(policy, isFullAccess(req.user));
    return checkPathAccess(rules, need, relPath).ok;
  };

  const loadTaskOf = async (req: FastifyRequest, reply: any) => {
    const taskId = String((req.params as { taskId?: string })?.taskId ?? '');
    const task = taskId ? await h.loadTask(req, taskId) : null;
    if (!task) {
      reply.code(404).send({ error: Err.notFound, message: 'task not found' });
      return null;
    }
    if (!pathAllowed(req, task.remote_dir, needOfMode(task.mode))) {
      reply.code(403).send({ error: Err.forbidden, message: 'remoteDir requires write permission' });
      return null;
    }
    return task;
  };

  app.get(
    '/api/v1/sync/tasks/:taskId/versions',
    secured('sync:read', {
      schema: {
        operationId: 'syncVersionList',
        tags: TAG,
        summary: '历史版本列表（按路径过滤 / 搜索 / 分页）',
        querystring: Type.Object({
          path: Type.Optional(Type.String()),
          q: Type.Optional(Type.String()),
          limit: Type.Optional(Type.String()),
          cursor: Type.Optional(Type.String()),
        }),
        response: { 200: VersionListResponse, 403: ErrorResponse, 404: ErrorResponse },
      },
    }),
    async (req, reply) => {
      const task = await loadTaskOf(req, reply);
      if (!task) return reply;
      const q = (req.query || {}) as {
        path?: string;
        q?: string;
        limit?: string;
        cursor?: string;
      };
      const res = await listVersions(k.db, task.id, {
        path: q.path,
        q: q.q,
        limit: Number(q.limit) || 50,
        cursor: q.cursor,
      });
      return { ...res, remoteDir: task.remote_dir, filesRoot: filesRoot() };
    },
  );

  app.post(
    '/api/v1/sync/tasks/:taskId/versions/restore',
    secured('sync:write', {
      schema: {
        operationId: 'syncVersionRestore',
        tags: TAG,
        summary: '恢复一条历史版本（当前内容会先存成新版本）',
        body: Type.Object({
          id: Type.String({ minLength: 1 }),
          toPath: Type.Optional(Type.String({ maxLength: 1024 })),
        }),
        response: { 200: VersionOpResponse, 403: ErrorResponse, 404: ErrorResponse },
      },
    }),
    async (req, reply) => {
      const task = await loadTaskOf(req, reply);
      if (!task) return reply;
      const body = (req.body || {}) as { id?: string; toPath?: string };
      const res = await restoreVersion(
        k.db,
        k.paths.dataDir,
        task,
        String(body.id ?? ''),
        body.toPath,
      );
      if (!res) {
        return reply.code(404).send({ error: Err.notFound, message: 'version or target not found' });
      }
      return { ok: true, path: res.path, snapshotId: res.snapshotId };
    },
  );

  app.post(
    '/api/v1/sync/tasks/:taskId/versions/delete',
    secured('sync:write', {
      schema: {
        operationId: 'syncVersionDelete',
        tags: TAG,
        summary: '删除若干历史版本',
        body: Type.Object({
          ids: Type.Array(Type.String({ minLength: 1 }), { maxItems: 500 }),
        }),
        response: { 200: VersionOpResponse, 403: ErrorResponse, 404: ErrorResponse },
      },
    }),
    async (req, reply) => {
      const task = await loadTaskOf(req, reply);
      if (!task) return reply;
      const body = (req.body || {}) as { ids?: string[] };
      const removed = await deleteVersions(k.db, k.paths.dataDir, task.id, body.ids ?? []);
      return { ok: true, removed };
    },
  );

  app.post(
    '/api/v1/sync/tasks/:taskId/versions/clear',
    secured('sync:write', {
      schema: {
        operationId: 'syncVersionClear',
        tags: TAG,
        summary: '清空该任务的历史版本',
        response: { 200: VersionOpResponse, 403: ErrorResponse, 404: ErrorResponse },
      },
    }),
    async (req, reply) => {
      const task = await loadTaskOf(req, reply);
      if (!task) return reply;
      const removed = await clearVersions(k.db, k.paths.dataDir, task.id);
      return { ok: true, removed };
    },
  );

  app.post(
    '/api/v1/sync/tasks/:taskId/versions/prune',
    secured('sync:write', {
      schema: {
        operationId: 'syncVersionPrune',
        tags: TAG,
        summary: '按当前上限立即清理一次（改小配置后手动收口）',
        response: { 200: VersionOpResponse, 403: ErrorResponse, 404: ErrorResponse },
      },
    }),
    async (req, reply) => {
      const task = await loadTaskOf(req, reply);
      if (!task) return reply;
      const removed = await pruneVersions(k.db, k.paths.dataDir, task);
      return { ok: true, removed };
    },
  );
}
