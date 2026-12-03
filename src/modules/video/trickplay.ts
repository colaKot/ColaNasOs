import crypto from 'node:crypto';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';
import { sql } from 'kysely';
import type { KernelApi } from '../../../kernel/types';
import { filesRoot, resolveAnyPath } from '../files/fs-root';
import { setTrickplayCacheDir, trickplayConf, trickplayRoot } from './routes/settings';
import { isOfflinePath, offlineSmbPrefixes } from './sources';

/**
 * 进度条缩略图预览（Trickplay）的生成与缓存。
 *
 * 产物（免数据库迁移，文件即状态）：
 *   `<dataDir>/trickplay/<libraryId>/<key>/index.json + s000.webp …`
 *
 * `key` 由「相对路径 + size + mtime + 抽帧规格」算出：片源一变 key 就变，
 * 旧目录自然失效，不需要在 `video_items` 上加列或跑迁移。
 * 生成过程写 `<key>.tmp/`，全部 sprite 成功、index.json 原子落盘后才整目录
 * rename —— 任何时刻都不会把半成品暴露给播放页。
 */

/** 抽帧间隔（秒）：与客户端按时间定位单元格一一对应 */
export const TRICKPLAY_INTERVAL_SEC = 10;
/**
 * 单帧宽（高按片源比例）。
 *
 * 客户端预览卡手机 264 / 桌面 168 逻辑像素，手机 DPR 3 时物理宽度接近 800：
 * 160 宽的格子等于被放大 5 倍，看着就是一团糊。320 是这一档的性价比拐点
 * （Jellyfin 同档）：桌面端变成下采样、手机端放大 2.5 倍；雪碧图 3200×1800，
 * 单张 webp 约 300~600KB，解码约 23MB。
 */
export const TRICKPLAY_CELL_W = 320;
export const TRICKPLAY_COLS = 10;
export const TRICKPLAY_ROWS = 10;
/**
 * 太短的片子拖动范围小，预览意义不大，也省掉大量 ffmpeg 启动。
 *
 * 2026-12-03 从 60 秒抬到 10 分钟：杂项库（other / down）里 4000 多部一分钟上下的
 * 短片本来不会有人去拖进度条，却要按「一部一次」的速度排在队里 —— 光它们就要几十小时。
 */
export const TRICKPLAY_MIN_DURATION_MS = 10 * 60_000;
const TRICKPLAY_VERSION = 1;

/** 单张雪碧图覆盖的时长：间隔 × 100 格 */
export function trickplaySpanSec(intervalSec: number): number {
  return Math.max(1, Math.round(intervalSec)) * TRICKPLAY_COLS * TRICKPLAY_ROWS;
}

/**
 * 抽帧间隔按片长分档。
 *
 * 固定 10 秒对长片是灾难：2 小时片子要抽 720 多张、7~8 张雪碧图，
 * 生成 CPU 与磁盘都被吃掉，而进度条上根本分辨不出 10 秒和 30 秒的差别。
 *
 * 2026-12-03 再往上抬了一档（25→40 / 30→60）：抽帧是逐帧 seek 的，
 * 帧数直接等于耗时；2 小时片从 241 帧降到 121 帧（3 张 → 2 张），
 * 拖 2 小时的片子每 60 秒一格仍然够用。短片（≤60 分钟）保持原样。
 */
export function trickplayIntervalSec(durationMs: number): number {
  const minutes = Math.max(0, Number(durationMs) || 0) / 60_000;
  if (minutes > 90) return 60;
  if (minutes > 60) return 40;
  if (minutes > 30) return 20;
  return TRICKPLAY_INTERVAL_SEC;
}

export interface TrickplayIndex {
  v: number;
  libraryId: string;
  intervalMs: number;
  cellW: number;
  cellH: number;
  cols: number;
  rows: number;
  count: number;
  sprites: number;
  ext: 'webp' | 'jpg';
  durationMs: number;
  /** 源文件名（不含目录）：影片移动后目录变、文件名不变，配合时长做复用匹配 */
  name?: string;
}

