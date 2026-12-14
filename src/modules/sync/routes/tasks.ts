import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Type } from '@sinclair/typebox';
import { sql } from 'kysely';
import { secured } from '../../../../kernel/route';
import {
  checkPathAccess,
  effectivePathRules,
  isFullAccess,
  readPolicy,
} from '../../../../kernel/access-policy';
import { filesRoot, resolveInRoot, resolveRemoteDir } from '../../files/fs-root';
import { buildPlan, inScope, type SyncEntry, type SyncMode } from '../plan';
import { Err } from '../../../../kernel/errors';
import type { FastifyRequest } from 'fastify';
import { TAG, ErrorResponse, OkResponse, TaskUpsertBody, TaskItem, TaskListResponse, TaskIdBody, PlanBody, PlanResponse, ReportBody, ReportResponse, DeleteRemoteBody, MkdirBody, ProbeBody, ProbeResponse, StatusBody, ClaimLegacyBody, ClaimLegacyResponse, SummaryResponse, PreviewBody, PreviewResponse, scanRemote, scanRemotePreview, toTask, parseFilter, parseTaskConfig, remoteRules, DEFAULT_FILTER, SyncTaskRow } from '../util';
import type { FastifyInstance } from 'fastify';
import type { KernelApi } from '../../../../kernel/types';
import type { SyncHelpers } from '../helpers';
import { clearVersions, snapshot } from '../versions';

