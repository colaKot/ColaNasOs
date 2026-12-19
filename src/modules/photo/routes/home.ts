import { sql } from 'kysely';
import { secured } from '../../../../kernel/route';
import type { FastifyInstance, FastifyRequest } from 'fastify';
import type { KernelApi } from '../../../../kernel/types';
import type { PhotoHelpers } from '../helpers';
import { aiConfig } from '../ai/config';
import { inList, libraryIdsOf, ownedClusterViews, visiblePathsOf } from '../ai/cluster-scope';
import { coverRanker } from '../cover';
import { TAG, toItem, type PhotoItemRow } from '../util';
import { favoriteOf, notTrashed } from '../state';

/** 相册首页看板缓存：60 秒内重复进首页直接复用，不再把 6 条聚合重跑一遍。 */
const SUMMARY_TTL_MS = 60_000;
const summaryCache = new Map<string, { at: number; value: unknown }>();

/** 相册首页看板：把统计 / 足迹 / 人物 / 那年今日聚合成一次请求 */
export async function registerPhotoHome(
  app: FastifyInstance,
  k: KernelApi,
  h: PhotoHelpers,
): Promise<void> {
  app.get(
    '/api/v1/photo/home/summary',
    secured('photo:read', {
      schema: {
        operationId: 'photoHomeSummary',
        tags: TAG,
        summary: '相册首页看板（统计 / 足迹 / 人物 / 那年今日）',
        response: { 200: h.ref('PhotoHomeSummary') },
      },
    }),
    async (req: FastifyRequest) => {
      const uid = String((req as any).user?.sub || '');
      // 看板数据不需要秒级新鲜：进首页 → 退出去 → 再进来，30 秒内没必要重算
      const hit = summaryCache.get(uid);
      if (hit && Date.now() - hit.at < SUMMARY_TTL_MS) return hit.value;
      // 库范围先查成常量列表再注入：`in (select id from photo_library_scope …)`
// 在 6 万张照片上会被 SQLite 选成慢计划（首页看板冷启动实测 3.8s 并阻塞事件循环）
const libIds = await libraryIdsOf(k, uid);
      const owner = libIds.length === 0
        ? sql`0`
        : sql`${notTrashed('photo_items.id', uid)}
        and library_id in ${inList(libIds)}`;

      const agg = await sql<{
        n: number;
        bytes: number | null;
        videos: number | null;
        today_new: number;
        active_days: number;
      }>`
        select count(*) as n,
               sum(size) as bytes,
               sum(case when mime like 'video/%' then 1 else 0 end) as videos,
               sum(case when created_at >= ${Math.floor(new Date().setHours(0, 0, 0, 0) / 1000)}
                        then 1 else 0 end) as today_new,
               count(distinct date(taken_at, 'unixepoch', 'localtime')) as active_days
          from photo_items
         where ${owner}
      `.execute(k.db);

      const years = await sql<{ year: number; count: number }>`
        select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year,
               count(*) as count
          from photo_items
         where ${owner}
         group by year order by year desc
      `.execute(k.db);

      const since = Math.floor(Date.now() / 1000) - 365 * 86400;
      const days = await sql<{ date: string; count: number }>`
        select date(taken_at, 'unixepoch', 'localtime') as date, count(*) as count
          from photo_items
         where taken_at >= ${since} and ${owner}
         group by date order by date asc
      `.execute(k.db);

      const months = await sql<{ year: number; month: number; count: number }>`
        select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year,
               cast(strftime('%m', taken_at, 'unixepoch', 'localtime') as integer) as month,
               count(*) as count
          from photo_items
         where taken_at >= ${since} and ${owner}
         group by year, month order by count desc limit 1
      `.execute(k.db);

      const footprint = await sql<{ cities: number; places: number; days: number }>`
        select count(distinct geohash4) as cities,
               count(distinct geohash5) as places,
               count(distinct date(taken_at, 'unixepoch', 'localtime')) as days
          from photo_items
         where latitude is not null and longitude is not null and ${owner}
      `.execute(k.db);

      // 首页人物同样跟随「AI 设置 → 人脸显示下限」：1~2 张的碎片组不占卡片位。
      // 写死兜底 10，用户把下限设成 0/3 时首页与列表口径不一致。
      //
      // 张数 / 封面 / 待命名数都必须按**当前账号可见的照片**重算：
      // `photo_face_clusters.size` 是全库口径，直接把多个账号的照片加在一起，
      // 首页就会显示「这个人 3841 张」而点进去只有几百张。
      const minShowCount = Math.max(1, aiConfig(k).faceMinShowCount);
      const clusterViews = await ownedClusterViews(k, uid);
      const clusterMeta = (
        await sql<{
          id: string;
          name: string | null;
          cover_photo_id: string | null;
        }>`
          select id, name, cover_photo_id
            from photo_face_clusters
           where hidden = 0
        `.execute(k.db)
      ).rows;
      const named = (name: string | null) => name != null && name !== '';
      const ownClusters = clusterMeta
        .map((c) => ({ ...c, view: clusterViews.get(String(c.id)) }))
        .filter((c) => (c.view?.size ?? 0) > 0);
      const peopleRows = ownClusters
        .filter((c) => (c.view?.size ?? 0) >= minShowCount || named(c.name))
        .sort((a, b) => (b.view?.size ?? 0) - (a.view?.size ?? 0))
        .slice(0, 8);
      const coverIds = peopleRows
        .map((c) => c.view?.coverPhotoId ?? c.cover_photo_id)
        .filter((id): id is string => Boolean(id));
      const coverPaths = await visiblePathsOf(k, uid, coverIds);
      const pending = ownClusters.filter((c) => !named(c.name)).length;

      // 那年今日：最近 3 年同月同日，每年最多 3 张（照片级返回，用于卡片缩略图）
      //
      // 不能写成 `strftime('%m-%d', taken_at, ...) = 'MM-DD'`：函数包住了列，
      // 完全用不上 taken_at 索引 —— 每次进相册首页都要全表扫一遍。
      // 改成「每年一个 [当天 00:00, 次日 00:00) 的区间」，三个区间都能走索引，
      // 语义完全等价（都是本地时区的这一天，`new Date` 的月末/跨年进位由 JS 处理）。
      const now = new Date();
      const mm = String(now.getMonth() + 1).padStart(2, '0');
      const dd = String(now.getDate()).padStart(2, '0');
      const minYear = now.getFullYear() - 3;
      const ranges: Array<[number, number]> = [];
      for (let y = minYear; y <= now.getFullYear(); y += 1) {
        const start = new Date(y, now.getMonth(), now.getDate(), 0, 0, 0, 0);
        const end = new Date(y, now.getMonth(), now.getDate() + 1, 0, 0, 0, 0);
        ranges.push([Math.floor(start.getTime() / 1000), Math.floor(end.getTime() / 1000)]);
      }
      const sameDay = await sql<PhotoItemRow>`
        select *, ${favoriteOf('photo_items.id', uid)} as favorite from photo_items
         where ${owner}
           and (${sql.join(
             ranges.map(([a, b]) => sql`(taken_at >= ${a} and taken_at < ${b})`),
             sql` or `,
           )})
         order by taken_at desc limit 120
      `.execute(k.db);

      // 卡片封面：按 6 级优先序（横屏+前5人脸 → … → 竖屏），见 cover.ts。
      // items 只回 3 张，所以这里按封面分重排，让客户端直接取 items.first 当封面。
      const coverOf = await coverRanker(
        k,
        sameDay.rows.map((r) => r.id),
      );

      const byYear = new Map<number, PhotoItemRow[]>();
      for (const r of sameDay.rows) {
        const y = new Date(Number(r.taken_at) * 1000).getFullYear();
        if (!byYear.has(y)) byYear.set(y, []);
        byYear.get(y)!.push(r);
      }

      const row = agg.rows[0];
      const out = {
        library: {
          photos: Number(row?.n) || 0,
          videos: Number(row?.videos) || 0,
          todayNew: Number(row?.today_new) || 0,
          bytes: Number(row?.bytes) || 0,
        },
        heat: {
          total: Number(row?.n) || 0,
          activeDays: Number(row?.active_days) || 0,
          byYear: years.rows.map((r) => ({ year: Number(r.year), count: Number(r.count) })),
          byDay: days.rows.map((r) => ({ date: String(r.date), count: Number(r.count) })),
          peakMonth: months.rows[0]
            ? {
                year: Number(months.rows[0].year),
                month: Number(months.rows[0].month),
                count: Number(months.rows[0].count),
              }
            : null,
        },
        footprint: {
          cities: Number(footprint.rows[0]?.cities) || 0,
          places: Number(footprint.rows[0]?.places) || 0,
          days: Number(footprint.rows[0]?.days) || 0,
        },
        people: {
          items: peopleRows.map((r) => {
            const coverId = r.view?.coverPhotoId ?? r.cover_photo_id ?? null;
            return {
              id: r.id,
              name: r.name,
              size: r.view?.size ?? 0,
              coverPath: coverId ? coverPaths.get(String(coverId)) ?? null : null,
            };
          }),
          pending,
        },
        onThisDay: [...byYear.entries()]
          .sort((a, b) => b[0] - a[0])
          .map(([year, list]) => ({
            date: `${year}-${mm}-${dd}`,
            year,
            photoCount: list.length,
            items: [...list]
              .sort((a, b) => coverOf(b.id) - coverOf(a.id))
              .slice(0, 3)
              .map(toItem),
          })),
      };
      // 只缓存成功结果：查询抛错时下次进来要能重试
      if (summaryCache.size > 50) summaryCache.clear();
      summaryCache.set(uid, { at: Date.now(), value: out });
      return out;
    },
  );

  app.get(
    '/api/v1/photo/on-this-day',
    secured('photo:read', {
      schema: {
        operationId: 'photoOnThisDay',
        tags: TAG,
        summary: '那年今日：所有年份同月同日的照片（按年分组）',
        querystring: h.ref('PhotoOnThisDayQuery'),
        response: { 200: h.ref('PhotoOnThisDayResponse') },
      },
    }),
    async (req: FastifyRequest) => {
      const uid = String((req as any).user?.sub || '');
      const q = (req.query || {}) as {
        month?: number;
        day?: number;
        perYear?: number;
      };
      const now = new Date();
      const mm = String(q.month ?? now.getMonth() + 1).padStart(2, '0');
      const dd = String(q.day ?? now.getDate()).padStart(2, '0');
      const perYear = Math.min(Math.max(Number(q.perYear) || 60, 1), 200);
      const rows = await sql<PhotoItemRow & { y: number }>`
        select *, ${favoriteOf('photo_items.id', uid)} as favorite,
               cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y
          from photo_items
         where ${notTrashed('photo_items.id', uid)}
           and library_id in (select id from photo_library_scope where owner_id = ${uid})
           and strftime('%m-%d', taken_at, 'unixepoch', 'localtime') = ${`${mm}-${dd}`}
         order by taken_at desc
         limit 4000
      `.execute(k.db);

      // 只**重排**、不过滤：按封面 6 级优先序排（横屏+前5人脸 … 竖屏），
      // 同档再按拍摄时间倒序。这样那年今日点进来第一眼就能看见人、且优先横着放。
      const coverOf = await coverRanker(k, rows.rows.map((r) => r.id));

      const byYear = new Map<number, PhotoItemRow[]>();
      for (const row of rows.rows) {
        const year = Number(row.y);
        if (!byYear.has(year)) byYear.set(year, []);
        byYear.get(year)!.push(row);
      }

      return {
        years: [...byYear.entries()]
          .sort((a, b) => b[0] - a[0])
          .map(([year, list]) => ({
            year,
            date: `${year}-${mm}-${dd}`,
            photoCount: list.length,
            items: [...list]
              .sort(
                (a, b) =>
                  coverOf(b.id) - coverOf(a.id) ||
                  Number(b.taken_at) - Number(a.taken_at),
              )
              .slice(0, perYear)
              .map(toItem),
          })),
      };
    },
  );

  /**
   * 那年今日（原「时光对照」）：同一天里「人脸数量前五」的人物，各自**逐年**一张照片。
   *
   * 2026-12-09 用户反馈：以前没有同人可配时会降级到「同相册 / phash 相似 / 纯时间跨度」，
   * 结果第一行经常是两张毫无关系、连脸都没有的照片。只认人脸之后又要求
   * 「有几个人物就对比几个人物、每个人把其他年份这一天的照片都摆出来」，
   * 所以现在每人给 `sides`（升序、每年一张、最多 8 年），并带 `coverFaceId` 当卡片头像；
   * 凑不出跨年对照就返回空 pairs（宁可不显示，也不要假对照）。
   *
   * 排序：有名字的人优先，其次这一天的照片数，再其次清晰度权重。
   */
  app.get(
    '/api/v1/photo/time-contrast',
    secured('photo:read', {
      schema: {
        operationId: 'photoTimeContrast',
        tags: TAG,
        summary: '那年今日：这一天人脸前五的人物各自逐年（最多 8 年）的对照照片',
        querystring: h.ref('PhotoOnThisDayQuery'),
        response: { 200: h.ref('PhotoTimeContrastResponse') },
      },
    }),
    async (req: FastifyRequest) => {
      const uid = String((req as any).user?.sub || '');
      const q = (req.query || {}) as { month?: number; day?: number };
      const now = new Date();
      const month = Math.min(Math.max(Number(q.month) || now.getMonth() + 1, 1), 12);
      const day = Math.min(Math.max(Number(q.day) || now.getDate(), 1), 31);
      const mm = String(month).padStart(2, '0');
      const dd = String(day).padStart(2, '0');
      const dayKey = `${mm}-${dd}`;

      const empty = {
        month,
        day,
        mode: 'none' as const,
        person: null,
        album: null,
        reason: 'no_face' as const,
        similarity: null,
        gapYears: 0,
        left: null,
        right: null,
        pairs: [] as unknown[],
      };

      const rows = await sql<PhotoItemRow & { y: number }>`
        select *, ${favoriteOf('photo_items.id', uid)} as favorite,
               cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y
          from photo_items
         where ${notTrashed('photo_items.id', uid)}
           and media_kind = 'image'
           and library_id in (select id from photo_library_scope where owner_id = ${uid})
           and strftime('%m-%d', taken_at, 'unixepoch', 'localtime') = ${dayKey}
         order by taken_at desc
         limit 4000
      `.execute(k.db);
      if (rows.rows.length === 0) return empty;

      const photoById = new Map<string, { row: PhotoItemRow; year: number }>();
      for (const r of rows.rows) photoById.set(r.id, { row: r, year: Number(r.y) });

      // 这一天的照片已经在 rows 里筛好（可见库 + 未删 + 媒体类型 + 日期）：
      // 直接按 photo_id 批量取人脸。以前用 `strftime('%m-%d', i.taken_at) = ...` 再
      // 关联 photo_items，会把 7 万行 photo_faces 全扫一遍（实测 ~700ms）。
      const dayIds = rows.rows.map((r) => r.id);
      type FaceRow = {
        id: string;
        photo_id: string;
        cluster_id: string | null;
        name: string | null;
        score: number;
        quality: number | null;
        box_width: number | null;
        box_height: number | null;
        img_width: number | null;
        img_height: number | null;
      };
      const faceRows: FaceRow[] = [];
      for (let i = 0; i < dayIds.length; i += 400) {
        const batch = dayIds.slice(i, i + 400);
        const part = (
          await sql<FaceRow>`
            select f.id, f.photo_id, f.cluster_id, c.name, f.score, f.quality,
                   f.box_width, f.box_height, f.img_width, f.img_height
              from photo_faces f
              left join photo_face_clusters c on c.id = f.cluster_id
             where f.photo_id in (${sql.join(
               batch.map((id) => sql`${id}`),
               sql`, `,
             )})
          `.execute(k.db)
        ).rows;
        faceRows.push(...part);
      }

      type FaceInfo = (typeof faceRows)[number] & { area: number; weight: number };
      const facesByPhoto = new Map<string, FaceInfo[]>();
      for (const f of faceRows) {
        const gw = Number(f.box_width) || 0;
        const gh = Number(f.box_height) || 0;
        const iw = Number(f.img_width) || 0;
        const ih = Number(f.img_height) || 0;
        const area = iw > 0 && ih > 0 ? (gw * gh) / (iw * ih) : 0;
        // 质量优先、检测分兜底；老数据没有 bbox 时仍按检测分排个序
        const q = f.quality == null ? Number(f.score) || 0 : Number(f.quality);
        const weight =
          area * (0.25 + 0.75 * Math.max(0, Math.min(1, q))) + (Number(f.score) || 0) * 0.001;
        const list = facesByPhoto.get(f.photo_id) ?? [];
        list.push({ ...f, area, weight });
        facesByPhoto.set(f.photo_id, list);
      }

      const topFaces = (photoId: string) =>
        [...(facesByPhoto.get(photoId) ?? [])]
          .sort((a, b) => b.weight - a.weight)
          .slice(0, 3)
          .map((f) => ({
            id: f.id,
            clusterId: f.cluster_id,
            name: f.name,
            score: Number(f.score) || 0,
            quality: f.quality == null ? null : Number(f.quality),
            area: Number(f.area.toFixed(4)),
          }));

      const sideOf = (photoId: string, avatarFaceId: string | null) => {
        const info = photoById.get(photoId)!;
        const faces = facesByPhoto.get(photoId) ?? [];
        return {
          year: info.year,
          item: toItem(info.row),
          faces: topFaces(photoId),
          faceCount: faces.length,
          avatarFaceId,
        };
      };

      // 按 cluster 聚合：这一天出现多少张照片（排名依据）、哪些年份、
      // 每个年份里这张脸最清晰的是哪张（连「是哪一张脸」一起记下来，
      // 界面才能拿它当逐年小头像）。
      const clusters = new Map<
        string,
        {
          name: string | null;
          photos: Set<string>;
          years: Map<number, { photoId: string; faceId: string; weight: number }[]>;
          weight: number;
        }
      >();
      for (const [photoId, faces] of facesByPhoto) {
        const info = photoById.get(photoId);
        if (!info) continue;
        for (const f of faces) {
          if (!f.cluster_id) continue;
          let c = clusters.get(f.cluster_id);
          if (!c) {
            c = { name: null, photos: new Set<string>(), years: new Map(), weight: 0 };
            clusters.set(f.cluster_id, c);
          }
          if (f.name) c.name = f.name;
          c.photos.add(photoId);
          c.weight += f.weight;
          const list = c.years.get(info.year) ?? [];
          list.push({ photoId, faceId: f.id, weight: f.weight });
          c.years.set(info.year, list);
        }
      }

      // 排序口径（2026-12-09 用户定）：**有名字的人优先**，其次这一天的照片数，
      // 再其次清晰度总权重。
      const ranked = [...clusters.entries()]
        .map(([id, c]) => ({ id, ...c }))
        .sort(
          (a, b) =>
            Number(Boolean(b.name)) - Number(Boolean(a.name)) ||
            b.photos.size - a.photos.size ||
            b.weight - a.weight,
        );

      // 每人最多逐年摆 8 张，超出部分只报个数，不无限横滑
      const MAX_SIDES = 8;

      const pairs: Array<{
        person: { id: string; name: string | null; coverFaceId: string | null };
        photos: number;
        years: number[];
        gapYears: number;
        sides: ReturnType<typeof sideOf>[];
        left: ReturnType<typeof sideOf>;
        right: ReturnType<typeof sideOf>;
        moreYears: number;
      }> = [];
      for (const c of ranked) {
        const years = [...c.years.keys()].sort((a, b) => a - b);
        // 同一年只出现一次的人没法对照，跳过继续往后取
        if (years.length < 2) continue;
        const shown = years.slice(0, MAX_SIDES);
        const sides = [];
        for (const year of shown) {
          const pick = [...(c.years.get(year) ?? [])].sort(
            (a, b) => b.weight - a.weight,
          )[0];
          if (!pick) continue;
          sides.push(sideOf(pick.photoId, pick.faceId));
        }
        if (sides.length < 2) continue;
        // 卡片头像：这些年份里框最大、最清晰的那一张脸
        let coverFaceId: string | null = null;
        let bestWeight = -1;
        for (const year of shown) {
          for (const e of c.years.get(year) ?? []) {
            if (e.weight > bestWeight) {
              bestWeight = e.weight;
              coverFaceId = e.faceId;
            }
          }
        }
        const left = sides[0];
        const right = sides[sides.length - 1];
        pairs.push({
          person: { id: c.id, name: c.name, coverFaceId },
          photos: c.photos.size,
          years,
          gapYears: years[years.length - 1] - years[0],
          sides,
          left,
          right,
          moreYears: years.length - sides.length,
        });
        if (pairs.length >= 5) break;
      }

      if (pairs.length === 0) return empty;
      const first = pairs[0];
      return {
        month,
        day,
        mode: 'person' as const,
        person: first.person,
        album: null,
        reason: 'person' as const,
        similarity: null,
        gapYears: first.gapYears,
        left: first.left,
        right: first.right,
        pairs,
      };
    },
  );
}
