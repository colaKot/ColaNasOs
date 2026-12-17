import { sql } from 'kysely';
import type { KernelApi } from '../../../../kernel/types';
import { favoriteOf, notTrashed } from '../state';

/**
 * 第一步：取数（对应设计稿 ⑤.2）。
 *
 * 只做两件事：按时间取回本次要算的照片行、给出缓存要用的「库指纹」。
 * 切段 / 聚类 / 打分全部在内存里做 —— 10 万张的骨架是几百 KB，比反复回表便宜。
 *
 * ⚠️ 这里**不**做 `thinEvenly`：抽稀发生在切段之前，会把「同一个景区 300 张」
 * 压成 3 个点，反而更难判停留（诊断 3 就是这么来的）。
 */
export interface RawPhoto {
  id: string;
  path: string;
  takenAt: number;
  lat: number | null;
  lng: number | null;
  geohash5: string;
  width: number;
  height: number;
  favorite: boolean;
  mediaKind: string;
  /** 有一张「够清楚」的人脸（quality ≥ 55）：挑帧时优先放有人的合影 */
  hasFace: boolean;
  /** 截屏 / 录屏（按路径识别）：跟旅程无关，不进站、不进回放 */
  screenshot: boolean;
  /** 来源库：一趟可能横跨多个可见库（自己的 + 别人共享给我的），P1.5-D 靠它记账 */
  libraryId: string;
}

const SCREENSHOT_PATH = /screenshot|截屏|截图|screen[_-]?record|录屏/i;

export interface LoadOptions {
  uid: string;
  from?: number | null;
  to?: number | null;
  libraryId?: string;
  limit?: number;
}

const ROW_CAP = 200_000;

export async function loadPhotos(k: KernelApi, opts: LoadOptions): Promise<RawPhoto[]> {
  const { uid } = opts;
  let where = sql`${notTrashed('i.id', uid)}
    and i.library_id in (select id from photo_library_scope where owner_id = ${uid})`;
  if (opts.from != null) where = sql`${where} and i.taken_at >= ${opts.from}`;
  if (opts.to != null) where = sql`${where} and i.taken_at <= ${opts.to}`;
  if (opts.libraryId) where = sql`${where} and i.library_id = ${opts.libraryId}`;

  const rows = (
    await sql<{
      id: string;
      rel_path: string;
      taken_at: number;
      latitude: number | null;
      longitude: number | null;
      geohash5: string | null;
      width: number | null;
      height: number | null;
      favorite: number | null;
      media_kind: string | null;
      has_face: number | null;
      library_id: string | null;
    }>`
      select i.id, i.rel_path, i.taken_at, i.latitude, i.longitude,
             i.geohash5, i.width, i.height, i.library_id,
             ${favoriteOf('i.id', uid)} as favorite,
             coalesce(i.media_kind, 'image') as media_kind,
             exists (
               select 1 from photo_faces f
                where f.photo_id = i.id and f.quality >= 55
             ) as has_face
        from photo_items i
       where ${where}
       order by i.taken_at asc, i.id asc
       limit ${opts.limit ?? ROW_CAP}
    `.execute(k.db)
  ).rows;

  const out: RawPhoto[] = [];
  for (const r of rows) {
    const lat = r.latitude == null ? null : Number(r.latitude);
    const lng = r.longitude == null ? null : Number(r.longitude);
    if (lat != null && (lat === 0 || !Number.isFinite(lat))) continue;
    if (lng != null && (lng === 0 || !Number.isFinite(lng))) continue;
    out.push({
      id: r.id,
      path: String(r.rel_path || ''),
      takenAt: Number(r.taken_at) || 0,
      lat,
      lng,
      geohash5: String(r.geohash5 || ''),
      width: Number(r.width) || 0,
      height: Number(r.height) || 0,
      favorite: Number(r.favorite) === 1,
      mediaKind: r.media_kind === 'video' ? 'video' : 'image',
      hasFace: Number(r.has_face) === 1,
      screenshot: SCREENSHOT_PATH.test(String(r.rel_path || '')),
      libraryId: String(r.library_id || ''),
    });
  }
  return out;
}

/** 库指纹：数量 + 最新一张的时间。任一变化就重算，不引入 lastScanAt 的额外耦合。 */
export async function loadStamp(k: KernelApi, opts: LoadOptions): Promise<string> {
  const { uid } = opts;
  let where = sql`${notTrashed('i.id', uid)}
    and i.library_id in (select id from photo_library_scope where owner_id = ${uid})`;
  if (opts.from != null) where = sql`${where} and i.taken_at >= ${opts.from}`;
  if (opts.to != null) where = sql`${where} and i.taken_at <= ${opts.to}`;
  if (opts.libraryId) where = sql`${where} and i.library_id = ${opts.libraryId}`;
  const row = (
    await sql<{ n: number; last: number | null }>`
      select count(*) as n, max(i.taken_at) as last from photo_items i where ${where}
    `.execute(k.db)
  ).rows[0];
  return `${Number(row?.n) || 0}:${Number(row?.last) || 0}`;
}