export interface TrickplayItemRow {
  id: string;
  rel_path: string;
  size: number | null;
  mtime: number | null;
  duration: number | null;
  media_type?: string | null;
  /** 分辨率：用于自动判断该走 CPU 还是 GPU（4K/2K 走 GPU） */
  width?: number | null;
  height?: number | null;
  /** 视频编码（hevc / h264 / av1…）：HEVC/AV1 软解重，1080p 也走 GPU */
  video_codec?: string | null;
}

/** 源文件名（不含目录，统一正斜杠），作为复用匹配的第一要素 */
function baseNameOf(relPath?: string | null): string {
  return path.basename(String(relPath || '').replace(/\\/g, '/'));
}

/**
 * HEVC / AV1 / VP9 软解很重（尤其 10bit HDR），1080p 也建议走 GPU；
 * H.264 1080p 反而 CPU 只解 I 帧最快（约 0.2s），保持 CPU。
 */
function isHeavyCodec(codec?: string | null): boolean {
  return /hevc|h\.?265|av1|vp9/.test(String(codec || '').toLowerCase());
}

/**
 * 缓存 key：**文件名 + 时长（秒）+ 抽帧规格**，不含目录、不含 size/mtime。
 *  - 移动 / 改名目录 → 文件名不变、时长不变 → key 不变，直接命中
 *  - 压缩 / 重编码 → 文件名不变、时长基本不变 → key 不变，同样命中
 *  - 改文件名 / 剪辑改时长 → key 变，重新生成（这本来就该当新片处理）
 *  - 同时长但不同名 → key 不同，不会误匹配
 */
export function trickplayKey(row: {
  rel_path?: string | null;
  duration?: number | null;
}): string {
  const name = baseNameOf(row.rel_path);
  const durSec = Math.round((Number(row.duration) || 0) / 1000);
  return crypto
    .createHash('sha1')
    .update(
      `${name}|${durSec}|` +
        `${TRICKPLAY_INTERVAL_SEC}|${TRICKPLAY_CELL_W}|${TRICKPLAY_COLS}x${TRICKPLAY_ROWS}|v${TRICKPLAY_VERSION}`,
    )
    .digest('hex')
    .slice(0, 32);
}

/**
 * 历史版本用过的 key：仅用于升级时把旧缓存目录**原地 rename** 到新 key，避免重跑。
 * 两代都要兼容——最早是「完整路径 + size + mtime」，中间一版是「size + mtime」。
 */
export function legacyTrickplayKeys(row: {
  rel_path?: string | null;
  size?: number | null;
  mtime?: number | null;
}): string[] {
  const rel = String(row.rel_path || '').replace(/\\/g, '/');
  const spec = `${TRICKPLAY_INTERVAL_SEC}|${TRICKPLAY_CELL_W}|${TRICKPLAY_COLS}x${TRICKPLAY_ROWS}|v${TRICKPLAY_VERSION}`;
  const hash = (s: string): string => crypto.createHash('sha1').update(s).digest('hex').slice(0, 32);
  return [
    hash(`${rel}|${Number(row.size) || 0}|${Math.floor(Number(row.mtime) || 0)}|${spec}`),
    hash(`${Number(row.size) || 0}|${Math.floor(Number(row.mtime) || 0)}|${spec}`),
  ];
}

export function trickplayDir(k: KernelApi, libraryId: string, key: string): string {
  return path.join(trickplayRoot(k), libraryId, key);
}

export function readTrickplayIndex(dir: string): TrickplayIndex | null {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(dir, 'index.json'), 'utf-8')) as TrickplayIndex;
    if (!raw || raw.v !== TRICKPLAY_VERSION) return null;
    if (!raw.sprites || !raw.count || !raw.cellW || !raw.cellH) return null;
    return raw;
  } catch {
    return null;
  }
}

