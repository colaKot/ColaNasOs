import { subtitleConf } from './routes/settings';
import path from 'node:path';
import { Type } from '@sinclair/typebox';
import { sql } from 'kysely';
import { secured } from '../../../kernel/route';
import type { KernelApi } from '../../../kernel/types';
import { filesRoot, resolveAnyPath } from '../files/fs-root';
import { jpMetaOf } from './media-type';
import { actorKey, actorProfileOrPlaceholder } from './jp-actor';
import { actorAvatarUrlOf, ensureActorAvatar } from './actor-avatars';
import {
  parseActorNames,
  pruneOrphanActors,
  rebuildActorLinks,
  syncActorLinks,
} from './jp-links';
import { toItem, type MediaRow } from './util';
import { offlineCond, offlineSmbPrefixes, sourceRootCond } from './sources';
import { jpTagCond, resolutionCond } from './jp-filter';
import { clearRankSnapshots, fetchJpRank, type JpRankKind, type JpRankPeriod } from './jp-rank';
import {
  fetchSubtitle,
  loginSubtitleSite,
  SUB_STATE,
  tryWriteSubtitleBeside,
} from './subtitle-fetch';
import { fetchNormalSubtitle, findSubtitleBeside } from './subtitle-normal';
import { Err } from '../../../kernel/errors';
import type { FastifyRequest, FastifyReply } from 'fastify';

/**
 * 日本片：演员档案 / 榜单 / 自动字幕 的路由集合。
 *
 * 与 `video/index.ts` 解耦（那边已经很长）；这里自己查库，不依赖外部闭包。
 * 所有外部站点请求都「失败返回空 + 明确状态」，不阻断列表与扫描。
 */
const TAG = ['video'];

const ErrorResponse = Type.Object({ error: Type.String(), message: Type.Optional(Type.String()) });

const OkResponse = Type.Object({ ok: Type.Boolean() });

const AutoSubtitleBody = Type.Object({
  id: Type.String({ minLength: 1 }),
  enabled: Type.Boolean(),
});

const IdBody = Type.Object({ id: Type.String({ minLength: 1 }) });

const SubtitleFetchResponse = Type.Object(
  {
    state: Type.Integer(),
    reason: Type.String(),
    path: Type.Union([Type.String(), Type.Null()]),
    limitReached: Type.Optional(Type.Boolean()),
  },
  { additionalProperties: true },
);

const ActorNameBody = Type.Object({ name: Type.String({ minLength: 1, maxLength: 64 }) });

const ActorProfileResponse = Type.Object(
  {
    key: Type.String(),
    name: Type.String(),
    avatarUrl: Type.Union([Type.String(), Type.Null()]),
    birthday: Type.Union([Type.String(), Type.Null()]),
    heightCm: Type.Union([Type.Integer(), Type.Null()]),
    bust: Type.Union([Type.Integer(), Type.Null()]),
    waist: Type.Union([Type.Integer(), Type.Null()]),
    hips: Type.Union([Type.Integer(), Type.Null()]),
    birthplace: Type.Union([Type.String(), Type.Null()]),
    source: Type.Array(Type.String()),
  },
  { additionalProperties: true },
);

const ActorListQuery = Type.Object({
  libraryId: Type.Optional(Type.String()),
  limit: Type.Optional(Type.String()),
  // 演员页筛选：口径与影片列表完全一致（共用 jp-filter 的判断），
  // 只是作用在「演员 × 作品」的关系行上 —— 命中任一部影片，这个演员才留下。
  resolution: Type.Optional(Type.String({ description: '4k / 1080' })),
  jpTag: Type.Optional(Type.String({ description: 'uncensored / cracked / ltx' })),
  genre: Type.Optional(Type.String({ description: 'NFO 题材名' })),
  sourceId: Type.Optional(Type.String({ description: '来源 id（多来源库）' })),
  includeBlocked: Type.Optional(
    Type.String({ description: '1 = 连「已屏蔽」的演员一起返回（默认不带）' }),
  ),
});

const ActorListItem = Type.Object(
  {
    key: Type.String(),
    name: Type.String(),
    items: Type.Integer({ description: '影片数（= count，保留旧字段名）' }),
    favorite: Type.Boolean(),
    /** 是否在这个用户的屏蔽名单里（仅在 includeBlocked=1 时会返回 true 的项） */
    blocked: Type.Optional(Type.Boolean()),
    avatarUrl: Type.Union([Type.String(), Type.Null()]),
    sampleCover: Type.Union([Type.String(), Type.Null()]),
    /** 影片数（与 items 同值，新字段名） */
    count: Type.Optional(Type.Integer()),
    unwatchedCount: Type.Optional(Type.Integer({ description: '当前用户未看数' })),
    /** JavDB 评价人数最大值（热度） */
    hot: Type.Optional(Type.Integer()),
    hotTotal: Type.Optional(Type.Integer()),
    scoreAvg: Type.Optional(Type.Number()),
    ratedCount: Type.Optional(Type.Integer()),
    latestCreateTime: Type.Optional(Type.Integer({ description: '最新一部入库时间（秒）' })),
    /** 网格封面片：她「最热的未看片」，全看过退化为全部里最热的一部 */
    coverItem: Type.Optional(Type.Union([Type.Ref('VideoItem'), Type.Null()])),
    heightCm: Type.Optional(Type.Integer()),
    weightKg: Type.Optional(Type.Integer()),
    bust: Type.Optional(Type.Integer()),
    waist: Type.Optional(Type.Integer()),
    hip: Type.Optional(Type.Integer()),
    cup: Type.Optional(Type.String()),
    birthday: Type.Optional(Type.String()),
  },
  { additionalProperties: true },
);

const ActorListResponse = Type.Object({ items: Type.Array(ActorListItem) });

const ActorWorksQuery = Type.Object({
  key: Type.Optional(Type.String({ description: '演员身份键（actorKey）' })),
  name: Type.Optional(Type.String({ description: '演员名；没有 key 时用它算 key' })),
  limit: Type.Optional(Type.String()),
  // 与演员列表 / 影片列表同一套筛选：列表里筛剩几部，进来就只能看到几部。
  libraryId: Type.Optional(Type.String({ description: '限定影库（与演员列表一致）' })),
  resolution: Type.Optional(Type.String({ description: '4k / 1080' })),
  jpTag: Type.Optional(Type.String({ description: 'uncensored / cracked / ltx' })),
  genre: Type.Optional(Type.String({ description: 'NFO 题材名' })),
  sourceId: Type.Optional(Type.String({ description: '来源 id（多来源库）' })),
});

const ActorWorksResponse = Type.Object(
  {
    items: Type.Array(Type.Ref('VideoItem')),
    total: Type.Integer({ description: '本次返回的条数（不是全库总数）' }),
  },
  { additionalProperties: true },
);

const RankBody = Type.Object({
  period: Type.Optional(
    Type.Union([Type.Literal('daily'), Type.Literal('weekly'), Type.Literal('monthly')], {
      default: 'daily',
    }),
  ),
});