/** 多端同步（三向比对） */
export async function registerSyncTasks(app: FastifyInstance, k: KernelApi, h: SyncHelpers): Promise<void> {
    /**
     * 同步的 `plan` / `report` 请求体里是**整个目录的文件清单**（path / size / mtime），
     * 几千个文件就上 MB 级 —— Fastify 全局默认 1 MiB，超了直接 413 并断开连接，
     * 客户端只能看到 `SocketException ... errno = 10053`（2026-11-23 用户反馈
     * 「同步报错」的真因）。这两个路由单独放到 64 MiB，与 PT Web UI 上传同一口径。
     */
    const SYNC_BODY_LIMIT = 64 * 1024 * 1024;

    // 按同步模式推导路径 ACL 动作：只读模式只需 read，其余需要 write
    const needOfMode = (mode: string): 'read' | 'write' =>
      mode === 'download_only' ? 'read' : 'write';
    const pathAllowed = (
      req: FastifyRequest,
      relPath: string,
      need: 'read' | 'write',
    ): boolean => {
      const policy = readPolicy(k.config, h.uidOf(req));
      // 没配目录 = 一个目录都不给（全权账号且从未配置过才放行），口径与内核中间件一致
      const rules = effectivePathRules(policy, isFullAccess(req.user));
      return checkPathAccess(rules, need, relPath).ok;
    };
    // ------------------------------------------------ 多端同步（三向比对）



    app.post(
      '/api/v1/sync/tasks/upsert',
      secured('sync:write', {
        schema: {
          operationId: 'syncTaskUpsert',
          tags: TAG,
          summary: '创建 / 更新同步任务（目录都在 files 根内）',
          body: TaskUpsertBody,
          response: { 200: TaskItem, 400: ErrorResponse, 404: ErrorResponse },
        },
      }),
      async (req, reply) => {
        const body = (req.body || {}) as {
          id?: string;
          name?: string;
          deviceId?: string;
          deviceName?: string;
          mode?: SyncMode;
          localDir?: string;
          remoteDir?: string;
          include?: string[];
          exclude?: string[];
          includeRemote?: string[];
          excludeRemote?: string[];
          filterConfig?: Record<string, unknown>;
          syncConfig?: Record<string, unknown>;
        };
        if (!body.deviceId || !body.localDir || !body.remoteDir) {
          return reply
            .code(400)
            .send({ error: Err.badRequest, message: 'deviceId/localDir/remoteDir required' });
        }
        const taskName = (body.name ?? '').trim().slice(0, 32);

        let remoteAbs: string;
        try {
          remoteAbs = resolveRemoteDir(body.remoteDir);
        } catch {
          return reply.code(400).send({ error: Err.badRequest, message: 'remoteDir escapes root' });
        }

        const mode: SyncMode =
          body.mode === 'download_only' || body.mode === 'upload_only'
            ? body.mode
            : 'bidirectional';
        const include = JSON.stringify(body.include ?? []);
        const exclude = JSON.stringify(body.exclude ?? []);
        const includeRemote = JSON.stringify(body.includeRemote ?? []);
        const excludeRemote = JSON.stringify(body.excludeRemote ?? []);
        const ts = h.now();
        // 路径级 ACL：只读账号不能对受限目录建上传任务
        if (!pathAllowed(req, body.remoteDir, needOfMode(mode))) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires write/read permission' });
        }

        if (body.id) {
          const existing = await h.loadTask(req, body.id);
          if (!existing) {
            return reply.code(404).send({ error: Err.notFound, message: 'task not found' });
          }
          // 未传字段保持不变（编辑旧任务不会把老配置重置成默认）
          const filterJson =
            body.filterConfig === undefined ? existing.filter_json : JSON.stringify(body.filterConfig);
          const syncJson =
            body.syncConfig === undefined ? existing.sync_json : JSON.stringify(body.syncConfig);
          // 远端规则同理：老客户端不传就保留原值，不会被一次编辑清空
          const includeRemoteJson =
            body.includeRemote === undefined
              ? existing.include_remote_json
              : JSON.stringify(body.includeRemote);
          const excludeRemoteJson =
            body.excludeRemote === undefined
              ? existing.exclude_remote_json
              : JSON.stringify(body.excludeRemote);
          await sql`
            update sync_tasks
               set name = ${taskName}, device_id = ${body.deviceId}, device_name = ${body.deviceName ?? ''},
                   mode = ${mode}, local_dir = ${body.localDir}, remote_dir = ${body.remoteDir},
                   include_json = ${include}, exclude_json = ${exclude},
                   include_remote_json = ${includeRemoteJson}, exclude_remote_json = ${excludeRemoteJson},
                   filter_json = ${filterJson}, sync_json = ${syncJson}, updated_at = ${ts}
             where id = ${body.id} and uid = ${h.uidOf(req)}
          `.execute(k.db);
          return toTask((await h.loadTask(req, body.id))!);
        }

        const id = crypto.randomBytes(8).toString('base64url');
        const filterJson = JSON.stringify(body.filterConfig ?? {});
        const syncJson = JSON.stringify(body.syncConfig ?? {});
        await sql`
          insert into sync_tasks
            (id, uid, client_id, name, device_id, device_name, mode, status, local_dir, remote_dir,
             include_json, exclude_json, include_remote_json, exclude_remote_json,
             filter_json, sync_json, created_at, updated_at, last_run_at, last_error)
          values (${id}, ${h.uidOf(req)}, ${h.clientIdOf(req)}, ${taskName}, ${body.deviceId}, ${body.deviceName ?? ''}, ${mode}, 'idle',
                  ${body.localDir}, ${body.remoteDir}, ${include}, ${exclude},
                  ${includeRemote}, ${excludeRemote}, ${filterJson}, ${syncJson},
                  ${ts}, ${ts}, null, null)
        `.execute(k.db);
        // 远端目录不存在时顺手创建（客户端首次同步不该因为「目录没建」失败）
        await fs.promises.mkdir(remoteAbs, { recursive: true });
        return toTask((await h.loadTask(req, id))!);
      },
    );

    app.get(
      '/api/v1/sync/tasks',
      secured('sync:read', {
        schema: {
          operationId: 'syncTaskList',
          tags: TAG,
          summary: '同步任务列表（当前用户与当前机器）',
          response: { 200: TaskListResponse },
        },
      }),
      async (req: FastifyRequest) => {
        const uid = h.uidOf(req);
        const cid = h.clientIdOf(req);
        const rows = (
          await sql<SyncTaskRow>`
            select * from sync_tasks
             where uid = ${uid} and client_id = ${cid}
             order by updated_at desc limit 200
          `.execute(k.db)
        ).rows;
        return { items: rows.map(toTask) };
      },
    );

    app.post(
      '/api/v1/sync/tasks/delete',
      secured('sync:write', {
        schema: {
          operationId: 'syncTaskDelete',
          tags: TAG,
          summary: '删除同步任务（保留基线以备审计，不删远端文件）',
          body: TaskIdBody,
          response: { 200: OkResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as { id?: string };
        const task = body.id ? await h.loadTask(req, body.id) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });
        await k.db.transaction().execute(async (trx: any) => {
          await sql`delete from sync_tasks where id = ${task.id}`.execute(trx);
          await sql`delete from sync_baseline where task_id = ${task.id}`.execute(trx);
        });
        // 任务没了，它的历史版本也没人能看到 / 恢复 —— 连目录一起清掉，
        // 否则版本库会变成只增不减的僵尸数据
        await clearVersions(k.db, k.paths.dataDir, task.id).catch(() => undefined);
        return { ok: true };
      },
    );

    app.post(
      '/api/v1/sync/plan',
      secured('sync:write', {
        bodyLimit: SYNC_BODY_LIMIT,
        schema: {
          operationId: 'syncPlan',
          tags: TAG,
          summary: '三向比对：返回本轮要执行的动作（只读，不改文件）',
          body: PlanBody,
          response: { 200: PlanResponse, 400: ErrorResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as {
          taskId?: string;
          local?: SyncEntry[];
          baseline?: SyncEntry[];
        };
        const task = body.taskId ? await h.loadTask(req, body.taskId) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });

        const filter = parseFilter(task.filter_json);
        // 远端（下载侧）规则与上传侧分开：UI 里两棵目录树各管一边
        const remoteScope = remoteRules(task);
        if (!pathAllowed(req, task.remote_dir, needOfMode(task.mode))) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires write/read permission' });
        }

        let remote: SyncEntry[];
        try {
          remote = await scanRemote(
            filesRoot(),
            task.remote_dir,
            remoteScope.include,
            remoteScope.exclude,
            filter,
          );
        } catch {
          return reply.code(400).send({ error: Err.badRequest, message: 'remoteDir escapes root' });
        }

        const baseline =
          body.baseline ??
          (
            await sql<{ rel_path: string; size: number; mtime_ms: number }>`
              select rel_path, size, mtime_ms from sync_baseline where task_id = ${task.id}
            `.execute(k.db)
          ).rows.map((r) => ({
            path: r.rel_path,
            size: Number(r.size),
            mtimeMs: Number(r.mtime_ms),
          }));

        const cfg = parseTaskConfig(task.sync_json);
        // 双端规则交叉校验：被另一端排除的路径不去动它（避免「本地排除 dist、
        // 远端没排除」时把 dist 又当成新文件传上去）
        const withCache = (fn: (p: string) => boolean) => {
          const cache = new Map<string, boolean>();
          return (p: string): boolean => {
            const hit = cache.get(p);
            if (hit !== undefined) return hit;
            const ok = fn(p);
            cache.set(p, ok);
            return ok;
          };
        };
        const localInclude = JSON.parse(task.include_json || '[]') as string[];
        const localExclude = JSON.parse(task.exclude_json || '[]') as string[];
        const plan = buildPlan(body.local ?? [], baseline, remote, task.mode as SyncMode, {
          conflictStrategy: cfg.conflictStrategy,
          deleteExtra: cfg.deleteExtra,
          inLocalScope: withCache((p) => inScope(p, localInclude, localExclude)),
          inRemoteScope: withCache((p) =>
            inScope(p, remoteScope.include, remoteScope.exclude),
          ),
        });

        await sql`
          update sync_tasks set status = 'running', last_run_at = ${h.now()}, updated_at = ${h.now()}
           where id = ${task.id}
        `.execute(k.db);

        return {
          taskId: task.id,
          mode: task.mode,
          compared: plan.compared,
          remoteCount: remote.length,
          stats: plan.stats,
          actions: plan.actions,
        };
      },
    );

    app.post(
      '/api/v1/sync/preview',
      secured('sync:read', {
        schema: {
          operationId: 'syncPreview',
          tags: TAG,
          summary: '过滤预览：按给定规则统计远端目录会排除多少文件（只读）',
          body: PreviewBody,
          response: { 200: PreviewResponse, 400: ErrorResponse, 403: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as {
          remoteDir?: string;
          include?: string[];
          exclude?: string[];
          filterConfig?: Record<string, unknown>;
        };
        if (!body.remoteDir) {
          return reply.code(400).send({ error: Err.badRequest, message: 'remoteDir required' });
        }
        if (!pathAllowed(req, body.remoteDir, 'read')) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires read permission' });
        }
        try {
          const stats = await scanRemotePreview(
            filesRoot(),
            body.remoteDir,
            body.include ?? [],
            body.exclude ?? [],
            parseFilter(JSON.stringify(body.filterConfig ?? {})),
          );
          return stats;
        } catch {
          return reply
            .code(400)
            .send({ error: Err.badRequest, message: 'remoteDir escapes root' });
        }
      },
    );

    app.post(
      '/api/v1/sync/report',
      secured('sync:write', {
        bodyLimit: SYNC_BODY_LIMIT,
        schema: {
          operationId: 'syncReport',
          tags: TAG,
          summary: '上报执行结果：刷新远端基线并落一次运行记录',
          body: ReportBody,
          response: { 200: ReportResponse, 400: ErrorResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as {
          taskId?: string;
          applied?: Array<{ path: string; kind: string; ok: boolean }>;
          bytes?: number;
          status?: 'done' | 'failed' | 'partial';
          error?: string;
        };
        const task = body.taskId ? await h.loadTask(req, body.taskId) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });

        const filter = parseFilter(task.filter_json);
        const remoteScope = remoteRules(task);
        if (!pathAllowed(req, task.remote_dir, needOfMode(task.mode))) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires write/read permission' });
        }

        let remote: SyncEntry[];
        try {
          remote = await scanRemote(
            filesRoot(),
            task.remote_dir,
            remoteScope.include,
            remoteScope.exclude,
            filter,
          );
        } catch {
          return reply.code(400).send({ error: Err.badRequest, message: 'remoteDir escapes root' });
        }

        const applied = body.applied ?? [];
        const count = (kind: string) => applied.filter((a) => a.kind === kind && a.ok).length;
        const conflicts = applied.filter((a) => a.kind === 'conflict').length;
        const failedItems = applied.filter((a) => !a.ok);
        const runId = crypto.randomBytes(8).toString('base64url');
        const ts = h.now();
        const status = body.status ?? (body.error ? 'failed' : conflicts > 0 ? 'partial' : 'done');
        const runError = (body.error ?? '').slice(0, 2000);

        // 同步后的公共状态 = 远端当前状态；整表替换，避免残留「已删除但基线还在」
        await k.db.transaction().execute(async (trx: any) => {
          await sql`delete from sync_baseline where task_id = ${task.id}`.execute(trx);
          for (const e of remote) {
            await sql`
              insert into sync_baseline (task_id, rel_path, size, mtime_ms, updated_at)
              values (${task.id}, ${e.path}, ${e.size}, ${Math.round(e.mtimeMs)}, ${ts})
            `.execute(trx);
          }
          await sql`
            insert into sync_runs
              (id, task_id, started_at, finished_at, status, uploaded, downloaded,
               deleted_local, deleted_remote, skipped, conflicts, bytes, detail_json)
            values (${runId}, ${task.id}, ${task.last_run_at ?? ts}, ${ts}, ${status},
                    ${count('upload')}, ${count('download')}, ${count('deleteLocal')},
                    ${count('deleteRemote')}, ${count('skip')}, ${conflicts},
                    ${Number(body.bytes) || 0}, ${JSON.stringify({
                      applied: applied.slice(0, 5000),
                      // 失败原因要能在「同步记录」里看到 —— 只存 applied 的话，
                      // 用户只能看到红点，不知道是哪几个文件、为什么失败。
                      error: runError || null,
                      failed: failedItems.length,
                    })})
          `.execute(trx);
          await sql`
            update sync_tasks
               set status = ${status === 'failed' ? 'error' : 'idle'},
                   last_error = ${body.error ? body.error.slice(0, 500) : null},
                   updated_at = ${ts}
             where id = ${task.id}
          `.execute(trx);
        });

        return { runId, baseline: remote.length, conflicts };
      },
    );

    app.get(
      '/api/v1/sync/runs',
      secured('sync:read', {
        schema: {
          operationId: 'syncRuns',
          tags: TAG,
          summary: '同步运行记录',
          querystring: Type.Object({
            taskId: Type.Optional(Type.String()),
            limit: Type.Optional(Type.String()),
          }),
          response: {
            200: Type.Object(
              {
                items: Type.Array(
                  Type.Object(
                    {
                      id: Type.String(),
                      taskId: Type.String(),
                      status: Type.String(),
                      uploaded: Type.Integer(),
                      downloaded: Type.Integer(),
                      deletedLocal: Type.Integer(),
                      deletedRemote: Type.Integer(),
                      skipped: Type.Integer(),
                      conflicts: Type.Integer(),
                      bytes: Type.Integer(),
                      finishedAt: Type.Integer(),
                      failed: Type.Optional(Type.Integer({ description: '本轮失败的文件数' })),
                      error: Type.Optional(
                        Type.Union([Type.String(), Type.Null()], {
                          description: '本轮错误摘要（失败时非空）',
                        }),
                      ),
                    },
                    { additionalProperties: true },
                  ),
                ),
              },
              { additionalProperties: true },
            ),
          },
        },
      }),
      async (req: FastifyRequest) => {
        const q = (req.query || {}) as { taskId?: string; limit?: string };
        const limit = Math.max(1, Math.min(Number(q.limit) || 50, 200));
        const rows = (
          q.taskId
            ? await sql`
                select r.* from sync_runs r join sync_tasks t on t.id = r.task_id
                 where r.task_id = ${q.taskId} and t.uid = ${h.uidOf(req)}
                   and t.client_id = ${h.clientIdOf(req)}
                 order by r.finished_at desc limit ${limit}
              `.execute(k.db)
            : await sql`
                select r.* from sync_runs r join sync_tasks t on t.id = r.task_id
                 where t.uid = ${h.uidOf(req)} and t.client_id = ${h.clientIdOf(req)}
                 order by r.finished_at desc limit ${limit}
              `.execute(k.db)
        ).rows as Array<Record<string, any>>;
        return {
          items: rows.map((r) => {
            // detail_json 里带 error / failed（见 /sync/report）；解析失败按无错处理
            let detail: { error?: unknown; failed?: unknown };
            try {
              detail = JSON.parse(String(r.detail_json ?? '{}'));
            } catch {
              detail = {};
            }
            return {
              id: r.id,
              taskId: r.task_id,
              status: r.status,
              uploaded: Number(r.uploaded),
              downloaded: Number(r.downloaded),
              deletedLocal: Number(r.deleted_local),
              deletedRemote: Number(r.deleted_remote),
              skipped: Number(r.skipped),
              conflicts: Number(r.conflicts),
              bytes: Number(r.bytes),
              finishedAt: Number(r.finished_at),
              failed: Number(detail.failed ?? 0),
              error: typeof detail.error === 'string' && detail.error ? detail.error : null,
            };
          }),
        };
      },
    );

    app.post(
      '/api/v1/sync/deleteRemote',
      secured('sync:write', {
        // 待删清单可能上万条：不抬限就是默认 1 MiB → 413，连接会被直接掐断
        // （客户端只看到 SocketException: Write failed 10053，看起来像「删不掉」）
        bodyLimit: SYNC_BODY_LIMIT,
        schema: {
          operationId: 'syncDeleteRemote',
          tags: TAG,
          summary: '按相对路径删除远端文件（仅文件，不删目录）',
          body: DeleteRemoteBody,
          response: { 200: OkResponse, 400: ErrorResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as { taskId?: string; paths?: string[] };
        const task = body.taskId ? await h.loadTask(req, body.taskId) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });
        if (!pathAllowed(req, task.remote_dir, needOfMode(task.mode))) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires write/read permission' });
        }

        const root = filesRoot();
        let removed = 0;
        for (const rel of body.paths ?? []) {
          let abs: string;
          try {
            abs = resolveInRoot(resolveRemoteDir(task.remote_dir), rel);
          } catch {
            return reply.code(400).send({ error: Err.badRequest, message: 'path escapes remoteDir' });
          }
          try {
            if ((await fs.promises.stat(abs)).isFile()) {
              // 这条是**真删**（没有回收站），删前先把旧内容存进版本库
              await snapshot(
                k.db,
                k.paths.dataDir,
                task,
                rel,
                abs,
                'delete',
              ).catch(() => undefined);
              await fs.promises.unlink(abs);
              removed += 1;
            }
          } catch {
            /* 已经不存在：幂等 */
          }
        }
        return { ok: true, removed } as any;
      },
    );

    app.post(
      '/api/v1/sync/mkdir',
      secured('sync:write', {
        schema: {
          operationId: 'syncMkdir',
          tags: TAG,
          summary: '在远端目录下创建子目录',
          body: MkdirBody,
          response: { 200: OkResponse, 400: ErrorResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as { taskId?: string; path?: string };
        const task = body.taskId ? await h.loadTask(req, body.taskId) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });
        if (!pathAllowed(req, task.remote_dir, 'write')) {
          return reply
            .code(403)
            .send({ error: Err.forbidden, message: 'remoteDir requires write permission' });
        }
        try {
          const abs = resolveInRoot(resolveRemoteDir(task.remote_dir), body.path || '');
          await fs.promises.mkdir(abs, { recursive: true });
        } catch {
          return reply.code(400).send({ error: Err.badRequest, message: 'path escapes remoteDir' });
        }
        return { ok: true };
      },
    );

    // ------------------------------------------------ 探测 / 汇总 / 状态 / 旧任务认领

    app.post(
      '/api/v1/sync/probe',
      secured('sync:read', {
        schema: {
          operationId: 'syncProbe',
          tags: TAG,
          summary: '探测远端目录（存在 / 可写 / 是否越界）',
          body: ProbeBody,
          response: { 200: ProbeResponse, 400: ErrorResponse },
        },
      }),
      async (req: FastifyRequest) => {
        const body = (req.body || {}) as { remoteDir?: string };
        let abs: string;
        try {
          abs = resolveRemoteDir(body.remoteDir || '');
        } catch {
          return { exists: false, writable: false, allowed: false, message: 'remoteDir escapes root' };
        }
        // 路径 ACL：同步要写远端目录，没授权就在这里拦下，别等 upsert 时才报 403。
        // 只读账号建不了上传任务，probe 也按 write 口径判断（建任务本就需要写）。
        if (!pathAllowed(req, body.remoteDir || '', 'write')) {
          return { exists: false, writable: false, allowed: false, message: 'permission' };
        }
        let exists: boolean;
        try {
          exists = (await fs.promises.stat(abs)).isDirectory();
        } catch {
          exists = false;
        }
        let writable = false;
        if (exists) {
          try {
            await fs.promises.access(abs, fs.constants.W_OK);
            writable = true;
          } catch {
            writable = false;
          }
        }
        return {
          exists,
          writable,
          allowed: true,
          message: !exists ? 'missing' : writable ? 'ok' : 'readonly',
        };
      },
    );

    app.post(
      '/api/v1/sync/summary',
      secured('sync:read', {
        schema: {
          operationId: 'syncSummary',
          tags: TAG,
          summary: '同步任务汇总（按状态 / 设备）',
          response: { 200: SummaryResponse },
        },
      }),
      async (req: FastifyRequest) => {
        const rows = (
          await sql<{
            status: string;
            device_id: string;
            device_name: string;
            last_run_at: number | null;
          }>`
            select status, device_id, device_name, last_run_at
              from sync_tasks
             where uid = ${h.uidOf(req)} and client_id = ${h.clientIdOf(req)}
          `.execute(k.db)
        ).rows;
        const byStatus: Record<string, number> = {};
        const devices = new Map<
          string,
          { deviceId: string; deviceName: string; tasks: number; lastRunAt: number | null }
        >();
        for (const r of rows) {
          byStatus[r.status] = (byStatus[r.status] ?? 0) + 1;
          const d =
            devices.get(r.device_id) ??
            {
              deviceId: r.device_id,
              deviceName: r.device_name || r.device_id,
              tasks: 0,
              lastRunAt: null,
            };
          d.tasks += 1;
          if (r.last_run_at !== null) {
            d.lastRunAt = Math.max(d.lastRunAt ?? 0, Number(r.last_run_at));
          }
          devices.set(r.device_id, d);
        }
        return { tasks: rows.length, byStatus, byDevice: [...devices.values()] };
      },
    );

    app.post(
      '/api/v1/sync/status',
      secured('sync:write', {
        schema: {
          operationId: 'syncStatus',
          tags: TAG,
          summary: '客户端回写任务状态（idle / running / paused / error）',
          body: StatusBody,
          response: { 200: OkResponse, 404: ErrorResponse },
        },
      }),
      async (req: FastifyRequest, reply) => {
        const body = (req.body || {}) as { id?: string; status?: string };
        const task = body.id ? await h.loadTask(req, body.id) : null;
        if (!task) return reply.code(404).send({ error: Err.notFound, message: 'task not found' });
        const status = ['idle', 'running', 'paused', 'error'].includes(String(body.status))
          ? String(body.status)
          : 'idle';
        await sql`
          update sync_tasks set status = ${status}, updated_at = ${h.now()}
           where id = ${task.id} and uid = ${h.uidOf(req)}
             and client_id = ${h.clientIdOf(req)}
        `.execute(k.db);
        return { ok: true };
      },
    );

    app.post(
      '/api/v1/sync/device/claimLegacy',
      secured('sync:write', {
        schema: {
          operationId: 'syncClaimLegacy',
          tags: TAG,
          summary: '迁移当前机器的旧同步任务到当前客户端标识',
          body: ClaimLegacyBody,
          response: { 200: ClaimLegacyResponse },
        },
      }),
      async (req: FastifyRequest) => {
        const body = (req.body || {}) as { deviceId?: string };
        const uid = h.uidOf(req);
        const cid = h.clientIdOf(req);
        const res = await sql`
          update sync_tasks
             set uid = ${uid}, client_id = ${cid}, updated_at = ${h.now()}
           where device_id = ${body.deviceId || ''}
             and (uid = '' or uid is null or uid = ${uid})
             and ((uid = '' or uid is null) or uid <> ${uid} or client_id <> ${cid})
        `.execute(k.db);
        return { claimed: Number(res.numAffectedRows ?? 0) };
      },
    );
}
