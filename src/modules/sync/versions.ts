import crypto from 'node:crypto';
import fsp from 'node:fs/promises';
import path from 'node:path';
import { sql } from 'kysely';
import { resolveRemoteDir } from '../files/fs-root';
import { parseTaskConfig, type SyncTaskRow, type SyncVersionConfig } from './util';

/**
 * NAS 端历史版本库（覆盖 / 删除前先留底）。
 *
 * 设计取舍：
 * - **只保护 NAS 端**：本机被覆盖的文件有回收站兜底，再接一套版本库是双份成本。
 *   表里留了 `uid` 与任务维度，将来补本地侧不用改表结构。
 * - 存**完整拷贝**而不是增量：实现简单、恢复就是一次 copyFile；代价是占盘，
 *   所以默认关闭 + 三道上限（份数 / 天数 / 总量）。
 * - 物理目录放在 `<dataDir>/sync-versions`，**在 files 根之外** —— 不会被扫描、
 *   不会被同步回去，也不进全局回收站。
 */

export const VERSIONS_DIR_NAME = 'sync-versions';

export function versionsRoot(dataDir: string): string {
  return path.join(dataDir, VERSIONS_DIR_NAME);
}

export interface SyncVersionRow {
  id: string;
  task_id: string;
  uid: string;
  rel_path: string;
  reason: string;
  size: number;
  mtime_ms: number;
  created_at: number;
  stored_rel: string;
}

export interface SyncVersionItem {
  id: string;
  path: string;
  reason: string;
  size: number;
  mtimeMs: number;
  createdAt: number;
}

const REASON_OVERWRITE = 'overwrite';
const REASON_DELETE = 'delete';

/** `20261211-024332-123`：同一秒内多次覆盖也能排序 */
function stamp(date = new Date()): string {
  const p = (n: number, w = 2) => String(n).padStart(w, '0');
  return (
    `${date.getFullYear()}${p(date.getMonth() + 1)}${p(date.getDate())}-` +
    `${p(date.getHours())}${p(date.getMinutes())}${p(date.getSeconds())}-` +
    `${p(date.getMilliseconds(), 3)}`
  );
}

function toPosix(p: string): string {
  return p.split(path.sep).join('/');
}

function isInside(parent: string, child: string): boolean {
  const rel = path.relative(path.resolve(parent), path.resolve(child));
  return !!rel && rel !== '.' && !rel.startsWith('..') && !path.isAbsolute(rel);
}

export interface VersionedMatch {
  task: SyncTaskRow;
  /** 相对远端同步根的 POSIX 路径 */
  relPath: string;
  cfg: SyncVersionConfig;
}

/**
 * 找出「这个绝对路径属于哪个开着版本控制的任务」。
 *
 * 多个任务可能覆盖同一目录（例如父子任务），取**最长前缀**——最具体的那个任务
 * 才是这次覆盖真正该负责留底的人。`uid` 用上传者身份过滤，避免把别人的文件
 * 存进另一个账号的版本库。
 */
export async function matchVersionedTask(
  db: any,
  absFile: string,
  uid: string,
): Promise<VersionedMatch | null> {
  const rows = (
    await sql<SyncTaskRow>`
      select * from sync_tasks where uid = ${uid} or uid = ''
    `.execute(db)
  ).rows;
  let best: VersionedMatch | null = null;
  for (const task of rows) {
    const cfg = parseTaskConfig(task.sync_json).versioning;
    if (!cfg.enabled) continue;
    let remoteAbs: string;
    try {
      remoteAbs = resolveRemoteDir(task.remote_dir);
    } catch {
      continue;
    }
    if (!isInside(remoteAbs, absFile)) continue;
    const relPath = toPosix(path.relative(remoteAbs, absFile));
    if (!relPath) continue;
    if (!best || remoteAbs.length > resolveRemoteDir(best.task.remote_dir).length) {
      best = { task, relPath, cfg };
    }
  }
  return best;
}

/**
 * 存一份快照（覆盖 / 删除前调用）。
 *
 * 失败**不阻断**调用方：宁可这次没留底，也不能让上传 / 删除整个失败。
 * 返回新版本 id；任务没开版本控制或源文件读不到时返回 null。
 */