/** 删掉某个库已不再引用的目录（片源替换 / 删除后的孤儿缓存） */
export async function purgeLibraryTrickplay(
  k: KernelApi,
  libraryId: string,
  keepKeys: Set<string>,
): Promise<void> {
  const root = path.join(trickplayRoot(k), libraryId);
  let names: string[];
  try {
    names = await fsp.readdir(root);
  } catch {
    return;
  }
  for (const name of names) {
    if (keepKeys.has(name)) continue;
    await fsp.rm(path.join(root, name), { recursive: true, force: true }).catch(() => undefined);
  }
}

/** 库被删除时整目录清掉（尽力而为，失败不影响删除流程） */
export async function removeLibraryTrickplay(k: KernelApi, libraryId: string): Promise<void> {
  await fsp
    .rm(path.join(trickplayRoot(k), libraryId), { recursive: true, force: true })
    .catch(() => undefined);
}

/**
 * 迁移目标解析：实际缓存根固定是 `<所选目录>/trickplay`。
 * 与当前根相同 / 互相包含时报错，避免自己搬给自己。
 */
export function resolveTrickplayRelocateTarget(
  k: KernelApi,
  to: string,
): { from: string; parent: string; target: string } {
  const from = trickplayRoot(k);
  const parent = path.resolve(to);
  const target = path.join(parent, 'trickplay');
  const norm = (p: string): string => path.resolve(p).toLowerCase();
  if (norm(target) === norm(from)) throw new Error('trickplay cache dir unchanged');
  const inside = (child: string, base: string): boolean => {
    const rel = path.relative(base, child);
    return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
  };
  if (inside(target, from) || inside(from, target)) {
    throw new Error('trickplay cache dir overlaps');
  }
  return { from, parent, target };
}

async function treeBytes(p: string): Promise<number> {
  const st = await fsp.stat(p);
  if (!st.isDirectory()) return st.size;
  let sum = 0;
  for (const name of await fsp.readdir(p)) sum += await treeBytes(path.join(p, name));
  return sum;
}

/** 跨盘复制（`rename` 报 EXDEV 时）：逐文件上报字节数，供迁移进度条使用 */
async function copyTreeMoving(
  src: string,
  dst: string,
  report: (bytes: number) => void,
): Promise<void> {
  const st = await fsp.stat(src);
  if (st.isDirectory()) {
    await fsp.mkdir(dst, { recursive: true });
    for (const name of await fsp.readdir(src)) {
      await copyTreeMoving(path.join(src, name), path.join(dst, name), report);
    }
    await fsp.rm(src, { recursive: true, force: true }).catch(() => undefined);
    return;
  }
  await pipeline(fs.createReadStream(src), fs.createWriteStream(dst));
  report(st.size);
  await fsp.rm(src, { force: true });
}

async function moveEntry(
  src: string,
  dst: string,
  report: (bytes: number) => void,
): Promise<void> {
  const size = await treeBytes(src);
  try {
    await fsp.rename(src, dst);
    report(size);
    return;
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== 'EXDEV') throw err;
  }
  await copyTreeMoving(src, dst, report);
}

/**
 * 迁移缓存目录：把当前根下的每个库目录搬到 `<to>/trickplay`，全部成功后写回配置。
 * 进度按字节上报（doneBytes / totalBytes）；迁移期间读取仍走旧根，切换是原子的。
 */
export async function relocateTrickplayCache(
  k: KernelApi,
  to: string,
  onProgress?: (doneBytes: number, totalBytes: number) => void,
): Promise<{ from: string; to: string; moved: number; bytes: number }> {
  const { from, parent, target } = resolveTrickplayRelocateTarget(k, to);
  await fsp.mkdir(target, { recursive: true });

  let names: string[] = [];
  try {
    names = await fsp.readdir(from);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== 'ENOENT') throw err;
  }
  let total = 0;
  for (const name of names) total += await treeBytes(path.join(from, name));

  let done = 0;
  onProgress?.(0, total);
  for (const name of names) {
    const src = path.join(from, name);
    const dst = path.join(target, name);
    // 目标里已有同名库目录（上次迁移残留）：整目录覆盖，缓存不存在合并语义
    await fsp.rm(dst, { recursive: true, force: true }).catch(() => undefined);
    await moveEntry(src, dst, (bytes) => {
      done += bytes;
      onProgress?.(done, total);
    });
  }

  await setTrickplayCacheDir(k, parent);
  await fsp.rm(from, { recursive: true, force: true }).catch(() => undefined);
  onProgress?.(total, total);
  return { from, to: target, moved: names.length, bytes: total };
}