const RankResponse = Type.Object(
  {
    kind: Type.String(),
    period: Type.String(),
    /** true = 站点抓取失败，本次用的是落库快照（内容可能偏旧） */
    stale: Type.Optional(Type.Boolean()),
    /** 快照抓取时间（Unix 秒）；0 = 既没抓到也没快照 */
    snapshotAt: Type.Optional(Type.Integer()),
    items: Type.Array(
      Type.Object(
        {
          rank: Type.Integer(),
          code: Type.Union([Type.String(), Type.Null()]),
          title: Type.String(),
          coverUrl: Type.Union([Type.String(), Type.Null()]),
          url: Type.Union([Type.String(), Type.Null()]),
          inLibrary: Type.Boolean(),
        },
        { additionalProperties: true },
      ),
    ),
  },
  { additionalProperties: true },
);

/**
 * 演员页 / 演员作品 / 影片列表 共用的筛选口径。
 *
 * 以前只有「演员列表」带了这段条件，作品接口是裸查关联表 —— 于是列表写着
 * 「1 部」，点进去却是她的全部影片。现在 list 与 works 都调这里，
 * 保证「筛完剩几部，进去就只有几部」，删片时也能用同一份条件圈定范围。
 *
 * `alias` 是 SQL 里 video_items 的表别名（list 用 i，works 用 v）。
 */
interface JpActorFilterQuery {
  libraryId?: string;
  resolution?: string;
  jpTag?: string;
  genre?: string;
  sourceId?: string;
}

async function jpActorFilterCond(
  db: any,
  q: JpActorFilterQuery,
  alias: 'i' | 'v' = 'i',
): Promise<ReturnType<typeof sql>> {
  let cond = sql`1 = 1`;
  if (q.sourceId) {
    const rows = await sql<{ id: string; root_path: string }>`
      select id, root_path from video_library_sources where id = ${String(q.sourceId)}
    `.execute(db);
    const src = rows.rows[0];
    // 来源 id 失效时宁可显示空，也不能悄悄退化成「没筛」—— 用户看到的数量
    // 必须和筛选条件对得上，否则删片时范围就不可控了。
    cond = src
      ? sql`${cond} and ${sourceRootCond(src.root_path, `${alias}.rel_path`)}`
      : sql`${cond} and 1 = 0`;
  }
  const res = resolutionCond(q.resolution, alias);
  if (res) cond = sql`${cond} and ${res}`;
  const tag = jpTagCond(q.jpTag, `${alias}.rel_path`, `${alias}.uncensored`);
  if (tag) cond = sql`${cond} and ${tag}`;
  const genre = String(q.genre || '').trim();
  if (genre) {
    // 与影片列表同一套口径：NFO 题材是 JSON 数组文本，用「带引号的精确包含」
    const needle = `%"${genre.replace(/[%_\\]/g, (c) => `\\${c}`)}"%`;
    cond = sql`${cond} and coalesce(${sql.raw(`${alias}.nfo_genres`)}, '') like ${needle} escape '\\'`;
  }
  return cond;
}

const VIDEO_ROOT = () => filesRoot();
const now = () => Math.floor(Date.now() / 1000);

