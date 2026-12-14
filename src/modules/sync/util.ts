import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Type } from '@sinclair/typebox';
import { absoluteInput, filesRoot, isAbsoluteInput, resolveInRoot } from '../files/fs-root';
import { buildPlan, inScope, type SyncEntry, type SyncMode } from './plan';

export const TAG = ['sync'];
export const ErrorResponse = Type.Object({
  error: Type.String(),
  message: Type.Optional(Type.String()),
  code: Type.Optional(Type.String()),
  traceId: Type.Optional(Type.String()),
  details: Type.Optional(Type.Record(Type.String(), Type.Unknown())),
});
export const RunBody = Type.Object({
  source: Type.String({ minLength: 1 }),
  target: Type.String({ minLength: 1 }),
  policy: Type.Optional(
    Type.Union([Type.Literal('overwrite'), Type.Literal('skip'), Type.Literal('rename')]),
  ),
});
export const RunResponse = Type.Object({
  id: Type.String(),
  copied: Type.Integer(),
  skipped: Type.Integer(),
  conflicts: Type.Integer(),
  bytes: Type.Integer(),
});
export const JobItem = Type.Object({
  id: Type.String(),
  source: Type.String(),
  target: Type.String(),
  policy: Type.String(),
  copied: Type.Integer(),
  skipped: Type.Integer(),
  conflicts: Type.Integer(),
  bytes: Type.Integer(),
  createdAt: Type.Integer(),
});
export const JobListResponse = Type.Object({ items: Type.Array(JobItem) });
export const DiffResponse = Type.Object({
  onlySource: Type.Array(Type.String()),
  onlyTarget: Type.Array(Type.String()),
  changed: Type.Array(Type.String()),
});
export const ConflictItem = Type.Object({
  id: Type.String(),
  jobId: Type.String(),
  path: Type.String(),
  createdAt: Type.Integer(),
  resolved: Type.Boolean(),
  resolution: Type.Union([Type.String(), Type.Null()]),
});
export const ConflictListResponse = Type.Object({ items: Type.Array(ConflictItem) });
export const ResolveBody = Type.Object({
  id: Type.String({ minLength: 1 }),
  action: Type.Union([Type.Literal('source'), Type.Literal('target')]),
});
export const OkResponse = Type.Object({ ok: Type.Boolean() });
// ---------------------------------------------------------------- 多端同步（三向比对）
export const SyncModeSchema = Type.Union([
  Type.Literal('bidirectional'),
  Type.Literal('download_only'),
  Type.Literal('upload_only'),
]);
export const SyncEntrySchema = Type.Object({
  path: Type.String({ minLength: 1, maxLength: 1024 }),
  size: Type.Integer({ minimum: 0 }),
  mtimeMs: Type.Number({ minimum: 0 }),
});
export const SyncActionSchema = Type.Object(
  {
    kind: Type.String(),
    path: Type.String(),
    reason: Type.String(),
    size: Type.Optional(Type.Number()),
    mtimeMs: Type.Optional(Type.Number()),
    remoteSize: Type.Optional(Type.Number()),
    remoteMtimeMs: Type.Optional(Type.Number()),
  },
  { additionalProperties: true },
);
// ---------------------------------------------------------------- 任务级配置
const SizeUnit = Type.Union([Type.Literal('KB'), Type.Literal('MB'), Type.Literal('GB')]);
export const SyncFilterConfigSchema = Type.Object({
  excludeSmallEnabled: Type.Optional(Type.Boolean()),
  excludeSmallSize: Type.Optional(Type.Number({ minimum: 0, maximum: 1048576 })),
  excludeSmallUnit: Type.Optional(SizeUnit),
  excludeLargeEnabled: Type.Optional(Type.Boolean()),
  excludeLargeSize: Type.Optional(Type.Number({ minimum: 0, maximum: 1048576 })),
  excludeLargeUnit: Type.Optional(SizeUnit),
  excludeHidden: Type.Optional(Type.Boolean()),
  excludeExtensionEnabled: Type.Optional(Type.Boolean()),
  excludeExtensions: Type.Optional(
    Type.Array(Type.String({ maxLength: 32 }), { maxItems: 200 }),
  ),
});
export const SyncConflictStrategySchema = Type.Union([
  Type.Literal('prefer_newer'),
  Type.Literal('prefer_local'),
  Type.Literal('prefer_remote'),
  Type.Literal('manual'),
]);
/**
 * NAS 端历史版本（覆盖 / 删除前先存一份旧内容）。
 *
 * 默认关闭：版本是**完整拷贝**而不是增量，误开在几 T 的目录上会吃盘。
 * 三道上限谁先到按谁清（Syncthing 的「保留份数」+ Nextcloud 的「保留天数」+ 配额）：
 * `keepCount` 份数、`keepDays` 天数（0 = 不限）、`maxTotalMB` 总量（0 = 不限）。
 */