async function generateOne(
  k: KernelApi,
  row: TrickplayItemRow,
  libraryId: string,
  dir: string,
  hwaccel: boolean | undefined,
): Promise<boolean> {
  const abs = resolveAnyPath(filesRoot(), row.rel_path);
  await fsp.access(abs);
  const durationMs = Math.max(0, Number(row.duration) || 0);
  const durationSec = durationMs / 1000;
  // 长片拉大间隔：2 小时片 720 张 → 240 张（见 trickplayIntervalSec）
  const intervalSec = trickplayIntervalSec(durationMs);
  const spanSec = trickplaySpanSec(intervalSec);
  const frames = Math.floor(durationSec / intervalSec) + 1;
  const tiles = Math.max(1, Math.ceil(frames / (TRICKPLAY_COLS * TRICKPLAY_ROWS)));

  const tmp = `${dir}.tmp`;
  await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
  await fsp.mkdir(tmp, { recursive: true });

  let sprites = 0;
  let cellW = TRICKPLAY_CELL_W;
  let cellH = Math.round((TRICKPLAY_CELL_W * 9) / 16);
  let ext: 'webp' | 'jpg' = 'webp';
  try {
    for (let n = 0; n < tiles; n += 1) {
      // 本张雪碧图实际要抽几帧（最后一张可能不满 100）：sidecar 按它逐帧 seek，
      // 只解这几个关键帧，不用把整段的关键帧都过一遍
      const firstFrame = n * TRICKPLAY_COLS * TRICKPLAY_ROWS;
      const spriteFrames = Math.max(
        1,
        Math.min(TRICKPLAY_COLS * TRICKPLAY_ROWS, frames - firstFrame),
      );
      const res = await k.media.trickplayTile(
        abs,
        path.join(tmp, `s${String(n).padStart(3, '0')}`),
        {
          startSec: n * spanSec,
          spanSec,
          stepSec: intervalSec,
          frames: spriteFrames,
          thumbW: TRICKPLAY_CELL_W,
          cols: TRICKPLAY_COLS,
          rows: TRICKPLAY_ROWS,
          hwaccel,
        },
      );
      if (n === 0) {
        cellW = res.cellW > 0 ? res.cellW : TRICKPLAY_CELL_W;
        cellH = res.cellH > 0 ? res.cellH : cellH;
        ext = res.ext === 'jpg' ? 'jpg' : 'webp';
      }
      sprites = n + 1;
    }

    const index: TrickplayIndex = {
      v: TRICKPLAY_VERSION,
      libraryId,
      name: baseNameOf(row.rel_path),
      intervalMs: intervalSec * 1000,
      cellW,
      cellH,
      cols: TRICKPLAY_COLS,
      rows: TRICKPLAY_ROWS,
      count: Math.min(frames, sprites * TRICKPLAY_COLS * TRICKPLAY_ROWS),
      sprites,
      ext,
      durationMs,
    };
    const tmpIndex = path.join(tmp, 'index.json.tmp');
    await fsp.writeFile(tmpIndex, JSON.stringify(index));
    await fsp.rename(tmpIndex, path.join(tmp, 'index.json'));
    await fsp.rm(dir, { recursive: true, force: true }).catch(() => undefined);
    await fsp.rename(tmp, dir);
    return true;
  } catch (err) {
    await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
    throw err;
  }
}

/** 复用候选：库内已有缓存的时长 -> 目录 + 单元格宽高 + 源文件名 */
export type ReuseEntry = { dir: string; cellW: number; cellH: number; name: string };