export async function snapshot(
  db: any,
  dataDir: string,
  task: SyncTaskRow,
  relPath: string,
  absFile: string,
  reason: 'overwrite' | 'delete',
  cfg?: SyncVersionConfig,
): Promise<string | null> {
  const conf = cfg ?? parseTaskConfig(task.sync_json).versioning;
  if (!conf.enabled) return null;
  let st: Awaited<ReturnType<typeof fsp.stat>>;
  try {
    st = await fsp.stat(absFile);
  } catch {
    return null;
  }
  if (!st.isFile()) return null;

  const relDir = path.posix.dirname(relPath);
  const dir = path.join(
    versionsRoot(dataDir),
    task.id,
    ...(relDir && relDir !== '.' ? relDir.split('/') : []),
  );
  const id = crypto.randomBytes(8).toString('base64url');
  const base = path.posix.basename(relPath);
  const storedName = `${stamp()}-${base}`;
  const target = path.join(dir, storedName);
  try {
    await fsp.mkdir(dir, { recursive: true });
    await fsp.copyFile(absFile, target);
  } catch {
    return null;
  }

  const createdAt = Date.now();
  try {
    await sql`
      insert into sync_versions
        (id, task_id, uid, rel_path, reason, size, mtime_ms, created_at, stored_rel)
      values (${id}, ${task.id}, ${task.uid ?? ''}, ${relPath}, ${reason},
              ${Number(st.size)}, ${Math.round(st.mtimeMs)}, ${createdAt},
              ${toPosix(path.relative(versionsRoot(dataDir), target))})
    `.execute(db);
  } catch {
    // 行写不进去就把刚复制的文件删掉，别留孤儿
    await fsp.rm(target, { force: true }).catch(() => undefined);
    return null;
  }

  await pruneVersions(db, dataDir, task, conf).catch(() => undefined);
  return id;
}

/**
 * 按三道上限清理（谁先到按谁清）：
 * 1. 每个路径保留 `keepCount` 份（最新的留下）；
 * 2. 删掉超过 `keepDays` 天的（0 = 不限）；
 * 3. 全任务总量超过 `maxTotalMB` 时，从最旧的开始删到不超（0 = 不限）。
 */
export async function pruneVersions(
  db: any,
  dataDir: string,
  task: SyncTaskRow,
  cfg?: SyncVersionConfig,
): Promise<number> {
  const conf = cfg ?? parseTaskConfig(task.sync_json).versioning;
  if (!conf.enabled) return 0;
  const rows = (
    await sql<SyncVersionRow>`
      select * from sync_versions where task_id = ${task.id}
      order by created_at desc, id desc
    `.execute(db)
  ).rows;
  if (rows.length === 0) return 0;

  const drop = new Map<string, SyncVersionRow>();
  const perPath = new Map<string, number>();
  for (const r of rows) {
    const n = (perPath.get(r.rel_path) ?? 0) + 1;
    perPath.set(r.rel_path, n);
    if (n > conf.keepCount) drop.set(r.id, r);
  }

  // created_at 是毫秒：秒级粒度下同一秒内的多次覆盖会退化成随机顺序
  const cutoff = conf.keepDays > 0 ? Date.now() - conf.keepDays * 86400_000 : 0;
  const kept: SyncVersionRow[] = [];
  for (const r of rows) {
    if (drop.has(r.id)) continue;
    if (cutoff > 0 && Number(r.created_at) < cutoff) {
      drop.set(r.id, r);
      continue;
    }
    kept.push(r);
  }

  if (conf.maxTotalMB > 0) {
    const limit = conf.maxTotalMB * 1024 * 1024;
    let total = kept.reduce((sum, r) => sum + Number(r.size), 0);
    // rows 是新的在前：从尾部（最旧）往前删
    for (let i = kept.length - 1; i >= 0 && total > limit; i -= 1) {
      const r = kept[i];
      total -= Number(r.size);
      drop.set(r.id, r);
    }
  }

  if (drop.size === 0) return 0;
  const root = versionsRoot(dataDir);
  for (const r of drop.values()) {
    const abs = path.join(root, ...String(r.stored_rel).split('/'));
    await fsp.rm(abs, { force: true }).catch(() => undefined);
    await sql`delete from sync_versions where id = ${r.id}`.execute(db);
  }
  // 顺手清空目录（失败无所谓，空的层级目录不占空间）
  await removeEmptyDirs(root).catch(() => undefined);
  return drop.size;
}

