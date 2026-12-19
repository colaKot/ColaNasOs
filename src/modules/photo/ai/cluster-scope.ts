import { sql } from 'kysely';
import type { KernelApi } from '../../../../kernel/types';
import { notTrashed } from '../state';

/**
 * 人脸簇在「当前账号可见范围」里的统计。
 *
 * 为什么单独抽一层：`photo_face_clusters.size` / `cover_photo_id` 是**全库**口径
 * （同源目录共享后，一张人脸簇里可能同时有多个账号库里的照片）。人物列表早就按
 * 可见照片重算过，但首页看板、关系图、搜索联想、成长、AI 助手、colanas CLI 还在直接读
 * 那两个列，于是同一个「人物」在不同页面显示的张数不一样，而且会把别的账号的
 * 照片也算进来。
 *
 * 统一口径：只统计「未进回收站 + 在当前账号相册来源内」的照片；
 * 封面也只在可见照片里挑（先按检测分挑封面、再按人脸框面积挑头像）。
 */
export interface ClusterView {
  /** 当前账号可见的照片数（同一张合照里的多张脸只算一张） */
  size: number;
  coverPhotoId: string | null;
  coverFaceId: string | null;
  /** 当前账号可见照片里最晚的拍摄时间；没有可见照片时为 null */
  lastAt: number | null;
}

/**
 * 当前账号可见的相册库 id 列表。
 *
 * 重查询里要把结果直接展开成常量列表（`library_id in ('a','b')`），**不要写**
 * `library_id in (select id from photo_library_scope where owner_id=?)`：
 * SQLite 对 6 万张照片 / 7 万张人脸的表会把子查询计划选成按簇全扫，
 * 实测 `faces/clusters` 605ms → 179ms、`activities/summary` 236ms → 42ms。
 */
export async function libraryIdsOf(k: KernelApi, uid: string): Promise<string[]> {
  const rows = (
    await sql<{ id: string }>`
      select id from photo_library_scope where owner_id = ${uid}
    `.execute(k.db)
  ).rows;
  return rows.map((r) => String(r.id));
}

/** 把 id 列表拼成 `in (...)` 的右侧；空列表给一个恒假条件 */
export function inList(ids: string[]) {
  if (ids.length === 0) return sql`(select null where 0)`;
  return sql`(${sql.join(ids.map((id) => sql`${id}`), sql`, `)})`;
}

/**
 * 一次性算出全部簇的可见统计。
 *
 * 实现与 `/photo/faces/clusters` 的 CTE 同口径：先从「相册来源 + 未删除」扫出可见人脸，
 * 再用窗口函数一次挑封面、一次分组统计。避免在每个页面的相关子查询里各写一遍
 * 可见性条件（SQLite 会退化成「簇 × 照片」逐条探测）。
 */
export async function ownedClusterViews(
  k: KernelApi,
  uid: string,
): Promise<Map<string, ClusterView>> {
  // 同一次页面加载里，首页看板 / 年视图 / 关系图可能各要一次；统计口径 10 秒内
  // 不会因为用户操作变化（只有 AI 合并 / 扫描才会改），短缓存既省掉重复扫描，
  // 也不至于让「删完照片数字不动」变成长期问题。
  const cached = viewCache.get(uid);
  if (cached && Date.now() - cached.at < CACHE_TTL_MS) return cached.views;

  // 先把「这个账号能看的库 id」查出来，再以常量列表注入。
  // 直接在 join 条件里写 `library_id in (select ... from photo_library_scope ...)`
  // 会让 SQLite 选错计划：本机 6 千多张人脸实测 1.6s，改成 id 列表后 0.2s。
  const libIds = await libraryIdsOf(k, uid);
  if (libIds.length === 0) return new Map<string, ClusterView>();
  const libFilter = sql.join(
    libIds.map((id) => sql`${id}`),
    sql`, `,
  );
  const rows = (
    await sql<{
      cluster_id: string;
      size: number;
      cover_photo_id: string | null;
      cover_face_id: string | null;
      last_at: number | null;
    }>`
      with visible_face as (
        select f.id as face_id, f.cluster_id, f.photo_id, f.score, f.created_at,
               i.taken_at,
               coalesce(f.box_width * f.box_height, 0) as area
          from photo_items i
          join photo_faces f on f.photo_id = i.id
         where f.cluster_id is not null
           and i.library_id in (${libFilter})
           and ${notTrashed('i.id', uid)}
      ),
      ranked as (
        select cluster_id, face_id, photo_id, taken_at,
               row_number() over (
                 partition by cluster_id
                 order by coalesce(score, 0) desc, created_at asc
               ) as rn_cover,
               row_number() over (
                 partition by cluster_id
                 order by area desc, created_at asc
               ) as rn_face
          from visible_face
      )
      select cluster_id,
             count(distinct photo_id) as size,
             max(case when rn_cover = 1 then photo_id end) as cover_photo_id,
             max(case when rn_face = 1 then face_id end) as cover_face_id,
             max(taken_at) as last_at
        from ranked
       group by cluster_id
    `.execute(k.db)
  ).rows;

  const out = new Map<string, ClusterView>();
  for (const r of rows) {
    out.set(String(r.cluster_id), {
      size: Number(r.size) || 0,
      coverPhotoId: r.cover_photo_id ?? null,
      coverFaceId: r.cover_face_id ?? null,
      lastAt: r.last_at == null ? null : Number(r.last_at),
    });
  }
  viewCache.set(uid, { at: Date.now(), views: out });
  if (viewCache.size > 32) {
    for (const [id, v] of viewCache) {
      if (Date.now() - v.at > 10 * 60_000) viewCache.delete(id);
    }
  }
  return out;
}

const CACHE_TTL_MS = 30_000;
const viewCache = new Map<string, { at: number; views: Map<string, ClusterView> }>();

/** 可见照片的 rel_path（用于给人脸簇挑一个当前账号能看到的封面路径） */
export async function visiblePathsOf(
  k: KernelApi,
  uid: string,
  photoIds: string[],
): Promise<Map<string, string>> {
  if (photoIds.length === 0) return new Map();
  const rows = (
    await sql<{ id: string; rel_path: string }>`
      select id, rel_path from photo_items i
       where i.id in (${sql.join(
         photoIds.map((id) => sql`${id}`),
         sql`, `,
       )})
         and i.library_id in (select id from photo_library_scope where owner_id = ${uid})
         and ${notTrashed('i.id', uid)}
    `.execute(k.db)
  ).rows;
  return new Map(rows.map((r) => [String(r.id), String(r.rel_path)]));
}