/**
 * 把历史版本的缓存目录**原地 rename** 到新 key（文件名+时长），并补上 name 指纹。
 * 同盘 rename 是毫秒级，不重新生成；幂等——新 key 已存在就跳过。
 * 兼容两代旧 key（含完整路径 / 仅 size+mtime），升级时都能平滑接上。
 */
export function migrateLegacyCache(
  k: KernelApi,
  libraryId: string,
  row: TrickplayItemRow,
  newKey: string,
): void {
  const newDir = trickplayDir(k, libraryId, newKey);
  if (fs.existsSync(path.join(newDir, 'index.json'))) return;
  const name = baseNameOf(row.rel_path);
  for (const legacy of legacyTrickplayKeys(row)) {
    if (legacy === newKey) continue;
    const oldDir = trickplayDir(k, libraryId, legacy);
    if (!fs.existsSync(path.join(oldDir, 'index.json'))) continue;
    // 规格不同（老缓存单帧宽不是当前值）就不要搬：搬过来等于「清晰度没变」
    const oldIdx = readTrickplayIndex(oldDir);
    if (!oldIdx || oldIdx.cellW !== TRICKPLAY_CELL_W) continue;
    try {
      fs.renameSync(oldDir, newDir);
    } catch {
      continue; // 跨盘 / 占用：试下一个，实在不行留给后续重新生成
    }
    const idx = readTrickplayIndex(newDir);
    if (idx && idx.name !== name) {
      try {
        fs.writeFileSync(path.join(newDir, 'index.json'), JSON.stringify({ ...idx, name }));
      } catch {
        /* 补指纹失败不影响播放 */
      }
    }
    return;
  }
}

/**
 * 扫描本库已有缓存，按「片长（秒）」建索引，供压缩 / 重编码后兜底复用。
 * 读的是每个缓存目录的 index.json，量级是「库里已生成过的视频数」，一次即可。
 */
export async function buildReuseIndex(libRoot: string): Promise<Map<number, ReuseEntry[]>> {
  const index = new Map<number, ReuseEntry[]>();
  let names: string[] = [];
  try {
    names = await fsp.readdir(libRoot);
  } catch {
    return index;
  }
  for (const name of names) {
    const dir = path.join(libRoot, name);
    const idx = readTrickplayIndex(dir);
    if (idx && idx.durationMs > 0) {
      const sec = Math.round(idx.durationMs / 1000);
      const arr = index.get(sec) ?? [];
      arr.push({
        dir,
        cellW: idx.cellW,
        cellH: idx.cellH,
        name: idx.name || '',
      });
      index.set(sec, arr);
    }
  }
  return index;
}

/** 复制一份缓存目录到新 key：复制而非软链，避免原片删除时被 purge 连带清掉 */
export async function copyTrickplayDir(
  srcDir: string,
  dstDir: string,
  durationMs: number,
): Promise<void> {
  const idx = readTrickplayIndex(srcDir);
  if (!idx) throw new Error('source trickplay index missing');
  const tmp = `${dstDir}.tmp`;
  await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
  await fsp.cp(srcDir, tmp, { recursive: true });
  await fsp.writeFile(path.join(tmp, 'index.json'), JSON.stringify({ ...idx, durationMs }));
  await fsp.rm(dstDir, { recursive: true, force: true }).catch(() => undefined);
  await fsp.rename(tmp, dstDir);
}

/**
 * 按片长（秒级精确）挑一个可复用目录：只在**同一抽帧规格**（单帧宽一致）里挑，
 * 优先宽高比一致（cellH 相同），否则取第一个。
 *
 * 规格不同不能复用：老缓存是 160 宽的低清图，直接搬过来会让「提高清晰度」
 * 这件事看起来完全没生效（2026-12-03）。
 */
