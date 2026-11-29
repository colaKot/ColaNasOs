import { sql } from 'kysely';
import { pathWhere, visibilityOf } from '../../files/visibility';
import { ftsPhrase } from '../../files/fts';
import { secured } from '../../../../kernel/route';
import { offlineCond, offlineSmbPrefixes } from '../sources';
import { seriesCoverIdSql, seriesPosterIdSql } from '../series-sql';
import { TAG, likePattern, toItem, type VideoItemRow } from '../util';
import type { FastifyInstance, FastifyRequest } from 'fastify';
import type { KernelApi } from '../../../../kernel/types';
import type { VideoHelpers } from '../helpers';
import { actorAvatarUrlOf } from '../actor-avatars';

/**
 * 影视**全局搜索**：一个关键词，跨所有库、所有类型。
 *
 * 以前的搜索长在各个列表页里（`/video/list?q=` / `/video/series?q=` /
 * 演员页在前端过滤已加载的数组），同一个输入框在电影库只搜电影、在剧库只搜剧名，
 * 用户想看「这个演员还有什么片」得先切到对应的库再搜一次。
 *
 * 这里一次给出三组结果：
 *   - `items`：影片条目，命中片名 / 原名 / 番号 / **文件名（rel_path）** / 演员 / 导演；
 *   - `series`：剧名（中文剧名 + 拼音键，和 `/video/series` 同一份口径）；
 *   - `actors`：日本库演员表（带头像与作品数）。
 *
 * 性能：≥3 个字符走 FTS5 trigram（`video_items_fts`，覆盖上面列出的全部文本列），
 * 1~2 个字符退回 LIKE（trigram 索引对短词一定不命中，见 `files/fts.ts`）。
 * 三组各自带 limit，不会因为关键词很泛就把整库扫进内存。
 */
export async function registerVideoSearch(
  app: FastifyInstance,
  k: KernelApi,
  h: VideoHelpers,
): Promise<void> {
  app.get(
    '/api/v1/video/search',
    secured('video:read', {
      schema: {
        operationId: 'videoSearch',
        tags: TAG,
        summary: '全局搜索（片名 / 剧名 / 演员 / 文件名，跨所有库）',
        querystring: h.ref('VideoSearchQuery'),
        response: { 200: h.ref('VideoSearchResponse') },
      },
    }),
    async (req: FastifyRequest) => {
      const q = (req.query || {}) as { q?: string; limit?: string };
      const term = String(q.q || '').trim();
      const limit = Math.max(1, Math.min(Number(q.limit) || 12, 50));
      if (!term) return { query: '', items: [], series: [], actors: [] };

      const uid = String(req.user?.sub || '');
      const kw = likePattern(term);
      const fts = ftsPhrase(term);
      const visible = pathWhere(visibilityOf(k.config, req.user), 'v.rel_path');
      const offline = await offlineSmbPrefixes(k.db);
      const offlineSql =
        offline.length > 0 ? sql`and ${offlineCond(offline, 'v.rel_path')}` : sql``;

      // ------------------------------------------------------------ 影片
      // 有 FTS 就只走 FTS（标题原文），拼音键（原文 + 全拼 + 首字母）单独 OR
      // 上来；否则走 LIKE，与 `/video/list` 的关键词口径完全一致。
      const itemWhere = fts
        ? sql`(v.rowid in (select rowid from video_items_fts where video_items_fts match ${fts})
               or coalesce(v.search_pinyin, '') like ${kw} escape '\\')`
        : sql`(coalesce(v.nfo_name, '') like ${kw} escape '\\'
               or coalesce(v.nfo_original_name, '') like ${kw} escape '\\'
               or v.title like ${kw} escape '\\'
               or v.rel_path like ${kw} escape '\\'
               or coalesce(v.code, '') like ${kw} escape '\\'
               or coalesce(v.nfo_actors, '') like ${kw} escape '\\'
               or coalesce(v.nfo_directors, '') like ${kw} escape '\\'
               or coalesce(v.search_pinyin, '') like ${kw} escape '\\')`;

      // 顺序：标题直接命中的排前面（搜「沙丘」时别让文件名里带沙丘的排第一），
      // 同档按最近入库。`watched` 只用于展示角标，不参与排序。
      const itemRows = (
        await sql<VideoItemRow>`
          select * from (
            select v.*, exists(select 1 from video_watch w
                                where w.item_id = v.id and w.owner_id = ${uid}) as watched
              from video_items v
             where (${visible}) ${offlineSql} and ${itemWhere}
          ) v
          order by
            case when coalesce(v.nfo_name, '') like ${kw} escape '\\'
                   or v.title like ${kw} escape '\\'
                   or coalesce(v.nfo_original_name, '') like ${kw} escape '\\'
                 then 0 else 1 end,
            v.mtime desc
          limit ${limit}
        `.execute(k.db)
      ).rows;

      // ------------------------------------------------------------ 剧集
      // 剧名只有中文，拼音键存在**集**上（扫描时把 series 一起算进了
      // search_pinyin），所以短词也要顺着拼音反查剧名，和剧库列表同口径。
      const seriesRows = (
        await sql<{
          name: string;
          library_id: string;
          episodes: number;
          cover_id: string | null;
          poster_id: string | null;
        }>`
          select v.series as name,
                 v.library_id,
                 count(*) as episodes,
                 ${seriesCoverIdSql('v')} as cover_id,
                 ${seriesPosterIdSql('v')} as poster_id
            from video_items v
           where v.series is not null and v.series <> ''
             and (${visible}) ${offlineSql}
             and (v.series like ${kw} escape '\\'
                  or v.series in (select x.series from video_items x
                                   where x.series is not null and x.series <> ''
                                     and coalesce(x.search_pinyin, '') like ${kw} escape '\\'))
           group by v.series, v.library_id
           order by count(*) desc, v.series asc
           limit ${limit}
        `.execute(k.db)
      ).rows;

      // ------------------------------------------------------------ 演员
      // 只有日本库有独立演员表（头像 / 档案 / 作品数）；普通库的演员名由
      // 上面的 items 查询覆盖（nfo_actors 在 FTS 里），点进去就是「某人的作品」。
      const actorRows = (
        await sql<{
          key: string;
          name: string;
          thumb_path: string | null;
          avatar_file: string | null;
          profile: string | null;
          count: number;
        }>`
          select a.id as key, a.name, a.thumb_path, a.avatar_file, a.profile,
                 (select count(*) from jp_actor_items ai
                    join video_items i on i.id = ai.item_id
                   where ai.actor_id = a.id) as count
            from jp_actors a
           where a.name like ${kw} escape '\\'
           order by count desc, a.name asc
           limit ${limit}
        `.execute(k.db)
      ).rows;

      return {
        query: term,
        items: itemRows.map((r) => toItem(r)),
        series: seriesRows.map((r) => ({
          name: r.name,
          libraryId: r.library_id,
          episodes: Number(r.episodes) || 0,
          coverId: r.cover_id ?? null,
          posterId: r.poster_id ?? null,
        })),
        actors: actorRows.map((r) => ({
          key: r.key,
          name: r.name,
          avatarUrl: actorAvatarUrlOf({
            id: r.key,
            thumb_path: r.thumb_path,
            avatar_file: r.avatar_file,
            profile: r.profile,
          }),
          count: Number(r.count) || 0,
        })),
      };
    },
  );
}