export async function registerJpRoutes(app: any, k: KernelApi): Promise<void> {
  const uidOf = (req: FastifyRequest) => String(req.user?.sub || '');

  // ---------------------------------------------------------------- 自动字幕开关
  app.post(
    '/api/v1/video/library/auto_subtitle',
    secured('video:write', {
      schema: {
        operationId: 'videoAutoSubtitle',
        tags: TAG,
        summary: '开关日本片自动字幕（打开时异步补一轮，不等下次扫描）',
        body: AutoSubtitleBody,
        response: { 200: OkResponse, 404: ErrorResponse },
      },
    }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const body = (req.body || {}) as { id?: string; enabled?: boolean };
      const lib = (
        await sql<{
          id: string;
        }>`select id from video_libraries where id = ${body.id ?? ''}`.execute(k.db)
      ).rows[0];
      if (!lib) return reply.code(404).send({ error: Err.notFound, message: 'library not found' });
      await sql`
        update video_libraries set auto_subtitle = ${body.enabled ? 1 : 0} where id = ${lib.id}
      `.execute(k.db);
      if (body.enabled) {
        // 用户主动打开自动字幕 → force 重抓失败项
        void k.tasks
          .enqueueIfIdle(
            'video.subtitle.fetch',
            { libraryId: lib.id, force: true },
            { maxAttempts: 2 },
          )
          .catch((err) => k.log.warn({ err: String(err) }, 'enqueue subtitle task failed'));
      }
      return { ok: true };
    },
  );

  // 单条手动抓字幕
  app.post(
    '/api/v1/video/subtitle/fetch',
    secured('video:write', {
      schema: {
        operationId: 'videoSubtitleFetch',
        tags: TAG,
        summary: '手动抓取一条字幕（有番号走番号站，其余走迅雷 / Assrt / OpenSubtitles）',
        body: IdBody,
        response: { 200: SubtitleFetchResponse, 404: ErrorResponse },
      },
    }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const body = (req.body || {}) as { id?: string };
      const item = (
        await sql<{
          id: string;
          rel_path: string;
          code: string | null;
          nfo_name: string | null;
          nfo_year: number | null;
          nfo_imdb_id: string | null;
        }>`
          select id, rel_path, code, nfo_name, nfo_year, nfo_imdb_id
            from video_items where id = ${body.id ?? ''}
        `.execute(k.db)
      ).rows[0];
      if (!item) return reply.code(404).send({ error: Err.notFound, message: 'video not found' });

      let abs: string;
      try {
        abs = resolveAnyPath(VIDEO_ROOT(), item.rel_path);
      } catch {
        return reply.code(404).send({ error: Err.notFound, message: 'file missing' });
      }

      // 同目录已经有同名字幕：不重复下载，直接告诉前端「用这条」
      // （用户点「在线搜索字幕」时手上可能已经有一条，重下一份是白跑一轮外网）
      const beside = findSubtitleBeside(abs);
      if (beside) {
        await markSubState(k, item.id, SUB_STATE.OK);
        return {
          state: SUB_STATE.OK,
          reason: 'exists',
          path: beside,
          name: path.basename(beside),
        };
      }

      // ① 能提出番号：先走 avsubtitles 五步链路
      const code = item.code || jpMetaOf(item.rel_path).code;
      let jpReason = '';
      if (code) {
        // ⛔ 不能传 `waitMs: 0`：站点下载页有 6 秒倒计时，没等过就请求
        // `download_sub.php` 会拿到 302 → error_403，表现为 download_failed。
        //
        // 单条也要先登录：批量轮是「一轮登录一次、cookie 复用」，这条路径以前
        // 直接裸抓，只能吃站点「未登录每天 5 条」的额度 —— 用户在详情页连点两三次
        // 就撞 daily_limit，看起来像「搜字幕坏了」。
        let authCookie = '';
        const sub = subtitleConf(k);
        if (sub.javUser && sub.javPass) {
          const login = await loginSubtitleSite(sub.javUser, sub.javPass);
          if (login.ok) authCookie = login.cookie;
          else k.log.warn({ reason: login.reason }, 'avsubtitles 单条抓取登录失败，按未登录处理');
        }
        const result = await fetchSubtitle(code, authCookie ? { authCookie } : {});
        if (result.state === SUB_STATE.OK && result.text) {
          const written = tryWriteSubtitleBeside(abs, result.text, '.srt');
          if ('error' in written) {
            // 盘满 / 只读 / SMB 掉线：网络上是下到了的，但落盘失败，别报成「站点没有」
            await markSubState(k, item.id, SUB_STATE.FAILED);
            return {
              state: SUB_STATE.FAILED,
              reason: `write_failed: ${written.error}`,
              path: null,
              name: null,
            };
          }
          await markSubState(k, item.id, SUB_STATE.OK);
          return {
            state: SUB_STATE.OK,
            reason: 'ok',
            path: written.path,
            name: path.basename(written.path),
          };
        }
        // 撞站点每日上限：再走多源也没意义（多源有自己的限额，但会让用户等更久），
        // 直接把真实原因报回去，界面提示「今天下载次数用完了」。
        if (result.limitReached) {
          await markSubState(k, item.id, result.state);
          return {
            state: result.state,
            reason: result.reason,
            path: null,
            limitReached: true,
          };
        }
        jpReason = result.reason;
      }

      // ② 番号站没有 / 提不出番号：退回普通多源（迅雷免配置，Assrt / OpenSubtitles 配了才用）
      const normal = await fetchNormalSubtitle(
        abs,
        {
          filename: path.basename(abs),
          nfoName: item.nfo_name,
          year: item.nfo_year,
          imdbId: item.nfo_imdb_id,
        },
        normalSubOptions(k),
      );
      await markSubState(k, item.id, normal.state);
      const got = normal.state === SUB_STATE.OK ? findSubtitleBeside(abs) : null;
      return {
        state: normal.state,
        // 番号站失败原因留在 reason 里，排查时能看出是「站点没中字」还是「多源也没找到」
        reason: jpReason ? `${jpReason} → ${normal.reason}` : normal.reason,
        path: got,
        name: got ? path.basename(got) : null,
      };
    },
  );

  // ---------------------------------------------------------------- 演员
  app.post(
    '/api/v1/video/jp_actor/profile',
    secured('video:read', {
      schema: {
        operationId: 'videoJpActorProfile',
        tags: TAG,
        summary: '演员档案（JavDB 确认身份 + 日文维基补三围；失败返回空档案）',
        body: ActorNameBody,
        response: { 200: ActorProfileResponse },
      },
    }),
    async (req: FastifyRequest) => {
      const body = (req.body || {}) as { name?: string };
      const profile = await actorProfileOrPlaceholder(String(body.name || ''), {
        dataDir: k.paths.dataDir,
      });
      // 顺手把档案写回 jp_actors（有就更新，没有就建）
      const key = actorKey(profile.name);
      await sql`
        insert into jp_actors (id, name, thumb_path, profile, updated_at)
        values (${key}, ${profile.name}, ${profile.avatarUrl}, ${JSON.stringify(profile)}, ${now()})
        on conflict(id) do update set
          name = excluded.name, thumb_path = excluded.thumb_path,
          profile = excluded.profile, updated_at = excluded.updated_at
      `.execute(k.db);
      // 档案里带了（新的）头像地址 → 立刻在后台落一份到本地，
      // 下次打开演员页 / 详情页就是磁盘命中，不用再等公网
      if (String(profile.avatarUrl ?? '').trim()) {
        void ensureActorAvatar(k, key, { force: true }).catch(() => null);
      }
      return {
        key: profile.key,
        name: profile.name,
        // 与列表 / 详情页同一个出口；档案刚拿到的地址还没落盘，
        // 客户端第一次取图时这个接口会即时抓一次
        avatarUrl: actorAvatarUrlOf({
          id: profile.key,
          thumb_path: profile.avatarUrl,
          avatar_file: null,
        }),
        birthday: profile.birthday,
        heightCm: profile.heightCm,
        bust: profile.bust,
        waist: profile.waist,
        hips: profile.hips,
        birthplace: profile.birthplace,
        source: profile.source,
      };
    },
  );

  app.get(
    '/api/v1/video/jp_actor/list',
    secured('video:read', {
      schema: {
        operationId: 'videoJpActorList',
        tags: TAG,
        summary: '演员列表（影片数 / 未看数 / 热度 / 封面片 / 收藏 / 档案）',
        querystring: ActorListQuery,
        response: { 200: ActorListResponse },
      },
    }),
    async (req: FastifyRequest) => {
      const q = (req.query || {}) as {
        libraryId?: string;
        limit?: string;
        resolution?: string;
        jpTag?: string;
        genre?: string;
        sourceId?: string;
        includeBlocked?: string;
      };
      const limit = Math.max(1, Math.min(Number(q.limit) || 500, 2000));
      const owner = uidOf(req);
      // 屏蔽名单默认生效：被屏蔽的演员不进列表（但她在「显示已屏蔽」里能找回来）
      const includeBlocked = ['1', 'true', 'yes'].includes(
        String(q.includeBlocked || '').toLowerCase(),
      );

      // ⓪ 离线来源要先算：主查询就得排除离线影片。
      //    以前只在「② 补封面片」那一步过滤，结果离线影片照旧计入 count ——
      //    一部都读不到的演员照样挂在列表里（点进去全空），正是「SMB 没连上还看得见人」的原因。
      //    这里过滤后，全员离线的演员在 ① 里就没有任何关系行，聚合时自然不会出现。
      const offline = await offlineSmbPrefixes(k.db);
      const offlineFilter =
        offline.length > 0 ? sql`and ${offlineCond(offline, 'i.rel_path')}` : sql``;

      // ⓪' 演员页筛选：命中任意一部符合条件的影片，这个演员才算「有片」。
      //    与作品接口共用 jpActorFilterCond，两处口径不可能漂移。
      const filterCond = await jpActorFilterCond(k.db, q, 'i');

      // ① 轻量投影：一条「演员 × 作品」的关系行。判重 / 收藏 / 排序都在内存里做，
      //    一次捞完再聚合（注意 limit 20000 的上限）。
      const rows = (
        await sql<{
          actor_id: string;
          name: string;
          thumb_path: string | null;
          avatar_file: string | null;
          profile: string | null;
          cover_item_id: string | null;
          item_id: string;
          created_at: number | null;
          jp_hot_votes: number | null;
          jp_hot_score: number | null;
          watched: number | null;
        }>`
          select a.id as actor_id, a.name, a.thumb_path, a.avatar_file, a.profile, a.cover_item_id,
                 i.id as item_id, i.created_at,
                 coalesce(i.jp_hot_votes, 0) as jp_hot_votes,
                 coalesce(i.jp_hot_score, 0) as jp_hot_score,
                 exists(select 1 from video_watch w
                         where w.item_id = i.id and w.owner_id = ${owner}) as watched
            from jp_actors a
            join jp_actor_items ai on ai.actor_id = a.id
            join video_items i on i.id = ai.item_id
           where i.media_type = 'video'
             ${q.libraryId ? sql`and i.library_id = ${q.libraryId}` : sql``}
             ${offlineFilter}
             and ${filterCond}
           limit 60000
        `.execute(k.db)
      ).rows;

      const favs = new Set(
        (
          await sql<{ actor_key: string }>`
            select actor_key from video_actor_favorite where uid = ${owner}
          `.execute(k.db)
        ).rows.map((r) => r.actor_key),
      );

      const blocks = new Set(
        (
          await sql<{ actor_key: string }>`
            select actor_key from video_actor_block where uid = ${owner}
          `.execute(k.db)
        ).rows.map((r) => r.actor_key),
      );

      interface Agg {
        key: string;
        name: string;
        thumb: string;
        avatarFile: string;
        profile: string | null;
        count: number;
        unwatched: number;
        hot: number;
        hotTotal: number;
        scoreSum: number;
        rated: number;
        latest: number;
        /** 未看池（没未看时 = 全部）里「热度高 → 新」的第一部，作网格封面 */
        coverId: string | null;
        coverHot: number;
        coverAt: number;
        /** 用户在右键里手选的封面片（命中当前结果集才用，被筛掉就当没有） */
        handCover: string | null;
      }
      const map = new Map<string, Agg>();
      for (const r of rows) {
        // 屏蔽是这个用户的视图偏好：默认不出现，`includeBlocked=1` 时才一起返回
        if (!includeBlocked && blocks.has(r.actor_id)) continue;
        let g = map.get(r.actor_id);
        if (!g) {
          g = {
            key: r.actor_id,
            name: r.name,
            thumb: String(r.thumb_path || ''),
            avatarFile: String(r.avatar_file || ''),
            profile: r.profile ?? null,
            count: 0,
            unwatched: 0,
            hot: 0,
            hotTotal: 0,
            scoreSum: 0,
            rated: 0,
            latest: 0,
            coverId: null,
            coverHot: -1,
            coverAt: -1,
            handCover: null,
          };
          map.set(r.actor_id, g);
        }
        const votes = Number(r.jp_hot_votes) || 0;
        const score = Number(r.jp_hot_score) || 0;
        const at = Number(r.created_at) || 0;
        g.count += 1;
        if (!Number(r.watched)) g.unwatched += 1;
        if (votes > g.hot) g.hot = votes;
        g.hotTotal += votes;
        if (votes > 0) {
          g.scoreSum += score;
          g.rated += 1;
        }
        if (at > g.latest) g.latest = at;
        // 手选封面优先：只认「这一行正是她手选的那部片」——
        // 被筛选 / 离线挡掉时这一行根本不出现，自动回落到下面的默认规则。
        if (r.cover_item_id && String(r.cover_item_id) === r.item_id) {
          g.handCover = r.item_id;
        }
        // 封面只在「未看」里挑：全看过的人退化成全部（此时没有更好的选择）
        const eligible = !Number(r.watched);
        if (eligible || g.unwatched === 0) {
          if (votes > g.coverHot || (votes === g.coverHot && at > g.coverAt)) {
            g.coverId = r.item_id;
            g.coverHot = votes;
            g.coverAt = at;
          }
        }
      }

      // 手选封面压过默认的「最热未看片」；手选片不在当前结果集里就保持默认
      for (const g of map.values()) {
        if (g.handCover) g.coverId = g.handCover;
      }

      // ② 封面片补全：网格要的是「影片列表同构的一行」，前端才能直接按
      //    海报 / 剧照两套 URL 取值（封面图 ⇄ 缩略图切换天然支持）。
      const coverIds = [...map.values()].map((g) => g.coverId).filter(Boolean) as string[];
      const covers = new Map<string, ReturnType<typeof toItem>>();
      if (coverIds.length > 0) {
        const full = (
          await sql<MediaRow>`
            select v.*, cast(v.mtime / 1000 as integer) as taken_at,
                   exists(select 1 from video_watch w
                           where w.item_id = v.id and w.owner_id = ${owner}) as watched,
                   exists(select 1 from video_favorites f
                           where f.item_id = v.id and f.owner_id = ${owner}
                             and f.media_type = 'video') as favorite
              from video_items v
             where v.id in (${sql.join(coverIds.map((id) => sql`${id}`), sql`, `)})
               ${offline.length > 0 ? sql`and ${offlineCond(offline, 'v.rel_path')}` : sql``}
          `.execute(k.db)
        ).rows;
        for (const row of full) covers.set(row.id, toItem(row));
      }

      // 有演员还没落盘头像 → 后台排一趟缓存任务；返回给客户端的地址是本地出口，
      // 首次取图时该出口也会即时抓一次，两条路都能出图
      if ([...map.values()].some((g) => !g.avatarFile)) {
        void k.tasks
          .enqueueIfIdle('video.actor.avatarCache', { limit: 600 }, { maxAttempts: 1 })
          .catch(() => null);
      }

      const items = [...map.values()].map((g) => {
        let profile: Record<string, unknown> = {};
        if (g.profile) {
          try {
            profile = JSON.parse(g.profile) as Record<string, unknown>;
          } catch {
            profile = {};
          }
        }
        const num = (v: unknown) => {
          const n = Number(v);
          return Number.isFinite(n) && n > 0 ? Math.round(n) : 0;
        };
        return {
          key: g.key,
          name: g.name,
          // 兼容旧字段名（历史 UI 读 items / favorite / sampleCover）
          items: g.count,
          favorite: favs.has(g.key),
          blocked: blocks.has(g.key),
          // 本地缓存出口：头像源是第三方站点，客户端只跟本机通信
          avatarUrl: actorAvatarUrlOf({
            id: g.key,
            thumb_path: g.thumb,
            avatar_file: g.avatarFile,
            profile: g.profile,
          }),
          sampleCover: null,
          // —— 排序与卡片用的聚合值
          count: g.count,
          unwatchedCount: g.unwatched,
          hot: g.hot,
          hotTotal: g.hotTotal,
          scoreAvg: g.rated > 0 ? Math.round((g.scoreSum / g.rated) * 100) / 100 : 0,
          ratedCount: g.rated,
          latestCreateTime: g.latest,
          coverItem: g.coverId ? (covers.get(g.coverId) ?? null) : null,
          // —— 档案（抓不到就是 0 / 空串，前端整项不渲染）
          heightCm: num(profile.heightCm),
          weightKg: num(profile.weightKg),
          bust: num(profile.bust),
          waist: num(profile.waist),
          hip: num(profile.hip ?? profile.hips),
          cup: String(profile.cup ?? ''),
          birthday: String(profile.birthday ?? ''),
          birthplace: String(profile.birthplace ?? ''),
        };
      });

      // ③ 排序（2026-10-24 口径，逐级降级）：
      //    ① 已收藏 ② 有未看 ③ 未看多的 ④ 最新入库 ⑤ 热度 ⑥ 名字
      items.sort((a, b) => {
        let c = Number(b.favorite) - Number(a.favorite);
        if (c !== 0) return c;
        c = Number(b.unwatchedCount > 0) - Number(a.unwatchedCount > 0);
        if (c !== 0) return c;
        c = b.unwatchedCount - a.unwatchedCount;
        if (c !== 0) return c;
        c = b.latestCreateTime - a.latestCreateTime;
        if (c !== 0) return c;
        c = b.hot - a.hot;
        if (c !== 0) return c;
        return a.name.localeCompare(b.name, 'zh');
      });

      return { items: items.slice(0, limit), total: items.length };
    },
  );

  app.post(
    '/api/v1/video/jp_actor/favorite',
    secured('video:write', {
      schema: {
        operationId: 'videoJpActorFavorite',
        tags: TAG,
        summary: '收藏 / 取消收藏演员',
        body: Type.Object({ name: Type.String({ minLength: 1 }), favorite: Type.Boolean() }),
        response: { 200: OkResponse },
      },
    }),
    async (req: FastifyRequest) => {
      const body = (req.body || {}) as { name?: string; favorite?: boolean };
      const key = actorKey(String(body.name || ''));
      if (body.favorite) {
        await sql`
          insert into video_actor_favorite (uid, actor_key, actor_name, created_at)
          values (${uidOf(req)}, ${key}, ${String(body.name || '')}, ${now()})
          on conflict(uid, actor_key) do nothing
        `.execute(k.db);
      } else {
        await sql`
          delete from video_actor_favorite where uid = ${uidOf(req)} and actor_key = ${key}
        `.execute(k.db);
      }
      return { ok: true };
    },
  );

  app.post(
    '/api/v1/video/jp_actor/block',
    secured('video:write', {
      schema: {
        operationId: 'videoJpActorBlock',
        tags: TAG,
        summary: '屏蔽 / 取消屏蔽演员（只影响演员列表的默认视图）',
        body: Type.Object({
          name: Type.String({ minLength: 1 }),
          blocked: Type.Boolean(),
        }),
        response: { 200: OkResponse },
      },
    }),
    async (req: FastifyRequest) => {
      const body = (req.body || {}) as { name?: string; blocked?: boolean };
      const key = actorKey(String(body.name || ''));
      if (body.blocked) {
        await sql`
          insert into video_actor_block (uid, actor_key, actor_name, created_at)
          values (${uidOf(req)}, ${key}, ${String(body.name || '')}, ${now()})
          on conflict(uid, actor_key) do update set
            actor_name = excluded.actor_name
        `.execute(k.db);
      } else {
        await sql`
          delete from video_actor_block where uid = ${uidOf(req)} and actor_key = ${key}
        `.execute(k.db);
      }
      return { ok: true };
    },
  );

  app.post(
    '/api/v1/video/jp_actor/cover',
    secured('video:write', {
      schema: {
        operationId: 'videoJpActorCover',
        tags: TAG,
        summary: '设置 / 清除演员封面（itemId 为 null 恢复自动选片）',
        body: Type.Object({
          name: Type.String({ minLength: 1, maxLength: 64 }),
          itemId: Type.Union([Type.String({ minLength: 1 }), Type.Null()]),
        }),
        response: { 200: OkResponse },
      },
    }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const body = (req.body || {}) as { name?: string; itemId?: string | null };
      const name = String(body.name || '').trim();
      if (!name) {
        return reply.code(400).send({ error: Err.badRequest, message: 'name required' });
      }
      const key = actorKey(name);
      const itemId = body.itemId ?? null;
      if (itemId) {
        // 只能拿她自己的片当封面：关联表优先，老库（关联表还没重建）退回 nfo_actors 模糊匹配
        const hit = await sql`
          select v.id from video_items v
           where v.id = ${itemId}
             and (exists(select 1 from jp_actor_items ai
                          where ai.item_id = v.id and ai.actor_id = ${key})
                  or v.nfo_actors like ${'%' + name + '%'})
           limit 1
        `.execute(k.db);
        if (!hit.rows.length) {
          return reply
            .code(400)
            .send({ error: Err.badRequest, message: 'item not in actor works' });
        }
      }
      // 演员行可能还没建（没抓过档案）：on conflict 只动封面，不覆盖已有 thumb / profile。
      // 存的是 naked item id —— 片被删 / 换演员后自然落空，聚合时静默回落到默认规则。
      await sql`
        insert into jp_actors (id, name, thumb_path, profile, cover_item_id, updated_at)
        values (${key}, ${name}, null, null, ${itemId}, ${now()})
        on conflict(id) do update set
          cover_item_id = excluded.cover_item_id,
          updated_at = excluded.updated_at
      `.execute(k.db);
      return { ok: true };
    },
  );

  app.get(
    '/api/v1/video/jp_actor/favorites',
    secured('video:read', {
      schema: {
        operationId: 'videoJpActorFavorites',
        tags: TAG,
        summary: '我的演员收藏',
        response: {
          200: Type.Object({
            items: Type.Array(
              Type.Object(
                { key: Type.String(), name: Type.String() },
                { additionalProperties: true },
              ),
            ),
          }),
        },
      },
    }),
    async (req: FastifyRequest) => {
      const rows = (
        await sql<{ actor_key: string; actor_name: string }>`
          select actor_key, actor_name from video_actor_favorite
           where uid = ${uidOf(req)} order by created_at desc limit 500
        `.execute(k.db)
      ).rows;
      return { items: rows.map((r) => ({ key: r.actor_key, name: r.actor_name })) };
    },
  );

  // ---------------------------------------------------------------- 演员作品
  app.get(
    '/api/v1/video/jp_actor/works',
    secured('video:read', {
      schema: {
        operationId: 'videoJpActorWorks',
        tags: TAG,
        summary: '某演员在库的作品（未看优先，再按入库时间倒序）',
        querystring: ActorWorksQuery,
        response: { 200: ActorWorksResponse },
      },
    }),
    async (req: FastifyRequest) => {
      const q = (req.query || {}) as JpActorFilterQuery & {
        key?: string;
        name?: string;
        limit?: string;
      };
      // 作品要能一次取全（删片时按这份名单圈定范围），上限与演员列表对齐
      const limit = Math.max(1, Math.min(Number(q.limit) || 120, 2000));
      const owner = uidOf(req);
      const key = String(q.key || '').trim() || actorKey(String(q.name || ''));
      const name = String(q.name || '').trim();
      const offline = await offlineSmbPrefixes(k.db);
      // 与演员列表同一份筛选条件：列表写着 1 部，这里就只返回这 1 部
      const filterCond = await jpActorFilterCond(k.db, q, 'v');
      const libraryCond = q.libraryId
        ? sql`and v.library_id = ${String(q.libraryId)}`
        : sql``;

      const selectItems = async (where: any) =>
        (
          await sql<MediaRow>`
            select v.*, cast(v.mtime / 1000 as integer) as taken_at,
                   exists(select 1 from video_watch w
                           where w.item_id = v.id and w.owner_id = ${owner}) as watched,
                   exists(select 1 from video_favorites f
                           where f.item_id = v.id and f.owner_id = ${owner}
                             and f.media_type = 'video') as favorite
              from video_items v
             where v.media_type = 'video' and ${where}
               ${libraryCond}
               and ${filterCond}
               ${offline.length > 0 ? sql`and ${offlineCond(offline, 'v.rel_path')}` : sql``}
             -- 综合排序（收藏 → 未看 → 热度 → 评分 → 年份 → 入库 → id）
             -- ⚠️ 热度/评分必须在年份前面：用户要的是「同一女优内部按热度口碑排」，
             --    年份只作为热度口碑都相同时的兜底。
             order by
               case when exists (
                 select 1 from video_favorites f2
                  where f2.item_id = v.id and f2.owner_id = ${owner}
                    and f2.media_type = 'video'
               ) then 0 else 1 end,
               case when exists (
                 select 1 from video_watch w2
                  where w2.item_id = v.id and w2.owner_id = ${owner}
               ) then 1 else 0 end,
               coalesce(v.jp_hot_votes, 0) desc,
               coalesce(v.jp_hot_score, 0) desc,
               coalesce(v.nfo_year, 0) desc,
               v.created_at desc,
               v.id desc
             limit ${limit}
          `.execute(k.db)
        ).rows;

      // 优先走关联表；关联表可能是老库（还没重建过），此时退回 nfo_actors 模糊匹配。
      // ⚠️ 筛选状态下不能「查不到就兜底」：筛完本来就是 0 部，模糊匹配会把名字里
      //    含同样字样的别的演员的片捞出来。只有确认关联表里压根没这个演员才兜底。
      let rows: MediaRow[] = [];
      if (key) {
        rows = await selectItems(
          sql`v.id in (select item_id from jp_actor_items where actor_id = ${key})`,
        );
        if (rows.length === 0 && name) {
          const linked = await sql<{ n: number }>`
            select count(*) as n from jp_actor_items where actor_id = ${key}
          `.execute(k.db);
          if (Number(linked.rows[0]?.n || 0) === 0) {
            rows = await selectItems(sql`v.nfo_actors like ${'%' + name + '%'}`);
          }
        }
      }
      return { items: rows.map(toItem), total: rows.length };
    },
  );

  // 老库补齐：从 nfo_actors 全量派生演员关联（纯本地，不联网）
  app.post(
    '/api/v1/video/jp_actor/rebuild',
    secured('video:write', {
      schema: {
        operationId: 'videoJpActorRebuild',
        tags: TAG,
        summary: '从 nfo_actors 重建演员作品关联（老库补齐用）',
        body: Type.Object(
          {
            libraryId: Type.Optional(Type.String()),
            limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 200000 })),
          },
          { additionalProperties: true },
        ),
        response: {
          200: Type.Object(
            {
              items: Type.Integer(),
              actors: Type.Integer(),
              links: Type.Integer(),
              pruned: Type.Integer(),
            },
            { additionalProperties: true },
          ),
        },
      },
    }),
    async (req: FastifyRequest) => {
      const body = (req.body || {}) as { libraryId?: string; limit?: number };
      const result = await rebuildActorLinks(k.db, {
        libraryId: body.libraryId,
        limit: body.limit,
      });
      const pruned = await pruneOrphanActors(k.db);
      // 顺带入队「从 NFO 补演员头像」：重建只补关联，头像在 NFO 的 <actor><thumb> 里，
      // 老库不重读 NFO 永远是空的。任务里没缺口时秒退，重复点也不会有额外开销。
      void k.tasks
        .enqueueIfIdle('video.actor.thumbs', { libraryId: body.libraryId }, { maxAttempts: 1 })
        .catch(() => null);
      // 档案（身高 / 生日 / 出身地）要联网抓维基，慢；排在头像后面由队列串行跑
      void k.tasks
        .enqueueIfIdle('video.actor.profile', {}, { maxAttempts: 1 })
        .catch(() => null);
      return { ...result, pruned };
    },
  );

  // ---------------------------------------------------------------- 榜单
  const rankHandler = (kind: JpRankKind) => async (req: FastifyRequest) => {
    const body = (req.body || {}) as { period?: JpRankPeriod };
    const period: JpRankPeriod =
      body.period === 'weekly' || body.period === 'monthly' ? body.period : 'daily';
    const res = await fetchJpRank(kind, period, { db: k.db });
    const items = res.items;
    const codes = items.map((x) => x.code).filter(Boolean) as string[];
    const inLib = new Set(
      codes.length === 0
        ? []
        : (
            await sql<{ code: string }>`
                select distinct code from video_items
                 where code in (${sql.join(
                   codes.map((c) => sql`${c}`),
                   sql`, `,
                 )})
              `.execute(k.db)
          ).rows.map((r) => String(r.code)),
    );
    return {
      kind,
      period,
      stale: res.stale,
      snapshotAt: res.snapshotAt,
      items: items.map((x) => ({ ...x, inLibrary: x.code ? inLib.has(x.code) : false })),
    };
  };

  app.post(
    '/api/v1/video/jp_rank/movie',
    secured('video:read', {
      schema: {
        operationId: 'videoJpRankMovie',
        tags: TAG,
        summary: '日本片榜单（日/周/月），标出已在库',
        body: RankBody,
        response: { 200: RankResponse },
      },
    }),
    rankHandler('movie'),
  );

  app.post(
    '/api/v1/video/jp_rank/actor',
    secured('video:read', {
      schema: {
        operationId: 'videoJpRankActor',
        tags: TAG,
        summary: '日本演员榜单（日/周/月）',
        body: RankBody,
        response: { 200: RankResponse },
      },
    }),
    rankHandler('actor'),
  );

  // 清空榜单缓存（内存 + 落库快照）。站点改版后想立刻重抓，不必等新鲜期
  app.post(
    '/api/v1/video/jp_rank/clear',
    secured('video:write', {
      schema: {
        operationId: 'videoJpRankClear',
        tags: TAG,
        summary: '清空日系榜单缓存（内存 + 快照）',
        response: { 200: Type.Object({ cleared: Type.Integer() }) },
      },
    }),
    async () => ({ cleared: await clearRankSnapshots(k.db) }),
  );
}

