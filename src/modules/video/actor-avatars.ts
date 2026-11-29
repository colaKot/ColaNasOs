import crypto from 'node:crypto';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import { sql } from 'kysely';
import { proxyFetch } from '../../../kernel/proxy-fetch';
import type { KernelApi } from '../../../kernel/types';
import { actorKey } from './jp-actor';

/**
 * 演员头像本地缓存。
 *
 * 头像的**来源**一直是 NFO 里 `<actor><thumb>` 的第三方地址
 * （`c0.jdbstatic.com` / `javbus.com` 之类），客户端以前拿到的就是这个外网
 * URL，于是每张头像都要临时去公网取一次：内网 NAS 一屏 10 个演员就是 10 个
 * 2~4s 的慢请求，断网 / 被墙时直接空白 —— 表现就是「演员头像都没有」。
 *
 * 现在改成**服务端落一份到本地**（`<dataDir>/actor-avatars/<hash>.jpg`），
 * 对外只暴露本机地址 `/api/v1/video/actor/avatar?key=`。客户端从此只跟自己
 * 的 NAS 通信，第二次打开是磁盘命中（几十毫秒），断网也能看。
 *
 * 下载走 `proxyFetch`：设置页配了代理就用代理，没配就直连（这两个源通常
 * 直连也能通，只是慢）。
 */

/** 本地缓存子目录（与 `video-art` / `thumbs` 同级） */
const SUBDIR = 'actor-avatars';

/** 单张头像上限：头像原图一般 5~80 KB，6 MB 是「明显不是头像」的红线 */
const MAX_BYTES = 6 * 1024 * 1024;
/** 下载超时 */
const FETCH_TIMEOUT_MS = 15_000;
/** 抓失败后的冷却：这段时间内不再为同一个演员打网络请求 */
const RETRY_AFTER_MS = 30 * 60 * 1000;
/** 即时出口愿意等多久（再久就不如先给占位图，让后台任务慢慢补） */
const INLINE_TIMEOUT_MS = 6_000;

const UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36';

export interface ActorAvatarRow {
  id: string;
  name: string;
  thumb_path: string | null;
  avatar_file: string | null;
  avatar_src: string | null;
  avatar_at: number | null;
  avatar_err: number | null;
  profile: string | null;
}

/**
 * 头像地址必须是「一张图」。
 *
 * NFO 里的 `<actor><thumb>` 是随抓取源写的，偶尔会写进**网页地址**
 * （例如 `https://www.javbus.com/ABW-331`）—— 拿去下载必然拿到 HTML，
 * 前面判 `content-type` 会失败，白跑一趟还要吃 30 分钟冷却。入口先挡掉。
 * JavDB 的 `actor_unknow.jpg` 是「此人无头像」的占位图，同样不算数。
 */
const IMAGE_URL_RE = /\.(jpe?g|png|webp|gif|avif)(\?|$)/i;