export const SyncVersionConfigSchema = Type.Object({
  enabled: Type.Optional(Type.Boolean()),
  keepCount: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
  keepDays: Type.Optional(Type.Integer({ minimum: 0, maximum: 3650 })),
  maxTotalMB: Type.Optional(Type.Integer({ minimum: 0, maximum: 102400 })),
});
export const SyncTaskConfigSchema = Type.Object({
  realtime: Type.Optional(Type.Boolean()),
  intervalMinutes: Type.Optional(Type.Integer({ minimum: 0, maximum: 1440 })),
  conflictStrategy: Type.Optional(SyncConflictStrategySchema),
  deleteExtra: Type.Optional(Type.Boolean()),
  versioning: Type.Optional(SyncVersionConfigSchema),
});

export type SizeUnitValue = 'KB' | 'MB' | 'GB';
export interface SyncFilterConfig {
  excludeSmallEnabled: boolean;
  excludeSmallSize: number;
  excludeSmallUnit: SizeUnitValue;
  excludeLargeEnabled: boolean;
  excludeLargeSize: number;
  excludeLargeUnit: SizeUnitValue;
  excludeHidden: boolean;
  excludeExtensionEnabled: boolean;
  excludeExtensions: string[];
}
export interface SyncVersionConfig {
  enabled: boolean;
  keepCount: number;
  keepDays: number;
  maxTotalMB: number;
}
export interface SyncTaskConfig {
  realtime: boolean;
  intervalMinutes: number;
  conflictStrategy: 'prefer_newer' | 'prefer_local' | 'prefer_remote' | 'manual';
  deleteExtra: boolean;
  versioning: SyncVersionConfig;
}
export const DEFAULT_FILTER: SyncFilterConfig = {
  excludeSmallEnabled: false,
  excludeSmallSize: 0,
  excludeSmallUnit: 'KB',
  excludeLargeEnabled: false,
  excludeLargeSize: 0,
  excludeLargeUnit: 'MB',
  excludeHidden: false,
  excludeExtensionEnabled: false,
  excludeExtensions: [],
};
/** 老任务（sync_json='{}'）保持「删除传播开 + 不猜冲突」，避免升级后行为突变 */
export const DEFAULT_TASK_CONFIG: SyncTaskConfig = {
  realtime: false,
  intervalMinutes: 10,
  conflictStrategy: 'manual',
  deleteExtra: true,
  versioning: { enabled: false, keepCount: 10, keepDays: 30, maxTotalMB: 5120 },
};
function pickUnit(v: unknown): SizeUnitValue {
  return v === 'MB' || v === 'GB' ? v : 'KB';
}
export function parseFilter(raw: string | null | undefined): SyncFilterConfig {
  let v: Record<string, unknown>;
  try {
    v = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
  } catch {
    v = {};
  }
  return {
    excludeSmallEnabled: v.excludeSmallEnabled === true,
    excludeSmallSize: Math.max(0, Number(v.excludeSmallSize) || 0),
    excludeSmallUnit: pickUnit(v.excludeSmallUnit),
    excludeLargeEnabled: v.excludeLargeEnabled === true,
    excludeLargeSize: Math.max(0, Number(v.excludeLargeSize) || 0),
    excludeLargeUnit:
      v.excludeLargeUnit === 'KB' || v.excludeLargeUnit === 'GB'
        ? v.excludeLargeUnit
        : 'MB',
    excludeHidden: v.excludeHidden === true,
    excludeExtensionEnabled: v.excludeExtensionEnabled === true,
    excludeExtensions: Array.isArray(v.excludeExtensions)
      ? (v.excludeExtensions as unknown[]).map((e) => String(e)).filter(Boolean).slice(0, 200)
      : [],
  };
}
export function parseTaskConfig(raw: string | null | undefined): SyncTaskConfig {
  let v: Record<string, unknown>;
  try {
    v = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
  } catch {
    v = {};
  }
  const strategy = v.conflictStrategy;
  // 缺省 10 分钟（2026-12-11 起；此前是 30）；显式 0 = 仅手动
  const rawInterval =
    v.intervalMinutes === undefined || v.intervalMinutes === null
      ? 10
      : Number(v.intervalMinutes) || 0;
  return {
    realtime: v.realtime === true,
    intervalMinutes: Math.max(0, Math.min(1440, rawInterval)),
    conflictStrategy:
      strategy === 'prefer_newer' || strategy === 'prefer_local' || strategy === 'prefer_remote'
        ? strategy
        : 'manual',
    deleteExtra: v.deleteExtra !== false,
    versioning: parseVersioning(v.versioning),
  };
}

