import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import type { KernelApi } from '../../../kernel/types';

/**
 * 缩略图磁盘缓存的位置 / 并发 / 配额（相册来源 → 预览设置里可改）。
 *
 * 单独存一份 `photo-thumbs.json` 而不是塞进系统设置：
 *   - 系统设置那份是「端口 / 代理 / 大模型 key」这类重启才生效的全局项，
 *     缩略图这类高频读的配置混进去，每次读系统设置都要解析一遍无关字段；
 *   - 这里的值要在缩略图热路径上读（每个请求一次），单独文件 + 进程内缓存更省。
 *
 * 目录改了**不迁移旧缓存**：旧目录留着不动，用户想回收空间再去「清理缓存」。
 * 迁移一次几万个文件会把服务端卡住几十秒，得不偿失。
 */

const CONFIG_FILE = 'photo-thumbs.json';
export const DEFAULT_MAX_BYTES = 10 * 1024 * 1024 * 1024;
export const DEFAULT_CONCURRENCY = 8;
const MIN_CONCURRENCY = 1;
const MAX_CONCURRENCY = 16;

interface StoredConfig {
  dir?: string;
  concurrency?: number;
  maxBytes?: number;
}

export interface ThumbsSettings {
  /** 实际生效目录（绝对路径） */
  dir: string;
  /** 用户设置的目录；空 = 用默认目录 */
  customDir: string;
  defaultDir: string;
  concurrency: number;
  /** 配额字节；0 = 不限制 */
  maxBytes: number;
}

export interface ThumbsStats {
  files: number;
  bytes: number;
}

const cache = new Map<string, { mtimeMs: number; cfg: StoredConfig }>();
/** 解析好的设置（含目录校验结果），按配置文件的 mtime 失效 */
const resolved = new Map<string, { mtimeMs: number; settings: ThumbsSettings }>();

function configPath(k: KernelApi): string {
  return path.join(k.paths.dataDir, CONFIG_FILE);
}

function readStored(k: KernelApi): StoredConfig {
  const file = configPath(k);
  let stat: fs.Stats;
  try {
    stat = fs.statSync(file);
  } catch {
    cache.delete(k.paths.dataDir);
    return {};
  }
  const hit = cache.get(k.paths.dataDir);
  if (hit && hit.mtimeMs === stat.mtimeMs) return hit.cfg;
  let cfg: StoredConfig = {};
  try {
    const raw = JSON.parse(fs.readFileSync(file, 'utf-8')) as StoredConfig;
    if (raw && typeof raw === 'object') cfg = raw;
  } catch {
    // 文件坏了按默认走：缩略图不该因为一个配置文件写坏就全 503
  }
  cache.set(k.paths.dataDir, { mtimeMs: stat.mtimeMs, cfg });
  return cfg;
}

export function defaultThumbsDir(k: KernelApi): string {
  return path.join(k.paths.dataDir, 'thumbs');
}

/** 校验「这个目录能不能当缩略图缓存」：绝对路径、可创建、可写。 */
export function assertUsableDir(dir: string): string {
  const abs = path.resolve(dir.trim());
  if (!path.isAbsolute(dir.trim())) throw new Error('必须是绝对路径');
  try {
    fs.mkdirSync(abs, { recursive: true });
    const probe = path.join(abs, `.write-test-${process.pid}`);
    fs.writeFileSync(probe, 'ok');
    fs.rmSync(probe, { force: true });
  } catch (err) {
    throw new Error(`目录不可写：${String((err as Error)?.message || err)}`, { cause: err });
  }
  return abs;
}

function clampInt(v: unknown, min: number, max: number, fallback: number): number {
  const n = Math.round(Number(v));
  if (!Number.isFinite(n)) return fallback;
  return Math.min(Math.max(n, min), max);
}

export function readThumbsSettings(k: KernelApi): ThumbsSettings {
  const cfg = readStored(k);
  const def = defaultThumbsDir(k);
  const custom = typeof cfg.dir === 'string' ? cfg.dir.trim() : '';
  const concurrency = clampInt(cfg.concurrency, MIN_CONCURRENCY, MAX_CONCURRENCY, DEFAULT_CONCURRENCY);
  const maxBytes = Math.max(0, Math.round(Number(cfg.maxBytes ?? DEFAULT_MAX_BYTES)) || 0);

  // 配置没变就别重复校验目录：这个函数在每个缩略图请求里都会被调用
  const mtimeMs = cache.get(k.paths.dataDir)?.mtimeMs ?? -1;
  const hit = resolved.get(k.paths.dataDir);
  if (hit && hit.mtimeMs === mtimeMs && hit.settings.customDir === custom) return hit.settings;

  let dir = def;
  if (custom) {
    try {
      // 只做「建目录 + 确认是目录」，写权限留给真正落地时报错（避免每请求一次写盘）
      fs.mkdirSync(custom, { recursive: true });
      if (fs.statSync(custom).isDirectory()) dir = path.resolve(custom);
    } catch {
      // 目录被删 / 盘没挂上：退回默认目录，不让整个相册裂图
      dir = def;
    }
  }
  try {
    fs.mkdirSync(dir, { recursive: true });
  } catch {
    /* 交给下面的写入失败去报 503 */
  }
  const settings: ThumbsSettings = { dir, customDir: custom, defaultDir: def, concurrency, maxBytes };
  resolved.set(k.paths.dataDir, { mtimeMs, settings });
  return settings;
}

export interface ThumbsPatch {
  dir?: unknown;
  concurrency?: unknown;
  maxBytes?: unknown;
}