async function markSubState(k: KernelApi, itemId: string, state: number): Promise<void> {
  // 失败类（站内无 / 无中文 / 失败）累加「尝试次数」，候选冷却按这个次数退避；
  // 成功（含「已有字幕」）清零 —— 将来用户删了字幕文件，还能立刻再补一次。
  await sql`
    update video_items
       set sub_fetch_state = ${state},
           sub_fetch_at = ${now()},
           sub_fetch_tries = ${
             state === SUB_STATE.OK ? sql`0` : sql`coalesce(sub_fetch_tries, 0) + 1`
           }
     where id = ${itemId}
  `.execute(k.db);
}

/**
 * 普通多源（迅雷 / Assrt / OpenSubtitles）的凭据。
 * 字幕源配在「影视设置 → 字幕」（k.config 的 `video.subtitle`），环境变量作容器部署的回退。
 *
 * 抽成一个函数是因为「按库批量补」和「播放器里单条搜」必须用同一份凭据，
 * 两处各写一遍早晚会漂。
 */
function normalSubOptions(k: KernelApi) {
  const subCfg = subtitleConf(k);
  return {
    assrtToken: (subCfg.assrtToken || String(process.env.COLANAS_ASSRT_TOKEN || '')).trim(),
    openSubtitlesKey: (
      subCfg.openSubtitlesKey || String(process.env.COLANAS_OPENSUBTITLES_KEY || '')
    ).trim(),
    xunlei: subCfg.xunlei,
  };
}