export function pickReusableDir(
  index: Map<number, ReuseEntry[]>,
  row: TrickplayItemRow,
  selfDir: string,
): string | null {
  const name = baseNameOf(row.rel_path);
  const sec = Math.round((Number(row.duration) || 0) / 1000);
  // 文件名 + 时长都要对上：同时长不同片不会误匹配
  const cands = (index.get(sec) ?? []).filter(
    (c) => c.dir !== selfDir && c.name === name && c.cellW === TRICKPLAY_CELL_W,
  );
  if (cands.length === 0) return null;
  const myCellH =
    row.width && row.height
      ? Math.round((TRICKPLAY_CELL_W * row.height) / row.width / 2) * 2
      : 0;
  const byRatio = myCellH ? cands.find((c) => c.cellH === myCellH) : undefined;
  return (byRatio ?? cands[0]).dir;
}

/**
 * 为一个库补齐图集：已在缓存的跳过；单片失败只记日志继续，不影响整库。
 * 进度按条目数上报（面板可见 done/total）。
 */
export async function runTrickplayForLibrary(
  k: KernelApi,
  libraryId: string,
  onProgress?: (pct: number, done: number, total: number) => void,
): Promise<{ generated: number; skipped: number; failed: number; reused: number }> {
  const rows = (
    await sql<TrickplayItemRow>`
      select id, rel_path, size, mtime, duration, media_type, width, height, video_codec
        from video_items
       where library_id = ${libraryId}
         and media_type = 'video'
         and coalesce(duration, 0) >= ${TRICKPLAY_MIN_DURATION_MS}
    `.execute(k.db)
  ).rows;
  // 生成顺序：本地盘先、网络盘（UNC / SMB）最后 —— 网络读慢，别让它拖住本地的大批量
  const isNetPath = (p?: string | null) => /^[\\/]{2}/.test(String(p || ''));
  rows.sort((a, b) => (isNetPath(a.rel_path) ? 1 : 0) - (isNetPath(b.rel_path) ? 1 : 0));
  const prefixes = await offlineSmbPrefixes(k.db);
  // 每库读一次：true = 强制 GPU；false / 未设 = 自动（按分辨率，4K/2K 走 GPU）
  const forceGpu = trickplayConf(k).hwaccel;
  // 升级平滑：先把历史缓存原地 rename 到新 key（文件名+时长），不重跑
  for (const row of rows) {
    migrateLegacyCache(k, libraryId, row, trickplayKey(row));
  }
  // 压缩 / 重编码后 key 变了，按「文件名 + 时长」复用旧图
  const reuseIndex = await buildReuseIndex(path.join(trickplayRoot(k), libraryId));
  const valid = new Set<string>();
  let generated = 0;
  let skipped = 0;
  let failed = 0;
  let reused = 0;

  for (let i = 0; i < rows.length; i += 1) {
    const row = rows[i];
    const key = trickplayKey(row);
    valid.add(key);
    const dir = trickplayDir(k, libraryId, key);
    if (isOfflinePath(row.rel_path, prefixes)) {
      skipped += 1;
    } else if (fs.existsSync(path.join(dir, 'index.json'))) {
      skipped += 1;
    } else {
      // 先试「按片长复用」（压缩/重编码后 key 变了，但画面基本不变）
      const pick = pickReusableDir(reuseIndex, row, dir);
      let reusedOk = false;
      if (pick) {
        try {
          await copyTrickplayDir(pick, dir, Number(row.duration) || 0);
          reused += 1;
          reusedOk = true;
        } catch (err) {
          k.log.debug({ err: String(err), item: row.id }, 'trickplay reuse copy failed');
        }
      }
      if (!reusedOk) {
        try {
          // 强制 GPU 优先；HEVC/AV1 软解重也直接 GPU；其余按分辨率（宽高未知交给 sidecar 探测）
          const useGpu = forceGpu
            ? true
            : isHeavyCodec(row.video_codec)
              ? true
              : row.width && row.height
                ? row.width >= 2560 || row.height >= 1440
                : undefined;
          await generateOne(k, row, libraryId, dir, useGpu);
          generated += 1;
        } catch (err) {
          failed += 1;
          k.log.debug({ err: String(err), item: row.id }, 'trickplay generate failed');
        }
      }
    }
    // 进度口径：已完成（已生成 + 已跳过 + 已复用）/ 当前库全部视频数。
    // 失败条目不推进度，收尾时队列层会把 done 对齐到 total（见 TaskQueue.complete）。
    const total = rows.length;
    const finished = generated + skipped + reused;
    onProgress?.(
      total > 0 ? Math.round((finished / total) * 100) : 100,
      finished,
      total,
    );
  }

  await purgeLibraryTrickplay(k, libraryId, valid);
  return { generated, skipped, failed, reused };
}

