import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import { sql } from 'kysely';
import { proxyFetch } from '../../../kernel/proxy-fetch';
import type { KernelApi } from '../../../kernel/types';
import { actorKey } from './jp-actor';
import { avatarDirOf } from './actor-avatars';

/**
 * GFriends 头像仓库（成年日本演员头像合集，10 万张）作为第三个头像来源。
 *
 * 前两级都盖不住日本演员：NFO 里经常没有 `<actor><thumb>`，TMDB 对这类片基本
 * 没有条目。GFriends 直接按**名字**索引，同一份 `Filetree.json` 就能把库里
 * 一大半空头像补上（实测 715 个空头像里精确命中 181 个）。
 *
 * 数据形态（`Filetree.json`，约 6.2 MB）：
 *   Content[分组][显示名.jpg] = "真实文件名.jpg?t=<版本时间戳>"
 *
 * 同一个显示名可能在多个分组里指向同一张图的多个版本（`?t=` 越大越新），
 * 也可能一条 `.jpg` 一条 `AI-Fix-` 前缀（AI 放大版）。
 *
 * 规则（与项目其它补源一致，**宁缺不错**）：
 *  - 只按 `actorKey` 归一化后**精确**匹配，不做包含匹配 —— 实测
 *    「Jamie Landau → Ami」这种错脸就是这么来的；
 *  - 一个名字落到**多个不同的人**（文件名去 AI-Fix 前缀后不同）时放弃；
 *  - 只补**空**头像，已有的（NFO / TMDB / 用户手选）一律不动；
 *  - 已经是 GFriends 地址的，只在 `?t=` 变新时更新，并清掉旧缓存记录，
 *    让 `video.actor.avatarCache` 重新落盘。
 */

const BASE = 'https://raw.githubusercontent.com/gfriends/gfriends/master/';
const TREE_URL = `${BASE}Filetree.json`;

/** 本地缓存目录（与头像文件同级，便于一起备份） */
const CACHE_SUBDIR = 'gfriends';
const TREE_CACHE = 'Filetree.json';
const META_CACHE = 'filetree.meta.json';

/** 树缓存多久内直接复用（一天一跑，24h 内不必再问一次 Content-Length） */
const TREE_TTL_MS = 20 * 3600 * 1000;
const HEAD_TIMEOUT_MS = 15_000;
const TREE_TIMEOUT_MS = 180_000;

const UA = 'Mozilla/5.0 (compatible; ColaNasOs/1.0)';

interface GfriendsMeta {
  size: number;
  at: number;
  total: number;
}

export interface GfriendsHit {
  /** 仓库一级目录（厂牌 / 系列） */
  group: string;
  /** 实际文件名，可能带 `AI-Fix-` 前缀 */
  file: string;
  /** 版本时间戳（`?t=`），空串表示没有 */
  t: string;
}

export interface GfriendsStats {
  /** 需要处理的演员数（空头像 + 已是 GFriends 来源的） */
  scanned: number;
  /** 树上精确命中的人数 */
  matched: number;
  /** 真正写进 `thumb_path` 的（新增 + 版本更新） */
  updated: number;
  /** 命中但已是最新版本，没动 */
  unchanged: number;
  /** 树没拉下来（网络不通 / 429），本轮跳过 */
  offline: boolean;
}

function cacheDirOf(k: KernelApi): string {
  return path.join(avatarDirOf(k), CACHE_SUBDIR);
}

function nowSec(): number {
  return Math.floor(Date.now() / 1000);
}

function stripAiFix(file: string): string {
  return file.replace(/^AI-Fix-/i, '');
}

function dropExt(file: string): string {
  return file.replace(/\.(jpe?g|png|webp|gif|avif)$/i, '');
}

function readMeta(file: string): GfriendsMeta | null {
  try {
    const meta = JSON.parse(fs.readFileSync(file, 'utf-8')) as GfriendsMeta;
    if (!meta || !Number.isFinite(meta.size)) return null;
    return meta;
  } catch {
    return null;
  }
}