/**
 * 自动补字幕（日本片 + 普通影视）。
 *
 * 分派规则：
 *   * 日本电影库：先按番号走 avsubtitles；提不出番号 / 站内无中字时，
 *     退回普通多源（迅雷 / Assrt / OpenSubtitles）；
 *   * 其它库：直接走普通多源。
 *
 * 状态 3/4/5（站内无 / 无中文 / 失败）默认 7 天后重回候选，
 * 因为站点后来补了字幕也能被发现；状态 2（文件名提不出片号）不重试。
 * 命中 avsubtitles 每日上限立刻中止整轮，不做重试风暴。
 */
export async function fetchSubtitlesForLibrary(
  k: KernelApi,
  libraryId: string,
  onProgress?: (pct: number, done?: number, total?: number) => void,
  /** 用户主动点「立即下载」/ 打开自动开关：无视 7 天失败冷却，失败态也重抓。
   *  启动 / 每日定时保持 false，避免每次启动都把失败项全扫一遍。 */
  force = false,
  /** 任务被取消时返回 true，用于长跑循环及时退出 */
  isCanceled?: () => Promise<boolean>,
): Promise<number> {
  const lib = (
    await sql<{ id: string; auto_subtitle: number; lib_type: string | null; jp_movie: number }>`
      select id, auto_subtitle, lib_type, jp_movie from video_libraries where id = ${libraryId}
    `.execute(k.db)
  ).rows[0];
  if (!lib || !Number(lib.auto_subtitle)) return 0;

  const isJp =
    String(lib.lib_type || '').trim().toLowerCase() === 'jp_movie' || Number(lib.jp_movie) === 1;
  const rawRetry = Number(k.config.get('video.subtitleRetryDays'));
  const retryDays = Number.isFinite(rawRetry) ? Math.max(0, Math.min(rawRetry, 365)) : 7;
  /**
   * 失败后的退避条件（两种入口共用）。
   *
   * 以前 `force`（「立即下载」/ 详情页单条）完全忽略冷却：980 条已知「站内没字幕」的
   * 片子每次点都要从头跑一遍，一次 1.5~2 小时，用户看到的永远是「还有一堆要补」，
   * 分不清「真没下到」和「重复跑同一批」。
   *
   * 现在按尝试次数退避：第 1 次失败等 `video.subtitleRetryDays`（默认 7 天），
   * 第 2 次 ×2、第 3 次 ×3…封顶 30 天；网络类失败（FAILED）第一次只等 1 天，
   * 这类多半是站点临时挂了，第二天往往就好。`retryDays = 0` 表示用户明确要求
   * 「每次都重试」，此时不做冷却（保持老行为）。
   */
  const retryCond =
    retryDays > 0
      ? sql`coalesce(sub_fetch_at, 0) <= ${now()} - (
            case
              when sub_fetch_state = ${SUB_STATE.FAILED} and coalesce(sub_fetch_tries, 0) <= 1 then 1
              else min(30, ${retryDays} * max(coalesce(sub_fetch_tries, 0), 1))
            end
          ) * 86400`
      : sql`1 = 1`;
  // 离线来源上的文件连读都读不到，别去下字幕（会一路超时/失败）
  const offline = await offlineSmbPrefixes(k.db);

  // 字幕源凭据（与「播放器里单条搜字幕」共用同一份，见 normalSubOptions）
  const subCfg = subtitleConf(k);
  const normalOpts = normalSubOptions(k);

  // 登录 avsubtitles：登录后不再受「每天 5 个字幕」限制（未登录一天只能下 5 个）。
  // 一轮只登录一次，cookie 复用于本轮所有条目；登录失败就退回未登录（还能下，只是有上限）。
  let authCookie = '';
  if (isJp && subCfg.javUser && subCfg.javPass) {
    const login = await loginSubtitleSite(subCfg.javUser, subCfg.javPass);
    if (login.ok) {
      authCookie = login.cookie;
      k.log.info('avsubtitles 登录成功，本轮解除每日 5 条限制');
    } else {
      k.log.warn({ reason: login.reason }, 'avsubtitles 登录失败，本轮按未登录处理（每天限 5 条）');
    }
  }

  // 单轮批量上限：
  //   未登录 —— 每条要 2~4 次外网请求 + 6 秒倒计时，一轮只处理 12~30 条，
  //            免得把扫描收尾拖成十几分钟；
  //   已登录 —— 每日上限已解除，没有再压着批量的理由，放大到 300 / 60 一次抓一大批。
  const batchLimit = authCookie ? (isJp ? 300 : 60) : isJp ? 30 : 12;
  // 登录后连着跑：候选没清空就一直续下一轮，直到跑完 / 撞站点每日上限 / 超时 / 被取消。
  const continuous = Boolean(authCookie) && force;
  const startedAt = Date.now();
  // 安全阀：连续跑最多 2 小时，避免一条坏数据把任务队列占死。
  const maxRunMs = 2 * 60 * 60 * 1000;

  let done = 0;
  let processed = 0;
  let stopRound = false;
  /**
   * 每种结局各多少条。
   *
   * 以前只记「处理了几条 / 下到几条」，用户看到 900 条跑完 0 命中完全没法追问是
   * 「站点确实没有」还是「请求全失败」—— 2026-12-05 那次两种都混在 NOT_FOUND 里，
   * 排查花了一整天。现在收尾打一行带分类的日志。
   */
  const stats = { exists: 0, ok: 0, notfound: 0, nochinese: 0, nocode: 0, failed: 0 };
  /**
   * 本次任务已尝试过的条目 id。
   * force 模式下失败条目会留在候选池里，所以「候选非空」不等于「还有新活」——
   * 只有当下一轮取到的候选**全是**已试过的，才说明真的穷尽了，可以收工。
   */
  const attempted = new Set<string>();

  /**
   * 候选口径只写这一处：分页取数和「本轮总数」用同一段 WHERE，
   * 否则界面上的总数和实际要处理多少部对不上。
   */
  const candidateCond = sql`
           library_id = ${libraryId} and media_type = 'video'
           ${offline.length > 0 ? sql`and ${offlineCond(offline, 'rel_path')}` : sql``}
           and (
             sub_fetch_state = ${SUB_STATE.PENDING}
             or (
               sub_fetch_state in (${SUB_STATE.NOT_FOUND}, ${SUB_STATE.NO_CHINESE}, ${SUB_STATE.FAILED})
               and ${retryCond}
             )
           )`;

  // 本轮的总条数：开工前算清、整轮沿用。
  // 不能用 batchLimit（那是「一批最多取多少」，登录后固定 300）当总数，
  // 也不能每批把「剩余候选」当总数上报 —— 总数会 300 → 240 → 60 一路缩水，
  // 界面看起来就像「刚刚还显示 300，现在没了」。
  const roundTotal = Math.max(
    0,
    Number(
      (
        await sql<{ n: number }>`
          select count(*) as n from video_items where ${candidateCond}
        `.execute(k.db)
      ).rows[0]?.n ?? 0,
    ),
  );

  while (true) {
    const items = (
      await sql<{
        id: string;
        rel_path: string;
        code: string | null;
        nfo_name: string | null;
        nfo_year: number | null;
        nfo_imdb_id: string | null;
      }>`
        select id, rel_path, code, nfo_name, nfo_year, nfo_imdb_id
          from video_items
         where ${candidateCond}
         order by ${
           force
             ? // 强制模式下按「上次尝试时间」升序：本轮刚抓过（失败）的排到队尾，
               // 反复点「立即下载」才能轮到下一批，而不是永远卡在最老那 30 条。
               sql`coalesce(sub_fetch_at, 0) asc, created_at asc`
             : sql`created_at asc`
         } limit ${batchLimit}
      `.execute(k.db)
    ).rows;

    // 候选清空 = 这一轮跑完了
    if (items.length === 0) break;

    // 全是已试过的 = 候选穷尽（force 模式下失败条目会留在池子里，不能只看非空）
    if (continuous && items.every((it) => attempted.has(it.id))) {
      k.log.info({ processed, done }, 'avsubtitles 候选已全部尝试过，收工');
      break;
    }

    for (let i = 0; i < items.length; i += 1) {
      // 条数一起报：光看百分号会误以为没动。
      // 分母是整轮候选总数（固定值），所以数字只会往上走；封顶 99 是因为
      // 任务还没结束，队列收尾时才置 100。
      const pct = roundTotal > 0 ? Math.min(99, Math.floor((processed / roundTotal) * 100)) : 0;
      onProgress?.(pct, processed, roundTotal);
      processed += 1;
      const item = items[i];
      attempted.add(item.id);
      // 已有同名字幕就跳过（不覆盖用户自己放的字幕）
      let abs: string;
      try {
        // 影视库来源可以是任意本机盘 / UNC，必须走 resolveAnyPath；
        // 只用 resolveInRoot(filesRoot) 会把绝对路径全部判成越界，任务秒退、一条都不处理
        abs = resolveAnyPath(VIDEO_ROOT(), item.rel_path);
      } catch {
        continue;
      }
      if (findSubtitleBeside(abs)) {
        await markSubState(k, item.id, SUB_STATE.OK);
        stats.exists += 1;
        continue;
      }

      // ① 日本片：先按番号找中文站字幕
      if (isJp) {
        const code = item.code || jpMetaOf(item.rel_path).code;
        if (code) {
          // ⛔ 不能传 `waitMs: 0`：站点下载页有 6 秒倒计时，没等过就请求
          // `download_sub.php` 会拿到 302 → error_403，表现为 download_failed。
          const result = await fetchSubtitle(code, authCookie ? { authCookie } : {});
          if (result.limitReached) {
            k.log.warn('avsubtitles daily limit reached, stop this round');
            stopRound = true;
            break;
          }
          if (result.state === SUB_STATE.OK && result.text) {
            const written = tryWriteSubtitleBeside(abs, result.text, '.srt');
            if ('error' in written) {
              // 下到了但写不进去（盘满 / 只读 / SMB 掉线）：记失败态，别算命中，
              // 否则界面上「下载了 N 条」，播放器里却找不到字幕。
              k.log.warn({ id: item.id, err: written.error }, '字幕写盘失败');
              await markSubState(k, item.id, SUB_STATE.FAILED);
              stats.failed += 1;
              continue;
            }
            await markSubState(k, item.id, SUB_STATE.OK);
            done += 1;
            stats.ok += 1;
            continue;
          }
          // 提不出番号 / 站点没有中字：继续走普通多源兜底
        }
      }

      // ② 普通多源（迅雷免配置；Assrt / OpenSubtitles 配了才用）
      const normal = await fetchNormalSubtitle(
        abs,
        {
          filename: path.basename(abs),
          nfoName: item.nfo_name,
          year: item.nfo_year,
          imdbId: item.nfo_imdb_id,
        },
        normalOpts,
      );
      await markSubState(k, item.id, normal.state);
      if (normal.state === SUB_STATE.OK) {
        done += 1;
        stats.ok += 1;
      } else if (normal.state === SUB_STATE.NOT_FOUND) {
        stats.notfound += 1;
      } else if (normal.state === SUB_STATE.NO_CHINESE) {
        stats.nochinese += 1;
      } else if (normal.state === SUB_STATE.NO_CODE) {
        stats.nocode += 1;
      } else {
        stats.failed += 1;
      }
    }

    // 撞到站点每日上限：不管连不连续跑都停（再跑也是白跑）
    if (stopRound) break;

    // 非连续模式（未登录 / 自动定时）：一轮跑完就收
    if (!continuous) break;

    // 连续模式：本轮候选可能没清空（比如这批全失败但还在 force 候选里），
    // 没到上限就接着跑下一轮，把剩下的候选也过一遍。
    if (Date.now() - startedAt > maxRunMs) {
      k.log.warn({ processed, done }, 'avsubtitles 连续抓取达到 2 小时安全阀，停止');
      break;
    }
    if (isCanceled && (await isCanceled())) {
      k.log.info({ processed, done }, 'avsubtitles 连续抓取被取消');
      break;
    }
  }
  // 收尾一行说明：命中多少、站点没有多少、请求失败多少。0 命中时用户/维护者
  // 能直接从日志判断是「站点没字幕」还是「请求挂了」，不用再猜。
  k.log.info(
    { library: libraryId, jp: isJp, processed, downloaded: done, ...stats },
    'video.subtitle.fetch 本轮结束',
  );
  if (processed > 0 && stats.ok === 0 && stats.exists === 0) {
    k.log.warn(
      { library: libraryId, ...stats },
      stats.failed > 0
        ? '本轮一条也没下到：多数是请求失败（网络 / 站点异常），不是站点没字幕；已按失败态短冷却，明天会重试'
        : '本轮一条也没下到：站点确实没有这些条目（含无中文），已按「无字幕」冷却',
    );
  }
  return done;
}