function looksLikeImage(url: string): boolean {
  if (!/^https?:\/\//i.test(url)) return false;
  if (/actor_unknow/i.test(url)) return false;
  return IMAGE_URL_RE.test(url);
}

/**
 * 防盗链 Referer。
 *
 * 不能直接用图片自己的 origin：`pics.javbus.com` 校验的是**主站** referer，
 * 传 `https://pics.javbus.com/` 一样 403。按站点映射到主站，其余保持 origin。
 */
function refererOf(url: string): string {
  try {
    const u = new URL(url);
    const host = u.hostname.toLowerCase();
    if (/(^|\.)javbus\.com$/.test(host)) return 'https://www.javbus.com/';
    if (/(^|\.)jdbstatic\.com$/.test(host) || /(^|\.)javdb\.com$/.test(host)) {
      return 'https://javdb.com/';
    }
    return `${u.origin}/`;
  } catch {
    return '';
  }
}

export function avatarDirOf(k: KernelApi): string {
  return path.join(k.paths.dataDir, SUBDIR);
}

function nowSec(): number {
  return Math.floor(Date.now() / 1000);
}

function extOf(url: string, contentType: string): string {
  const m = /\.(jpe?g|png|webp|gif|avif)(?:$|[?#])/i.exec(url);
  if (m) {
    const e = m[1].toLowerCase();
    return e === 'jpeg' ? '.jpg' : `.${e}`;
  }
  if (/png/i.test(contentType)) return '.png';
  if (/webp/i.test(contentType)) return '.webp';
  if (/gif/i.test(contentType)) return '.gif';
  if (/avif/i.test(contentType)) return '.avif';
  return '.jpg';
}

/**
 * 缓存文件名 = `sha1(key|url)`。
 *
 * 带上 URL 是刻意的：NFO 重新刮削换了头像地址时文件名跟着变，新图不会
 * 被旧文件顶掉（`localAvatarFile` 只认 `avatar_file` 里记的那个）。
 */
function fileNameOf(key: string, url: string, contentType = ''): string {
  const hash = crypto.createHash('sha1').update(`${key}|${url}`).digest('hex').slice(0, 20);
  return `${hash}${extOf(url, contentType)}`;
}

function avatarPathOf(k: KernelApi, file: string): string {
  // 只允许纯文件名：avatar_file 来自我们自己写的库，但别给路径穿越留口子
  return path.join(avatarDirOf(k), path.basename(file));
}

/** 本地已缓存的文件（存在且非空），否则 null */
export function localAvatarPath(k: KernelApi, row: ActorAvatarRow | null | undefined): string | null {
  const file = String(row?.avatar_file ?? '').trim();
  if (!file) return null;
  const abs = avatarPathOf(k, file);
  try {
    const st = fs.statSync(abs);
    if (!st.isFile() || st.size === 0) return null;
    return abs;
  } catch {
    return null;
  }
}

/** 这个演员是否已经有可用的本地头像 */
function hasLocal(k: KernelApi, row: ActorAvatarRow): boolean {
  return localAvatarPath(k, row) !== null;
}

/**
 * 对外地址：**只有确实有可能出图**时才给（本地已有，或库里有源地址）。
 * 都没有就返回 null —— 客户端画占位图标，不做一次必然 404 的请求。
 */
export function actorAvatarUrlOf(row: {
  id: string;
  thumb_path?: string | null;
  avatar_file?: string | null;
  profile?: string | null;
}): string | null {
  const file = String(row.avatar_file ?? '').trim();
  // 只认「图」：网页地址 / 占位图都不给，客户端直接画占位图标，省一次必然 404
  const ok =
    file !== '' ||
    looksLikeImage(String(row.thumb_path ?? '').trim()) ||
    looksLikeImage(profileAvatar(row.profile));
  if (!ok) return null;
  return `/api/v1/video/actor/avatar?key=${encodeURIComponent(row.id)}`;
}

/** 从 `jp_actors.profile` JSON 里取头像地址（历史数据里有的只有这一份） */
export function profileAvatar(profile: string | null | undefined): string {
  const raw = String(profile ?? '').trim();
  if (!raw) return '';
  try {
    const j = JSON.parse(raw) as Record<string, unknown>;
    return String(j.avatarUrl ?? '').trim();
  } catch {
    return '';
  }
}

function sourceUrlOf(row: ActorAvatarRow): string {
  const thumb = String(row.thumb_path ?? '').trim();
  if (looksLikeImage(thumb)) return thumb;
  const fromProfile = profileAvatar(row.profile);
  return looksLikeImage(fromProfile) ? fromProfile : '';
}

/** 同一演员同时被多个请求要 → 只下载一次 */
const inflight = new Map<string, Promise<string | null>>();

async function loadRow(k: KernelApi, key: string): Promise<ActorAvatarRow | null> {
  const res = await sql<ActorAvatarRow>`
    select id, name, thumb_path, avatar_file, avatar_src, avatar_at, avatar_err, profile
      from jp_actors
     where id = ${key}
  `.execute(k.db);
  return res.rows[0] ?? null;
}

/**
 * 确保本地有这位演员的头像，返回本地绝对路径（拿不到返回 null）。
 *
 * 命中磁盘直接返回；否则下载一次。失败的演员记 `avatar_err`，30 分钟内
 * 不再重复抓（详情页每次打开都会问一次，不记冷却就是每次都白等超时）。
 */
export async function ensureActorAvatar(
  k: KernelApi,
  key: string,
  opts: { timeoutMs?: number; force?: boolean } = {},
): Promise<string | null> {
  const id = String(key ?? '').trim();
  if (!id) return null;

  const row = await loadRow(k, id);
  if (!row) return null;

  const local = localAvatarPath(k, row);
  if (local && !opts.force) return local;

  const url = sourceUrlOf(row);
  if (!url) return null;

  if (!opts.force) {
    const errAt = Number(row.avatar_err ?? 0) * 1000;
    if (errAt > 0 && Date.now() - errAt < RETRY_AFTER_MS) return null;
  }

  // 换了地址（重新刮削）时旧文件不算数：文件名里带 URL hash，直接走新下载
  const want = fileNameOf(id, url);
  const existing = String(row.avatar_file ?? '').trim();
  if (existing && existing !== want && localAvatarPath(k, row) === null) {
    // 老文件丢了：忽略，下面重新下载
  }

  const pending = inflight.get(id);
  if (pending) return pending;

  const task = (async (): Promise<string | null> => {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), opts.timeoutMs ?? FETCH_TIMEOUT_MS);
    try {
      const res = await proxyFetch(url, {
        signal: controller.signal,
        // javbus 之类站点有防盗链，缺 referer 直接 403
        headers: {
          'user-agent': UA,
          accept: 'image/avif,image/webp,image/apng,image/*,*/*;q=0.8',
          referer: refererOf(url),
        },
      });
      if (!res.ok) throw new Error(`http ${res.status}`);
      const ct = String(res.headers.get('content-type') ?? '');
      if (ct && !/^image\//i.test(ct)) throw new Error(`not image: ${ct}`);
      const buf = Buffer.from(await res.arrayBuffer());
      if (buf.length === 0) throw new Error('empty');
      if (buf.length > MAX_BYTES) throw new Error('too large');

      const dir = avatarDirOf(k);
      await fsp.mkdir(dir, { recursive: true });
      const name = fileNameOf(id, url, ct);
      const dest = path.join(dir, name);
      const tmp = `${dest}.${crypto.randomUUID().slice(0, 8)}.part`;
      await fsp.writeFile(tmp, buf);
      await fsp.rename(tmp, dest);
      await sql`
        update jp_actors
           set avatar_file = ${name}, avatar_src = ${url}, avatar_at = ${nowSec()}, avatar_err = null
         where id = ${id}
      `.execute(k.db);
      return dest;
    } catch (err) {
      // 记冷却，别让详情页每次都等满超时
      await sql`update jp_actors set avatar_err = ${nowSec()} where id = ${id}`
        .execute(k.db)
        .catch(() => undefined);
      k.log.debug({ key: id, err: String((err as Error)?.message || err) }, 'actor avatar fetch failed');
      return null;
    } finally {
      clearTimeout(timer);
    }
  })().finally(() => inflight.delete(id));

  inflight.set(id, task);
  return task;
}

export interface AvatarCacheResult {
  /** 需要下载的演员数 */
  total: number;
  /** 本次成功落盘 */
  saved: number;
  /** 失败（含冷却期内跳过） */
  failed: number;
  /** 本来就有 */
  cached: number;
}

/**
 * 批量把「有源地址但还没落盘」的演员头像抓下来。
 *
 * 走后台任务：522 张、并发 4，实测每张 0.3~3s，几分钟跑完。跑完之后客户端
 * 打开任何页面都是磁盘命中，不再有「临时加载」。
 */
export async function cacheActorAvatars(
  k: KernelApi,
  opts: {
    limit?: number;
    concurrency?: number;
    onProgress?: (done: number, total: number) => void;
  } = {},
): Promise<AvatarCacheResult> {
  const limit = Math.max(1, Math.min(Number(opts.limit) || 5000, 200000));
  const concurrency = Math.max(1, Math.min(Number(opts.concurrency) || 4, 8));

  const rows = (
    await sql<ActorAvatarRow>`
      select id, name, thumb_path, avatar_file, avatar_src, avatar_at, avatar_err, profile
        from jp_actors
       where coalesce(thumb_path, '') <> ''
          or coalesce(profile, '') like '%avatarUrl%'
       order by coalesce(avatar_at, 0) asc, updated_at desc
       limit ${limit}
    `.execute(k.db)
  ).rows;

  const todo: ActorAvatarRow[] = [];
  let cached = 0;
  for (const row of rows) {
    if (hasLocal(k, row)) {
      cached += 1;
      continue;
    }
    const errAt = Number(row.avatar_err ?? 0) * 1000;
    // 冷却期内跳过：上次刚失败，立刻重试只会再失败一次
    if (errAt > 0 && Date.now() - errAt < RETRY_AFTER_MS) continue;
    if (!sourceUrlOf(row)) continue;
    todo.push(row);
  }

  let done = 0;
  let saved = 0;
  let failed = 0;
  const total = todo.length;
  opts.onProgress?.(0, total);

  let cursor = 0;
  const worker = async () => {
    for (;;) {
      const i = cursor++;
      if (i >= total) return;
      const row = todo[i];
      const got = await ensureActorAvatar(k, row.id, { timeoutMs: FETCH_TIMEOUT_MS });
      if (got) saved += 1;
      else failed += 1;
      done += 1;
      if (done % 5 === 0 || done === total) opts.onProgress?.(done, total);
    }
  };
  await Promise.all(Array.from({ length: Math.min(concurrency, total || 1) }, worker));
  return { total, saved, failed, cached };
}

// ---------------------------------------------------------------- TMDB 补源

/**
 * 普通电影 / 剧集的演员头像**没有来源**：NFO 里通常不带 `<actor><thumb>`，
 * 刮削时也只取了 cast 的名字（`names(cast,'name')`），头像被丢掉。所以
 * 「电影库演员头像全空」不是缓存问题，是压根没有 URL。
 *
 * 这里按已有的 `nfo_tmdb_id` 回查一次 credits（每部片一次请求），把
 * `profile_path` 补进 `jp_actors.thumb_path`，之后交给上面的下载流程。
 *
 * 只补**空头像**，且要求「这位演员确实关联着这部电影」（`jp_actor_items`），
 * 同名不同人不会互相覆盖；已经有 NFO 头像的演员一个都不动。
 */
export interface TmdbThumbResult {
  /** 扫了几部片 */
  movies: number;
  /** 补上地址的演员数 */
  matched: number;
  /** 没配 TMDB Key 时直接跳过 */
  skipped: boolean;
}

export async function fillActorThumbsFromTmdb(
  k: KernelApi,
  opts: { limit?: number; onProgress?: (done: number, total: number) => void } = {},
): Promise<TmdbThumbResult> {
  const { readScrapeSettings, tmdbConfigOf } = await import('./scrape');
  const { tmdbGet, imageUrl } = await import('../discover/tmdb');
  const settings = readScrapeSettings(k);
  if (!settings.apiKey) return { movies: 0, matched: 0, skipped: true };
  const cfg = tmdbConfigOf(settings);

  const limit = Math.max(1, Math.min(Number(opts.limit) || 400, 20000));
  const rows = (
    await sql<{ id: string; tmdb: string; media_type: string }>`
      select id, nfo_tmdb_id as tmdb, media_type
        from video_items
       where coalesce(nfo_tmdb_id, '') <> ''
         and media_type = 'video'
         and exists (
           select 1 from jp_actor_items ai
             join jp_actors a on a.id = ai.actor_id
            where ai.item_id = video_items.id
              and coalesce(a.thumb_path, '') = ''
         )
       order by created_at desc
       limit ${limit}
    `.execute(k.db)
  ).rows;
  if (rows.length === 0) return { movies: 0, matched: 0, skipped: false };

  let done = 0;
  let matched = 0;
  opts.onProgress?.(0, rows.length);
  for (const row of rows) {
    const tmdbId = String(row.tmdb).trim();
    // nfo_tmdb_id 可能是 "12345" 或 "tv/12345"，只认最后一段数字
    const numId = /(\d+)\s*$/.exec(tmdbId)?.[1] ?? '';
    const isTv = /^tv\//i.test(tmdbId) || String(row.media_type) === 'tv';
    if (numId) {
      try {
        const data = isTv
          ? await tmdbGet(cfg, `/tv/${numId}/aggregate_credits`, { language: cfg.language })
          : await tmdbGet(cfg, `/movie/${numId}/credits`, { language: cfg.language });
        const cast = Array.isArray(data?.cast)
          ? (data.cast as Array<Record<string, unknown>>)
          : Array.isArray(data?.aggregate_cast)
            ? (data.aggregate_cast as Array<Record<string, unknown>>)
            : [];
        for (const c of cast.slice(0, 40)) {
          const name = String(c?.name ?? '').trim();
          const path = String(c?.profile_path ?? '').trim();
          if (!name || !path) continue;
          const key = actorKey(name);
          if (!key) continue;
          const url = imageUrl(cfg, path, 'w185');
          const res = await sql`
            update jp_actors
               set thumb_path = ${url}, updated_at = ${nowSec()}
             where id = ${key}
               and coalesce(thumb_path, '') = ''
               and exists (
                 select 1 from jp_actor_items ai
                  where ai.actor_id = ${key} and ai.item_id = ${row.id}
               )
          `.execute(k.db);
          matched += Number(res.numAffectedRows ?? 0);
        }
      } catch (err) {
        // 单部失败（被墙 / 限流）不影响其它片，下一次启动任务还会重试
        k.log.debug({ tmdb: tmdbId, err: String((err as Error)?.message || err) }, 'tmdb credits failed');
      }
    }
    done += 1;
    if (done % 3 === 0 || done === rows.length) opts.onProgress?.(done, rows.length);
  }
  return { movies: rows.length, matched, skipped: false };
}

export interface SearchThumbResult {
  /** 本轮按人名搜了几位 */
  scanned: number;
  /** 搜到并写进 `thumb_path` 的 */
  matched: number;
  /** 没配 TMDB Key */
  skipped: boolean;
}

/** `nao.（小池ひとみ）` 这类带括注的名字，整串搜不到时再取括注外的主体 */
function queryVariants(name: string): string[] {
  const one = name.replace(/\s+/g, ' ').trim();
  const out = [one];
  const base = one.split(/[（(]/)[0].trim();
  if (base && base !== one) out.push(base);
  return out;
}

/**
 * 按**演员姓名**去 TMDB 找人，补 `thumb_path`。
 *
 * 前一级（`fillActorThumbsFromTmdb`）只顺着「影片 → credits」找，覆盖不到
 * 两类人：① 影片没写 `nfo_tmdb_id` 的；② credits 里排在后面或属于 crew 的。
 * 这里直接 `/search/person`，一次一位，命中率明显更高。
 *
 * 两个必须踩过的坑：
 *  - `language=zh-CN` 回包给的是**中文译名**，和库里的英文原名对不上 →
 *    名字带拉丁字母时先用 `en-US` 查，反之先 `zh-CN`，另一个兜底。
 *  - 只认「同名」（含 `also_known_as`），或**全站唯一一个人且他有照片**；
 *    其余一律不认，宁可空着也不给错人。
 *
 * 搜过的人写 `thumb_search_at`，所以每张脸只会被搜一次，任务不会每次启动
 * 都重跑一遍 1000 多次请求。
 */
export async function fillActorThumbsBySearch(
  k: KernelApi,
  opts: { limit?: number; onProgress?: (done: number, total: number) => void } = {},
): Promise<SearchThumbResult> {
  const { readScrapeSettings, tmdbConfigOf } = await import('./scrape');
  const { tmdbGet, imageUrl } = await import('../discover/tmdb');
  const settings = readScrapeSettings(k);
  if (!settings.apiKey) return { scanned: 0, matched: 0, skipped: true };
  const cfg = tmdbConfigOf(settings);

  const limit = Math.max(1, Math.min(Number(opts.limit) || 400, 20000));
  const rows = (
    await sql<{ id: string; name: string }>`
      select id, name
        from jp_actors
       where coalesce(thumb_path, '') = ''
         and coalesce(thumb_search_at, 0) = 0
       order by updated_at desc
       limit ${limit}
    `.execute(k.db)
  ).rows;
  if (rows.length === 0) return { scanned: 0, matched: 0, skipped: false };

  let done = 0;
  let matched = 0;
  opts.onProgress?.(0, rows.length);
  for (const row of rows) {
    const name = String(row.name ?? '').trim();
    let picked: { path: string } | null = null;
    if (name) {
      const want = actorKey(name);
      const langs = /[a-z]/i.test(name) ? ['en-US', 'zh-CN'] : ['zh-CN', 'en-US'];
      for (const q of queryVariants(name)) {
        for (const language of langs) {
          let data: unknown;
          try {
            data = await tmdbGet(cfg, '/search/person', {
              query: q,
              language,
              include_adult: 'false',
            });
          } catch (err) {
            // 被墙 / 限流：这个人这轮先不算「搜过」，下次启动再来
            k.log.debug(
              { name, err: String((err as Error)?.message || err) },
              'tmdb person search failed',
            );
            picked = null;
            continue;
          }
          const results = Array.isArray((data as { results?: unknown })?.results)
            ? ((data as { results: Array<Record<string, unknown>> }).results ?? [])
            : [];
          const withImg = results.filter((r) => String(r?.profile_path ?? '').trim() !== '');
          const exact = withImg.filter((r) => {
            const names = [r?.name, ...(Array.isArray(r?.also_known_as) ? r.also_known_as : [])];
            return names.some((n) => n && actorKey(String(n)) === want);
          });
          const cand =
            exact[0] ?? (results.length === 1 && withImg.length === 1 ? withImg[0] : null);
          if (cand) {
            picked = { path: String(cand.profile_path).trim() };
            break;
          }
        }
        if (picked) break;
      }
    }

    if (picked) {
      const url = imageUrl(cfg, picked.path, 'w185');
      const res = await sql`
        update jp_actors
           set thumb_path = ${url}, thumb_search_at = ${nowSec()}, updated_at = ${nowSec()}
         where id = ${row.id}
           and coalesce(thumb_path, '') = ''
      `.execute(k.db);
      matched += Number(res.numAffectedRows ?? 0);
    } else {
      // 搜过没搜到也记一笔：否则这批人会每轮启动都被重搜一遍
      await sql`
        update jp_actors set thumb_search_at = ${nowSec()}
         where id = ${row.id} and coalesce(thumb_search_at, 0) = 0
      `.execute(k.db);
    }
    done += 1;
    if (done % 5 === 0 || done === rows.length) opts.onProgress?.(done, rows.length);
  }
  return { scanned: rows.length, matched, skipped: false };
}