/**
 * 导入外部生成的缩略图：别的电脑用 `tool/trickplay-local.py` 本地生成好后，
 * 产物放在「库根目录 / trickplay_out/<key>/」。这里按 key 匹配到具体库，
 * 复制进正式缓存并补 libraryId，再把源目录删掉（导入 = 搬走，避免重复）。
 *
 * key 只由「文件名 + 时长 + 抽帧规格」决定，和库无关，所以脚本无需知道 libraryId。
 */
export async function importExternalTrickplay(
  k: KernelApi,
  onlyLibraryId?: string,
): Promise<{ imported: number; skipped: number }> {
  // 逐库任务只扫自己那条库，避免每条任务都把全库 trickplay_out 重扫一遍
  const libs = (
    onlyLibraryId
      ? await sql<{ id: string; root_path: string | null }>`
          select id, root_path from video_libraries where id = ${onlyLibraryId}
        `.execute(k.db)
      : await sql<{ id: string; root_path: string | null }>`
          select id, root_path from video_libraries
        `.execute(k.db)
  ).rows;
  const items = (
    await sql<{ library_id: string; rel_path: string; duration: number | null }>`
      select library_id, rel_path, duration from video_items where media_type = 'video'
    `.execute(k.db)
  ).rows;
  const keyToLib = new Map<string, string>();
  for (const it of items) {
    keyToLib.set(trickplayKey({ rel_path: it.rel_path, duration: it.duration }), it.library_id);
  }

  let imported = 0;
  let skipped = 0;
  const seen = new Set<string>();

  const scanDir = async (dir: string): Promise<void> => {
    let names: string[] = [];
    try {
      names = await fsp.readdir(dir);
    } catch {
      return; // 目录不存在 = 没有外部产物
    }
    for (const name of names) {
      if (!/^[0-9a-f]{32}$/.test(name) || seen.has(name)) continue;
      const src = path.join(dir, name);
      try {
        const st = await fsp.stat(src);
        if (!st.isDirectory()) continue;
      } catch {
        continue;
      }
      const libId = keyToLib.get(name);
      if (!libId) {
        skipped += 1;
        continue;
      }
      const dst = trickplayDir(k, libId, name);
      if (fs.existsSync(path.join(dst, 'index.json'))) {
        seen.add(name);
        skipped += 1;
        continue;
      }
      const tmp = `${dst}.tmp`;
      try {
        await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
        await fsp.cp(src, tmp, { recursive: true });
        const idx = readTrickplayIndex(tmp);
        if (!idx) {
          await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
          skipped += 1;
          continue;
        }
        await fsp.writeFile(
          path.join(tmp, 'index.json'),
          JSON.stringify({ ...idx, libraryId: libId }),
          'utf8',
        );
        await fsp.rm(dst, { recursive: true, force: true }).catch(() => undefined);
        await fsp.rename(tmp, dst);
        await fsp.rm(src, { recursive: true, force: true }).catch(() => undefined);
        seen.add(name);
        imported += 1;
      } catch (err) {
        await fsp.rm(tmp, { recursive: true, force: true }).catch(() => undefined);
        k.log.debug({ err: String(err), dir: src }, 'trickplay import failed');
        skipped += 1;
      }
    }
  };

  for (const lib of libs) {
    const rp = String(lib.root_path || '').trim();
    if (!rp) continue;
    let abs = '';
    try {
      abs = resolveAnyPath(filesRoot(), rp);
    } catch {
      continue;
    }
    await scanDir(path.join(abs, 'trickplay_out'));
  }
  return { imported, skipped };
}