export function writeThumbsSettings(k: KernelApi, patch: ThumbsPatch): ThumbsSettings {
  const cfg = { ...readStored(k) };
  if (patch.dir !== undefined) {
    const raw = String(patch.dir ?? '').trim();
    if (raw === '') {
      delete cfg.dir;
    } else {
      try {
        cfg.dir = assertUsableDir(raw);
      } catch (err) {
        throw new Error(String((err as Error)?.message || err), { cause: err });
      }
    }
  }
  if (patch.concurrency !== undefined) {
    cfg.concurrency = clampInt(patch.concurrency, MIN_CONCURRENCY, MAX_CONCURRENCY, DEFAULT_CONCURRENCY);
  }
  if (patch.maxBytes !== undefined) {
    const n = Math.round(Number(patch.maxBytes));
    cfg.maxBytes = Number.isFinite(n) && n >= 0 ? n : DEFAULT_MAX_BYTES;
  }
  fs.writeFileSync(configPath(k), `${JSON.stringify(cfg, null, 2)}\n`, 'utf-8');
  cache.delete(k.paths.dataDir);
  resolved.delete(k.paths.dataDir);
  return readThumbsSettings(k);
}

export function thumbsStats(dir: string): ThumbsStats {
  let files = 0;
  let bytes = 0;
  const walk = (d: string): void => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(d, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries) {
      const abs = path.join(d, e.name);
      if (e.isDirectory()) {
        walk(abs);
      } else if (e.isFile()) {
        try {
          bytes += fs.statSync(abs).size;
          files += 1;
        } catch {
          /* 正在被替换的文件，跳过 */
        }
      }
    }
  };
  walk(dir);
  return { files, bytes };
}

/** 清空缓存目录（递归删除子目录文件，只保留根目录结构）。 */
export function clearThumbs(dir: string): ThumbsStats {
  const freed: ThumbsStats = { files: 0, bytes: 0 };
  const walk = (d: string): void => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(d, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries) {
      const abs = path.join(d, e.name);
      if (e.isDirectory()) {
        walk(abs);
      } else if (e.isFile()) {
        try {
          const size = fs.statSync(abs).size;
          fs.rmSync(abs, { force: true });
          freed.files += 1;
          freed.bytes += size;
        } catch {
          /* 占用中，下次再清 */
        }
      }
    }
  };
  walk(dir);
  return freed;
}

let evicting = false;
let lastEvict = 0;

/**
 * 异步递归列出目录下所有文件（含 size/mtime）。
 * 预热后缓存可能有几万个文件且位于 SMB 目录，不能用同步 readdir/stat 把 Node 卡住。
 */
async function listThumbFilesAsync(
  dir: string,
): Promise<Array<{ abs: string; size: number; mtime: number }>> {
  const out: Array<{ abs: string; size: number; mtime: number }> = [];
  const CONCURRENCY = 32;
  const statBatch = async (files: string[]): Promise<void> => {
    for (let i = 0; i < files.length; i += CONCURRENCY) {
      const batch = files.slice(i, i + CONCURRENCY);
      const got = await Promise.all(
        batch.map(async (abs) => {
          try {
            const st = await fsp.stat(abs);
            return st.isFile() ? { abs, size: st.size, mtime: st.mtimeMs } : null;
          } catch {
            return null;
          }
        }),
      );
      for (const g of got) if (g) out.push(g);
    }
  };
  const walk = async (d: string): Promise<void> => {
    let entries: fs.Dirent[];
    try {
      entries = await fsp.readdir(d, { withFileTypes: true });
    } catch {
      return;
    }
    const files: string[] = [];
    const dirs: string[] = [];
    for (const e of entries) {
      if (e.isDirectory()) dirs.push(path.join(d, e.name));
      else if (e.isFile()) files.push(path.join(d, e.name));
    }
    await statBatch(files);
    for (const sub of dirs) await walk(sub);
  };
  await walk(dir);
  return out;
}

/**
 * 配额淘汰：超了就从最旧的删到配额的 90%。
 *
 * 节流 5 分钟、失败不冒泡 —— 这是后台保洁，不该影响缩略图响应。
 * 用 mtime 当 LRU 依据：命中缓存时会 `utimes` 刷新（见 thumb.ts），
 * 所以「最近打开过的相册」不会被淘汰掉。递归处理伪分层目录。
 */
export function scheduleEvict(k: KernelApi, settings: ThumbsSettings): void {
  if (settings.maxBytes <= 0) return;
  const now = Date.now();
  if (evicting || now - lastEvict < 5 * 60_000) return;
  lastEvict = now;
  evicting = true;
  void (async () => {
    try {
      const entries = await listThumbFilesAsync(settings.dir);
      const bytes = entries.reduce((sum, e) => sum + e.size, 0);
      if (bytes <= settings.maxBytes) return;
      const target = Math.floor(settings.maxBytes * 0.9);
      entries.sort((a, b) => a.mtime - b.mtime);
      let total = bytes;
      let removed = 0;
      for (const e of entries) {
        if (total <= target) break;
        try {
          await fsp.rm(e.abs, { force: true });
          total -= e.size;
          removed += 1;
        } catch {
          /* 正在读的文件跳过 */
        }
      }
      k.log.info(
        { dir: settings.dir, freedMB: Math.round((bytes - total) / 1048576), removed },
        'thumbs cache evicted',
      );
    } catch (err) {
      k.log.warn({ err: String((err as Error)?.message || err) }, 'thumbs cache evict failed');
    } finally {
      evicting = false;
    }
  })();
}

export function badRequest(message: string): Error & { statusCode?: number } {
  const err = new Error(message) as Error & { statusCode?: number };
  err.statusCode = 400;
  return err;
}