/** 版本控制配置：老任务没有这个字段 = 关闭（升级后行为不变） */
export function parseVersioning(raw: unknown): SyncVersionConfig {
  const v = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const int = (x: unknown, fallback: number, min: number, max: number): number => {
    const n = Number(x);
    if (!Number.isFinite(n)) return fallback;
    return Math.max(min, Math.min(max, Math.round(n)));
  };
  return {
    enabled: v.enabled === true,
    keepCount: int(v.keepCount, 10, 1, 100),
    keepDays: int(v.keepDays, 30, 0, 3650),
    maxTotalMB: int(v.maxTotalMB, 5120, 0, 102400),
  };
}
const UNIT_BYTES: Record<SizeUnitValue, number> = {
  KB: 1024,
  MB: 1024 * 1024,
  GB: 1024 * 1024 * 1024,
};
/** 结构化过滤（大小 / 隐藏文件 / 扩展名）；include/exclude 仍由 inScope 负责 */
export function filterExcluded(
  relPath: string,
  size: number,
  f: SyncFilterConfig,
): boolean {
  const p = relPath.replace(/\\/g, '/');
  if (f.excludeHidden && p.split('/').some((s) => s.startsWith('.'))) return true;
  if (f.excludeExtensionEnabled && f.excludeExtensions.length > 0) {
    const dot = p.lastIndexOf('.');
    const ext = dot >= 0 ? p.slice(dot + 1).toLowerCase() : '';
    if (ext) {
      const hit = f.excludeExtensions.some(
        (e) => e.toLowerCase().replace(/^\./, '') === ext,
      );
      if (hit) return true;
    }
  }
  if (f.excludeSmallEnabled && f.excludeSmallSize > 0) {
    if (size < f.excludeSmallSize * UNIT_BYTES[f.excludeSmallUnit]) return true;
  }
  if (f.excludeLargeEnabled && f.excludeLargeSize > 0) {
    if (size > f.excludeLargeSize * UNIT_BYTES[f.excludeLargeUnit]) return true;
  }
  return false;
}