/** 清掉版本库里已经空的目录（自底向上，只删空目录） */
async function removeEmptyDirs(dir: string): Promise<void> {
  let entries: Array<{ name: string; isDirectory: () => boolean }>;
  try {
    entries = await fsp.readdir(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const e of entries) {
    if (!e.isDirectory()) continue;
    const child = path.join(dir, e.name);
    await removeEmptyDirs(child);
    await fsp.rmdir(child).catch(() => undefined);
  }
}

export async function listVersions(
  db: any,
  taskId: string,
  opts: { path?: string; q?: string; limit?: number; cursor?: string } = {},
): Promise<{ items: SyncVersionItem[]; usage: { count: number; bytes: number }; next: string | null }> {
  const limit = Math.max(1, Math.min(opts.limit ?? 50, 200));
  const exact = (opts.path ?? '').trim().replace(/\\/g, '/');
  const keyword = (opts.q ?? '').trim();

  const usageRow = (
    await sql<{ count: number; bytes: number }>`
      select count(*) as count, coalesce(sum(size), 0) as bytes
        from sync_versions where task_id = ${taskId}
    `.execute(db)
  ).rows[0];

  const conditions = [sql`task_id = ${taskId}`];
  if (exact) conditions.push(sql`rel_path = ${exact}`);
  if (keyword) conditions.push(sql`rel_path like ${`%${keyword}%`}`);
  const where = sql.join(conditions, sql` and `);

  // cursor = `<created_at>:<id>`，倒序分页时用「更旧」作为下一页边界
  let cursorSql = sql`true`;
  if (opts.cursor) {
    const [cAt, cId] = String(opts.cursor).split(':');
    const at = Number(cAt);
    if (Number.isFinite(at) && cId) {
      cursorSql = sql`(created_at < ${at} or (created_at = ${at} and id < ${cId}))`;
    }
  }

  const rows = (
    await sql<SyncVersionRow>`
      select * from sync_versions
       where ${where} and ${cursorSql}
       order by created_at desc, id desc
       limit ${limit + 1}
    `.execute(db)
  ).rows;

  const page = rows.slice(0, limit);
  const next =
    rows.length > limit && page.length > 0
      ? `${page[page.length - 1].created_at}:${page[page.length - 1].id}`
      : null;

  return {
    items: page.map((r) => ({
      id: r.id,
      path: r.rel_path,
      reason: r.reason,
      size: Number(r.size),
      mtimeMs: Number(r.mtime_ms),
      createdAt: Number(r.created_at),
    })),
    usage: {
      count: Number(usageRow?.count ?? 0),
      bytes: Number(usageRow?.bytes ?? 0),
    },
    next,
  };
}

/**
 * 恢复一条版本到原路径（或指定路径）。
 *
 * 覆盖前先把**当前内容**也存成一条新版本 —— 否则「恢复错了」就再也回不去。
 */
export async function restoreVersion(
  db: any,
  dataDir: string,
  task: SyncTaskRow,
  versionId: string,
  toPath?: string,
): Promise<{ path: string; snapshotId: string | null } | null> {
  const row = (
    await sql<SyncVersionRow>`
      select * from sync_versions where id = ${versionId} and task_id = ${task.id}
    `.execute(db)
  ).rows[0];
  if (!row) return null;

  const root = versionsRoot(dataDir);
  const src = path.join(root, ...String(row.stored_rel).split('/'));
  try {
    await fsp.access(src);
  } catch {
    return null;
  }

  const remoteAbs = resolveRemoteDir(task.remote_dir);
  const rel = (toPath ?? row.rel_path).replace(/\\/g, '/').replace(/^\/+/, '');
  const dest = path.join(remoteAbs, ...rel.split('/'));
  if (!isInside(remoteAbs, dest) && path.resolve(dest) !== path.resolve(remoteAbs)) {
    return null;
  }

  // 目标已存在：先把当前内容记一笔，再覆盖
  let snapshotId: string | null = null;
  try {
    const st = await fsp.stat(dest);
    if (st.isFile()) {
      const cfg = parseTaskConfig(task.sync_json).versioning;
      const relOfDest = toPosix(path.relative(remoteAbs, dest));
      snapshotId = await snapshot(db, dataDir, task, relOfDest, dest, REASON_OVERWRITE, cfg);
    }
  } catch {
    /* 目标不存在：直接写入 */
  }

  await fsp.mkdir(path.dirname(dest), { recursive: true });
  await fsp.copyFile(src, dest);
  const mtime = Number(row.mtime_ms);
  if (mtime > 0) {
    const t = mtime / 1000;
    await fsp.utimes(dest, t, t).catch(() => undefined);
  }
  return { path: rel, snapshotId };
}

export async function deleteVersions(
  db: any,
  dataDir: string,
  taskId: string,
  ids: string[],
): Promise<number> {
  if (ids.length === 0) return 0;
  const root = versionsRoot(dataDir);
  const rows = (
    await sql<SyncVersionRow>`
      select * from sync_versions
       where task_id = ${taskId} and id in (${sql.join(ids.map((i) => sql`${i}`), sql`, `)})
    `.execute(db)
  ).rows;
  for (const r of rows) {
    const abs = path.join(root, ...String(r.stored_rel).split('/'));
    await fsp.rm(abs, { force: true }).catch(() => undefined);
    await sql`delete from sync_versions where id = ${r.id}`.execute(db);
  }
  await removeEmptyDirs(root).catch(() => undefined);
  return rows.length;
}

/** 清空某个任务的全部版本（删任务时也走这里） */
export async function clearVersions(db: any, dataDir: string, taskId: string): Promise<number> {
  const res = await sql`delete from sync_versions where task_id = ${taskId}`.execute(db);
  await fsp.rm(path.join(versionsRoot(dataDir), taskId), { recursive: true, force: true }).catch(
    () => undefined,
  );
  return Number(res.numAffectedRows ?? 0);
}

/** 定时全量清理（配置改小后不用等下一次覆盖才生效） */
export async function pruneAll(db: any, dataDir: string): Promise<number> {
  const rows = (await sql<SyncTaskRow>`select * from sync_tasks`.execute(db)).rows;
  let removed = 0;
  for (const task of rows) {
    try {
      const cfg = parseTaskConfig(task.sync_json).versioning;
      if (!cfg.enabled) continue;
      removed += await pruneVersions(db, dataDir, task, cfg);
    } catch {
      /* 单个任务失败不影响其它任务 */
    }
  }
  return removed;
}

export function describeReason(reason: string): string {
  return reason === REASON_DELETE ? REASON_DELETE : REASON_OVERWRITE;
}