async function headSize(url: string): Promise<number | null> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), HEAD_TIMEOUT_MS);
  try {
    // 不带压缩协商：要的是**原始**长度，用来和缓存文件比对
    const res = await proxyFetch(url, {
      method: 'HEAD',
      signal: controller.signal,
      headers: { 'user-agent': UA, 'accept-encoding': 'identity' },
    });
    if (!res.ok) return null;
    const len = Number(res.headers.get('content-length') ?? 0);
    return Number.isFinite(len) && len > 0 ? len : null;
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 拿仓库文件树（优先本地缓存）。
 *
 * 三步：缓存还新 → 直接用；否则 HEAD 比长度，一样也直接用（GitHub 每次重建
 * 都会改长度）；不一样才整份重下。拉不到且本地有旧副本时用旧的 —— 头像补源
 * 不该因为一次网络抖动就整轮失败。
 */
async function loadTree(
  k: KernelApi,
  opts: { force?: boolean } = {},
): Promise<{ json: string; total: number; fromCache: boolean } | null> {
  const dir = cacheDirOf(k);
  const treeFile = path.join(dir, TREE_CACHE);
  const metaFile = path.join(dir, META_CACHE);
  const meta = readMeta(metaFile);
  const hasCache = fs.existsSync(treeFile) && (meta?.size ?? 0) > 0;

  if (hasCache && !opts.force && Date.now() - Number(meta?.at ?? 0) < TREE_TTL_MS) {
    try {
      const json = await fsp.readFile(treeFile, 'utf-8');
      return { json, total: Number(meta?.total ?? 0), fromCache: true };
    } catch {
      // 读不出来就当没有，走下面重新下载
    }
  }

  if (hasCache && !opts.force) {
    const size = await headSize(TREE_URL);
    if (size !== null && size === Number(meta?.size)) {
      await fsp
        .writeFile(metaFile, JSON.stringify({ ...meta, at: Date.now() }), 'utf-8')
        .catch(() => undefined);
      const json = await fsp.readFile(treeFile, 'utf-8').catch(() => '');
      if (json) return { json, total: Number(meta?.total ?? 0), fromCache: true };
    }
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), TREE_TIMEOUT_MS);
  try {
    const res = await proxyFetch(TREE_URL, {
      signal: controller.signal,
      headers: { 'user-agent': UA, 'accept-encoding': 'identity' },
    });
    if (!res.ok) throw new Error(`http ${res.status}`);
    const json = await res.text();
    if (!json.trim()) throw new Error('empty');
    const parsed = JSON.parse(json) as { Information?: { TotalNum?: number } };
    const total = Number(parsed?.Information?.TotalNum ?? 0);
    await fsp.mkdir(dir, { recursive: true });
    const tmp = `${treeFile}.${process.pid}.part`;
    await fsp.writeFile(tmp, json, 'utf-8');
    await fsp.rename(tmp, treeFile);
    await fsp
      .writeFile(
        metaFile,
        JSON.stringify({
          size: Buffer.byteLength(json),
          at: Date.now(),
          total,
        } satisfies GfriendsMeta),
        'utf-8',
      )
      .catch(() => undefined);
    k.log.info({ bytes: Buffer.byteLength(json), total }, 'gfriends filetree downloaded');
    return { json, total, fromCache: false };
  } catch (err) {
    k.log.warn(
      { err: String((err as Error)?.message || err) },
      'gfriends filetree download failed',
    );
    if (!hasCache) return null;
    const json = await fsp.readFile(treeFile, 'utf-8').catch(() => '');
    return json ? { json, total: Number(meta?.total ?? 0), fromCache: true } : null;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 从文件树里挑出「我们关心的名字」的候选。
 *
 * 只保留命中项（10 万条里通常只有几百条），内存占用跟库大小成正比而不是跟
 * 仓库大小成正比。
 */
export function collectGfriendsHits(json: string, want: Set<string>): Map<string, GfriendsHit[]> {
  const out = new Map<string, GfriendsHit[]>();
  if (want.size === 0) return out;
  // 调用方传进来的可能是原始名字：这里统一归一化一次（actorKey 幂等）
  const keys = new Set<string>();
  for (const name of want) {
    const key = actorKey(name);
    if (key) keys.add(key);
  }
  if (keys.size === 0) return out;
  const tree = JSON.parse(json) as { Content?: Record<string, Record<string, string>> };
  const content = tree?.Content;
  if (!content) return out;
  for (const [group, items] of Object.entries(content)) {
    if (!items) continue;
    for (const [display, value] of Object.entries(items)) {
      const key = actorKey(dropExt(display));
      if (!key || !keys.has(key)) continue;
      const [file, query = ''] = String(value ?? '').split('?');
      if (!file) continue;
      const t = /(?:^|&)t=(\d+)/.exec(query)?.[1] ?? '';
      const list = out.get(key) ?? [];
      list.push({ group, file, t });
      out.set(key, list);
    }
  }
  return out;
}

/**
 * 多位候选里定一张。
 *
 * ① 文件名（去 AI-Fix 前缀、去扩展名）归一化后等于演员名的优先 —— 这是
 *    「改名过的人」（深田結梨 / 浅田結梨）唯一能区分的信号；
 * ② 剩下多于一个人就放弃（宁缺不错）；
 * ③ 原图优先于 AI 放大版，同款取 `?t=` 最新的。
 */
export function pickGfriendsHit(hits: GfriendsHit[], name: string): GfriendsHit | null {
  if (!hits || hits.length === 0) return null;
  const want = actorKey(name);
  const byBase = new Map<string, GfriendsHit[]>();
  for (const hit of hits) {
    const base = dropExt(stripAiFix(hit.file));
    if (!base) continue;
    const arr = byBase.get(base) ?? [];
    arr.push(hit);
    byBase.set(base, arr);
  }
  if (byBase.size === 0) return null;

  let pool: GfriendsHit[] | null = null;
  for (const [base, arr] of byBase) {
    if (actorKey(base) === want) {
      pool = arr;
      break;
    }
  }
  if (!pool) {
    if (byBase.size > 1) return null;
    pool = byBase.values().next().value ?? null;
  }
  if (!pool || pool.length === 0) return null;

  const plain = pool.filter((h) => !/^AI-Fix-/i.test(h.file));
  const from = plain.length > 0 ? plain : pool;
  return from.reduce((a, b) => (Number(b.t || 0) > Number(a.t || 0) ? b : a));
}

export function gfriendsUrlOf(hit: GfriendsHit): string {
  const dir = `${BASE}Content/${encodeURIComponent(hit.group)}/`;
  return `${dir}${encodeURIComponent(hit.file)}${hit.t ? `?t=${hit.t}` : ''}`;
}

export interface FillGfriendsOptions {
  /** 忽略 20h 缓存窗口，强制比对远端文件树 */
  force?: boolean;
  onProgress?: (done: number, total: number) => void;
}

/**
 * 用 GFriends 补演员头像来源地址（只写 `thumb_path`，不下载图片）。
 *
 * 图片落盘交给 `cacheActorAvatars`：两件事分开，才好在「只有名字变了」和
 * 「图换了」两种情况里各自收敛。
 */
export async function fillActorThumbsFromGfriends(
  k: KernelApi,
  opts: FillGfriendsOptions = {},
): Promise<GfriendsStats> {
  const rows = (
    await sql<{ id: string; name: string; thumb_path: string | null }>`
      select id, name, thumb_path
        from jp_actors
       where coalesce(thumb_path, '') = ''
          or thumb_path like ${`${BASE}%`}
    `.execute(k.db)
  ).rows;

  const stats: GfriendsStats = {
    scanned: rows.length,
    matched: 0,
    updated: 0,
    unchanged: 0,
    offline: false,
  };
  if (rows.length === 0) return stats;

  const want = new Set<string>();
  for (const row of rows) {
    const key = actorKey(String(row.name ?? ''));
    if (key) want.add(key);
  }

  const tree = await loadTree(k, { force: opts.force });
  if (!tree) {
    stats.offline = true;
    return stats;
  }

  const hits = collectGfriendsHits(tree.json, want);
  let done = 0;
  for (const row of rows) {
    const key = actorKey(String(row.name ?? ''));
    const candidates = hits.get(key) ?? [];
    const hit = pickGfriendsHit(candidates, String(row.name ?? ''));
    if (hit) {
      stats.matched += 1;
      const url = gfriendsUrlOf(hit);
      const old = String(row.thumb_path ?? '').trim();
      if (old === url) {
        stats.unchanged += 1;
      } else {
        // 来源变了（原来是空的，或 GFriends 那边换了图 / 换了版本）：
        // 旧文件记录的地址过期，清掉让下载任务重新落一张
        if (old) {
          await sql`
            update jp_actors
               set thumb_path = ${url}, avatar_file = null, avatar_src = null,
                   avatar_at = null, avatar_err = null, updated_at = ${nowSec()}
             where id = ${row.id}
          `.execute(k.db);
        } else {
          await sql`
            update jp_actors
               set thumb_path = ${url}, updated_at = ${nowSec()}
             where id = ${row.id}
          `.execute(k.db);
        }
        stats.updated += 1;
      }
    }
    done += 1;
    if (done % 20 === 0 || done === rows.length) opts.onProgress?.(done, rows.length);
  }

  k.log.info(
    {
      scanned: stats.scanned,
      matched: stats.matched,
      updated: stats.updated,
      unchanged: stats.unchanged,
      total: tree.total,
      cache: tree.fromCache,
    },
    'video.actor.gfriendsThumbs',
  );
  return stats;
}