export const TaskUpsertBody = Type.Object({
  id: Type.Optional(Type.String({ maxLength: 64 })),
  name: Type.Optional(Type.String({ maxLength: 32 })),
  deviceId: Type.String({ minLength: 1, maxLength: 128 }),
  deviceName: Type.Optional(Type.String({ maxLength: 128 })),
  mode: Type.Optional(SyncModeSchema),
  localDir: Type.String({ minLength: 1, maxLength: 1024 }),
  remoteDir: Type.String({ minLength: 1, maxLength: 1024 }),
  include: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  exclude: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  /** 下载侧（远端扫描）规则；留空表示沿用上面那份 */
  includeRemote: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  excludeRemote: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  filterConfig: Type.Optional(SyncFilterConfigSchema),
  syncConfig: Type.Optional(SyncTaskConfigSchema),
});
export const TaskItem = Type.Object({
  id: Type.String(),
  name: Type.String(),
  deviceId: Type.String(),
  deviceName: Type.String(),
  mode: Type.String(),
  status: Type.String(),
  localDir: Type.String(),
  remoteDir: Type.String(),
  include: Type.Array(Type.String()),
  exclude: Type.Array(Type.String()),
  includeRemote: Type.Array(Type.String()),
  excludeRemote: Type.Array(Type.String()),
  filterConfig: SyncFilterConfigSchema,
  syncConfig: SyncTaskConfigSchema,
  createdAt: Type.Integer(),
  updatedAt: Type.Integer(),
  lastRunAt: Type.Union([Type.Integer(), Type.Null()]),
  lastError: Type.Union([Type.String(), Type.Null()]),
});
/** 过滤预览：远端目录按给定规则会排除多少文件（同步前先看一眼，不落库） */
export const PreviewBody = Type.Object({
  remoteDir: Type.String({ minLength: 1, maxLength: 1024 }),
  include: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  exclude: Type.Optional(Type.Array(Type.String({ maxLength: 256 }), { maxItems: 100 })),
  filterConfig: Type.Optional(SyncFilterConfigSchema),
});
export const PreviewResponse = Type.Object({
  files: Type.Integer(),
  bytes: Type.Integer(),
  totalFiles: Type.Integer(),
  totalBytes: Type.Integer(),
  truncated: Type.Boolean(),
});
export const TaskListResponse = Type.Object({ items: Type.Array(TaskItem) });
export const TaskIdBody = Type.Object({ id: Type.String({ minLength: 1 }) });
export const PlanBody = Type.Object({
  taskId: Type.String({ minLength: 1 }),
  local: Type.Array(SyncEntrySchema, { maxItems: 500000 }),
  /** 客户端本地基线（可选）；不传则用服务端 `sync_baseline` */
  baseline: Type.Optional(Type.Array(SyncEntrySchema, { maxItems: 500000 })),
});
export const PlanResponse = Type.Object(
  {
    taskId: Type.String(),
    mode: Type.String(),
    compared: Type.Integer(),
    remoteCount: Type.Integer(),
    stats: Type.Object(
      {
        upload: Type.Integer(),
        download: Type.Integer(),
        deleteLocal: Type.Integer(),
        deleteRemote: Type.Integer(),
        conflict: Type.Integer(),
        skip: Type.Integer(),
        bytes: Type.Integer(),
      },
      { additionalProperties: true },
    ),
    actions: Type.Array(SyncActionSchema),
  },
  { additionalProperties: true },
);
export const ReportBody = Type.Object({
  taskId: Type.String({ minLength: 1 }),
  applied: Type.Optional(
    Type.Array(
      Type.Object({
        path: Type.String({ maxLength: 1024 }),
        kind: Type.String({ maxLength: 32 }),
        ok: Type.Boolean(),
      }),
      { maxItems: 500000 },
    ),
  ),
  bytes: Type.Optional(Type.Integer({ minimum: 0 })),
  status: Type.Optional(
    Type.Union([Type.Literal('done'), Type.Literal('failed'), Type.Literal('partial')]),
  ),
  error: Type.Optional(
    Type.String({
      maxLength: 2000,
      description: '本轮错误摘要（多条文件失败会拼接，客户端按 1800 截断）',
    }),
  ),
});
export const ReportResponse = Type.Object({
  runId: Type.String(),
  baseline: Type.Integer(),
  conflicts: Type.Integer(),
});
export const DeleteRemoteBody = Type.Object({
  taskId: Type.String({ minLength: 1 }),
  paths: Type.Array(Type.String({ minLength: 1, maxLength: 1024 }), { maxItems: 10000 }),
});
export const MkdirBody = Type.Object({
  taskId: Type.String({ minLength: 1 }),
  path: Type.String({ minLength: 1, maxLength: 1024 }),
});
export const ProbeBody = Type.Object({
  remoteDir: Type.String({ minLength: 1, maxLength: 1024 }),
});
export const ProbeResponse = Type.Object({
  exists: Type.Boolean(),
  writable: Type.Boolean(),
  allowed: Type.Boolean(),
  message: Type.String(),
});
export const StatusBody = Type.Object({
  id: Type.String({ minLength: 1 }),
  status: Type.Union([
    Type.Literal('idle'),
    Type.Literal('running'),
    Type.Literal('paused'),
    Type.Literal('error'),
  ]),
});
export const ClaimLegacyBody = Type.Object({
  deviceId: Type.String({ minLength: 1, maxLength: 128 }),
});
export const ClaimLegacyResponse = Type.Object({ claimed: Type.Integer() });
export const SummaryResponse = Type.Object({
  tasks: Type.Integer(),
  byStatus: Type.Record(Type.String(), Type.Integer()),
  byDevice: Type.Array(
    Type.Object({
      deviceId: Type.String(),
      deviceName: Type.String(),
      tasks: Type.Integer(),
      lastRunAt: Type.Union([Type.Integer(), Type.Null()]),
    }),
  ),
});
/** 异步哈希：同步 readFile 会阻塞事件循环，SMB / 网络盘上尤其明显 */
export async function sha256File(p: string): Promise<string> {
  return crypto.createHash('sha256').update(await fs.promises.readFile(p)).digest('hex');
}
/** 异步递归列文件（相对路径，正斜杠，最终按默认字典序排序） */
export async function walk(dir: string, rel = ''): Promise<string[]> {
  const out: string[] = [];
  for (const e of await fs.promises.readdir(path.join(dir, rel), { withFileTypes: true })) {
    const child = rel ? `${rel}/${e.name}` : e.name;
    if (e.isDirectory()) out.push(...(await walk(dir, child)));
    else if (e.isFile()) out.push(child);
  }
  return out.sort();
}
/**
 * 同步扫描要跳过的「服务端自己的目录」（目前只有 NAS 端版本库）。
 *
 * 版本库默认在 `<dataDir>/sync-versions`，正常就在 files 根之外；但开发环境
 * 和自定 `COL ANAS_FILES_ROOT` 时它可能落在某个同步根里面 —— 那时被扫到就会
 * 「把版本同步回本地」。由 sync 模块 register 时注入。
 */
let internalDirs: string[] = [];

export function setSyncInternalDirs(dirs: string[]): void {
  internalDirs = dirs.filter(Boolean).map((d) => path.resolve(d));
}

function isInternalDir(abs: string): boolean {
  if (internalDirs.length === 0) return false;
  const t = path.resolve(abs);
  return internalDirs.some((d) => t === d || t.startsWith(d + path.sep));
}

/** 递归扫描远端目录（相对 files 根），按 include/exclude 过滤；不跟随符号链接 */
export async function scanRemote(
  root: string,
  relDir: string,
  include: string[],
  exclude: string[],
  filter: SyncFilterConfig = DEFAULT_FILTER,
): Promise<SyncEntry[]> {
  // 绝对路径（D:/Photos、\\host\share）直通：同步目标允许在文件根之外
  const abs = isAbsoluteInput(relDir) ? path.resolve(absoluteInput(relDir)) : resolveInRoot(root, relDir);
  let rootStat: fs.Stats;
  try {
    rootStat = await fs.promises.stat(abs);
  } catch {
    return [];
  }
  if (!rootStat.isDirectory()) return [];
  const out: SyncEntry[] = [];
  const stack: Array<{ rel: string }> = [{ rel: '' }];
  while (stack.length > 0) {
    const { rel } = stack.pop()!;
    let entries: fs.Dirent[];
    try {
      entries = await fs.promises.readdir(path.join(abs, rel), { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of entries) {
      const childRel = rel ? `${rel}/${e.name}` : e.name;
      if (e.isDirectory()) {
        if (isInternalDir(path.join(abs, childRel))) continue;
        stack.push({ rel: childRel });
      } else if (e.isFile()) {
        if (!inScope(childRel, include, exclude)) continue;
        try {
          const st = await fs.promises.stat(path.join(abs, childRel));
          if (filterExcluded(childRel, st.size, filter)) continue;
          out.push({ path: childRel, size: st.size, mtimeMs: st.mtimeMs });
        } catch {
          /* 扫描期间被删：跳过 */
        }
      }
    }
  }
  return out.sort((a, b) => a.path.localeCompare(b.path));
}
/** 同步任务的行 → API 对象 */
export function toTask(r: SyncTaskRow) {
  return {
    id: r.id,
    name: r.name ?? '',
    deviceId: r.device_id,
    deviceName: r.device_name,
    mode: r.mode,
    status: r.status,
    localDir: r.local_dir,
    remoteDir: r.remote_dir,
    include: JSON.parse(r.include_json || '[]') as string[],
    exclude: JSON.parse(r.exclude_json || '[]') as string[],
    includeRemote: JSON.parse(r.include_remote_json || '[]') as string[],
    excludeRemote: JSON.parse(r.exclude_remote_json || '[]') as string[],
    filterConfig: parseFilter(r.filter_json),
    syncConfig: parseTaskConfig(r.sync_json),
    createdAt: Number(r.created_at),
    updatedAt: Number(r.updated_at),
    lastRunAt: r.last_run_at === null ? null : Number(r.last_run_at),
    lastError: r.last_error,
  };
}
export interface SyncTaskRow {
  id: string;
  uid: string;
  /** 发起任务的客户端机器（`x-colanas-client`）；同一台机器上的各客户端共用一个值 */
  client_id: string;
  name: string;
  device_id: string;
  device_name: string;
  mode: string;
  status: string;
  local_dir: string;
  remote_dir: string;
  include_json: string;
  exclude_json: string;
  /** 下载侧规则；空数组 = 沿用 `include_json` / `exclude_json` */
  include_remote_json: string;
  exclude_remote_json: string;
  filter_json: string;
  sync_json: string;
  created_at: number;
  updated_at: number;
  last_run_at: number | null;
  last_error: string | null;
}
/**
 * 远端扫描用的规则：任务里写了远端规则就用远端那份，否则沿用本地那份。
 *
 * 留空回落而不是「留空 = 全同步」，是为了老任务升级后行为不变 ——
 * 它们从来没存过远端规则，回落等于原来的行为。
 */
export function remoteRules(task: {
  include_json: string;
  exclude_json: string;
  include_remote_json?: string;
  exclude_remote_json?: string;
}): { include: string[]; exclude: string[] } {
  const pick = (raw?: string): string[] => {
    try {
      const v = JSON.parse(raw || '[]');
      return Array.isArray(v) ? (v as string[]) : [];
    } catch {
      return [];
    }
  };
  const include = pick(task.include_remote_json);
  const exclude = pick(task.exclude_remote_json);
  if (include.length === 0 && exclude.length === 0) {
    return { include: pick(task.include_json), exclude: pick(task.exclude_json) };
  }
  return { include, exclude };
}
/** 远端文件数统计上限：SMB 上百万文件会扫到天荒地老，到顶就截断并标记 */
const PREVIEW_WALK_LIMIT = 200000;
/**
 * 单次遍历统计「远端目录里有多少文件会被排除」。
 *
 * 不传规则再扫一遍拿总数（那样要读两次盘）：一次遍历里同时累加总数与排除数。
 */
export async function scanRemotePreview(
  root: string,
  relDir: string,
  include: string[],
  exclude: string[],
  filter: SyncFilterConfig = DEFAULT_FILTER,
): Promise<{ files: number; bytes: number; totalFiles: number; totalBytes: number; truncated: boolean }> {
  const abs = isAbsoluteInput(relDir) ? path.resolve(absoluteInput(relDir)) : resolveInRoot(root, relDir);
  const rootStat = await fs.promises.stat(abs);
  if (!rootStat.isDirectory()) throw new Error('not a directory');
  let files = 0;
  let bytes = 0;
  let totalFiles = 0;
  let totalBytes = 0;
  let truncated = false;
  const stack: string[] = [''];
  while (stack.length > 0) {
    const rel = stack.pop()!;
    let entries: fs.Dirent[];
    try {
      entries = await fs.promises.readdir(path.join(abs, rel), { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of entries) {
      const childRel = rel ? `${rel}/${e.name}` : e.name;
      if (e.isDirectory()) {
        if (isInternalDir(path.join(abs, childRel))) continue;
        stack.push(childRel);
        continue;
      }
      if (!e.isFile()) continue;
      let size: number;
      try {
        size = (await fs.promises.stat(path.join(abs, childRel))).size;
      } catch {
        continue;
      }
      totalFiles += 1;
      totalBytes += size;
      if (!inScope(childRel, include, exclude) || filterExcluded(childRel, size, filter)) {
        files += 1;
        bytes += size;
      }
      if (totalFiles >= PREVIEW_WALK_LIMIT) {
        truncated = true;
        stack.length = 0;
        break;
      }
    }
  }
  return { files, bytes, totalFiles, totalBytes, truncated };
}
export interface JobRow {
  id: string;
  source: string;
  target: string;
  policy: string;
  copied: number;
  skipped: number;
  conflicts: number;
  bytes: number;
  created_at: number;
}
export interface ConflictRow {
  id: string;
  job_id: string;
  path: string;
  created_at: number;
  resolved: number;
  resolution: string | null;
}
