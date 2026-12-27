import { sql } from 'kysely';
import { backfillTablePinyin } from '../pinyin';
import type { KernelApi, ServerModule } from '../../../kernel/types';
import { VIDEO_SCHEMAS } from './schemas';
import { scanVideoLibrary, type VideoLibraryRow } from './scan';
import { isVideoFile } from './ffmpeg';
import { isImageFile } from '../photo/exif';
import { bindLibraryWatch } from '../library-watch';
import {
  buildUnc,
  normalizeConnType,
  parseUnc,
  probeSmb,
  verifySmbShare,
  openSmbPassword,
  sealSmbPassword,
  uncPathOf,
  ONLINE_NO,
  ONLINE_UNKNOWN,
  ONLINE_YES,
} from './smb';
import { registerJpRoutes, fetchSubtitlesForLibrary } from './jp-routes';
import { backfillActorThumbs } from './jp-links';
import { fetchActorProfile } from './jp-actor';

import { absoluteInput, isAbsoluteInput, registerExtraRoot } from '../files/fs-root';
import {
  registerSourceRoots,
  sourcesOfMany,
  type VideoSourceRow,
} from './sources';
import { VIDEO_MIGRATIONS } from './migrations';
import { makeVideoHelpers } from './helpers';

/**
 * 库里还有没刮过的条目吗（判据与 `video.scrape.auto` 候选集一致）。
 * 只取是否存在，limit 1，比 count(*) 便宜。
 */
/**
 * notfound / 无源覆盖的条目在「源升级或网络恢复」后要能被自动刮削重新尝试。
 *
 * 以前候选只认 `nfo_updated_at is null`，等于「刮过一次失败就永久放弃」——
 * 2026-12-01 实测：javbus 早已可用、又新接 r18.dev，但目录里 9 部缺失片的
 * `nfo_updated_at` 全被旧的一次 notfound 写死了，自动刮削**永远碰不到它们**，
 * 这就是「源修好了却仍刮不到」的死结。故加一个失败重试窗口：`source='none'`
 * 且超过该天数，重新进候选。窗口够长，不会变成「每次扫描重刮同一批」的抖动。
 */
const SCRAPE_RETRY_DAYS = 7;

/** 自动刮削候选的 WHERE 片段（失败重试窗口版），三处触发共用同一口径 */
function scrapeCandidateCond(cutoff: number) {
  return sql`
    and coalesce(match_nfo, 1) <> 0
    and (
      nfo_updated_at is null
      or (coalesce(nfo_source, 'none') = 'none' and nfo_updated_at < ${cutoff})
    )
  `;
}

async function hasPendingScrape(db: any, libraryId: string): Promise<boolean> {
  const cutoff = Math.floor(Date.now() / 1000) - SCRAPE_RETRY_DAYS * 86400;
  const rows = (
    await sql<{ n: number }>`
      select 1 as n from video_items
       where library_id = ${libraryId}
         and media_type = 'video'
         ${scrapeCandidateCond(cutoff)}
       limit 1
    `.execute(db)
  ).rows;
  return rows.length > 0;
}

/**
 * 入库即补字幕。
 *
 * 以前只有「启动 / 打开库开关 / 手动立即下载」三处会入队，扫描完什么都不做，
 * 所以新入库的片子永远停在 PENDING —— 用户看到的是「自动补字幕好像停了」。
 * 库上显式开了 auto_subtitle 且本轮确有新增才排队（enqueueIfIdle 自带去重）。
 */
function kickSubtitleFetch(
  k: KernelApi,
  lib: { id: string; auto_subtitle?: number | null },
  added: number,
): void {
  if (Number(lib.auto_subtitle) !== 1 || added <= 0) return;
  void k.tasks
    .enqueueIfIdle('video.subtitle.fetch', { libraryId: lib.id }, { maxAttempts: 2 })
    .catch(() => null);
}
import { registerVideoLibrary } from './routes/library';
import { registerVideoItems } from './routes/items';
import { registerVideoSeriesDisplay } from './routes/series-display';
import { registerVideoFacets } from './routes/facets';
import { registerVideoPlayback } from './routes/playback';
import { registerVideoSubtitles } from './routes/subtitles';
import { registerVideoCollections } from './routes/collections';
import { registerVideoBrowse } from './routes/browse';
import { registerVideoDuplicates, deleteVideoItems } from './routes/duplicates';
import { registerVideoImageFolders } from './routes/image-folders';
import { registerVideoSmartAlbums } from './routes/smart-albums';
import { registerVideoScrape } from './routes/scrape';
import { registerVideoSearch } from './routes/search';
import { registerVideoActorAvatar } from './routes/actor-avatar';
import { cacheActorAvatars, fillActorThumbsBySearch, fillActorThumbsFromTmdb } from './actor-avatars';
import { fillActorThumbsFromGfriends } from './actor-avatars-gfriends';
import { computeScrapeStats, saveScrapeStats } from './scrape-stats';
import { registerVideoSettings, hlsRoot, transcodeConf, trickplayConf } from './routes/settings';
import { registerVideoTrickplay } from './routes/trickplay';
import { importExternalTrickplay, relocateTrickplayCache, runTrickplayForLibrary } from './trickplay';
import { scrapeItem } from './scrape';

/**
 * SP3-03 video：库 / 索引 / 列表 / 详情 / 搜索 / 海报 / 播放（一期）。
 *
 *   POST /api/v1/video/libraries        新建库
 *   GET  /api/v1/video/libraries        库列表
 *   POST /api/v1/video/libraries/remove 删除库（级联清理索引）
 *   POST /api/v1/video/scan             扫描索引（ffmpeg 提取时长/宽高/编码/字幕）
 *   GET  /api/v1/video/list             列表（多维排序 + 筛选；`series=none` 只看影片）
 *   GET  /api/v1/video/list/count       条目数（总数 / 已刮削）
 *   GET  /api/v1/video/home             首页四段（来源 / 推荐 / 继续观看 / 每库最近添加）
 *   POST /api/v1/video/watch            标记已观看（电视剧可展开全部集）
 *   POST /api/v1/video/scrape/start     刮削单条（番号优先 → TMDB）
 *   POST /api/v1/video/scrape/batch     批量刮削
 *   POST /api/v1/video/scrape/cleanup   清空刮削结果
 *   POST /api/v1/video/tmdb/search      手动搜 TMDB（纠正刮错）
 *   GET/POST /api/v1/video/tmdb/settings 刮削设置
 *   GET  /api/v1/video/art              刮削海报 / 剧照
 *   GET  /api/v1/video/series           剧集列表（剧名序 + cursor）
 *   GET  /api/v1/video/series/items     某部剧的季 / 集
 *   GET  /api/v1/video/item             详情
 *   GET  /api/v1/video/stats            总片数 / 总时长
 *   GET  /api/v1/video/poster           海报（懒生成 + 文件缓存）
 *   GET  /api/v1/video/subtitles        外挂字幕列表（同目录同主名）
 *   GET  /api/v1/video/subtitle         读一条字幕并转 WebVTT
 *   GET  /api/v1/video/stream           播放 / 下载（复用 files 的 Range / ETag）
 *
 * 合集 / 剧集 / 刮削 / 转码会话（videoPlayer）属二期；
 * 海报与探测目前直接调用 ffmpeg，后续收敛到 media sidecar。
 */
/** 监控订阅的「库 × 来源」复合视图：一个库有多个来源时，每个来源单独订阅一个根 */
export interface VideoWatchTarget extends VideoLibraryRow {
  /** 本次订阅对应的来源根（= 该来源的 root_path） */
  watchRoot?: string;
}

export const video: ServerModule = {
  id: 'video',
  prefix: '/api/v1/video',
  // 图片库 / 混合库复用相册的图片元数据读取（EXIF 宽高与拍摄时间）
  dependsOn: ['photo'],
  permissions: ['video:read', 'video:write'],

  migrations: VIDEO_MIGRATIONS,

  async register(app, k) {
    for (const schema of VIDEO_SCHEMAS) app.addSchema(schema);
    // 影视来源可以是任意本机目录：启动时恢复绝对来源根（缩略图 / 播放 / 字幕都要用）。
    // 来源表是权威清单；`video_libraries.root_path` 只兜住「来源行缺失」的老数据。
    const srcRows = await sql<VideoSourceRow>`
      select * from video_library_sources
    `.execute(k.db);
    registerSourceRoots(srcRows.rows);

    // ---- SMB 在线状态心跳（主机经常关机）
    // 每 20s 对「超过 25s 没检查过」的 SMB 来源做一次 1s 超时的 TCP 探测，写回 online_state。
    // 读接口据此隐藏离线来源的内容；从离线恢复为在线时自动入队补扫，用户不用手动点探测。
    const probeTick = async () => {
      try {
        const cut = Math.floor(Date.now() / 1000) - 25;
        const rows = (
          await sql<{
            id: string;
            library_id: string;
            host: string | null;
            unc_path: string | null;
            root_path: string;
            online_state: number | null;
            smb_user: string | null;
            smb_password_enc: string | null;
          }>`
            select id, library_id, host, unc_path, root_path, online_state,
                   smb_user, smb_password_enc
              from video_library_sources
             where conn_type = 'smb'
               and (online_checked_at is null or online_checked_at <= ${cut})
             limit 200
          `.execute(k.db)
        ).rows;
        const byHost = new Map<string, typeof rows>();
        for (const r of rows) {
          let host = String(r.host || '').trim();
          if (!host) {
            try {
              host = parseUnc(String(r.unc_path || r.root_path)).host;
            } catch {
              continue;
            }
          }
          if (!host) continue;
          const arr = byHost.get(host) ?? [];
          arr.push(r);
          byHost.set(host, arr);
        }
        const checkedAt = Math.floor(Date.now() / 1000);
        for (const [host, list] of byHost) {
          let state = await probeSmb(host, { cacheMs: 0, timeoutMs: 1000 });
          // 端口通 ≠ 共享能读：服务在但共享没挂 / 凭据过期时，内容不该继续露出来
          if (state === ONLINE_YES) {
            const sample = list[0];
            const shareOk = await verifySmbShare(
              String(sample.root_path || ''),
              sample.smb_user ?? null,
              openSmbPassword(sample.smb_password_enc ?? null),
            );
            if (!shareOk) state = ONLINE_NO;
          }
          for (const r of list) {
            const prev = Number(r.online_state ?? ONLINE_UNKNOWN);
            await sql`
              update video_library_sources
                 set online_state = ${state}, online_checked_at = ${checkedAt}
               where id = ${r.id}
            `.execute(k.db);
            // 库上的状态只跟随主来源（root_path = 来源根），供首页卡片隐藏整库离线
            await sql`
              update video_libraries
                 set online_state = ${state}, online_checked_at = ${checkedAt}
               where id = ${r.library_id} and root_path = ${r.root_path}
            `.execute(k.db).catch(() => undefined);
            if (state === ONLINE_YES && prev === ONLINE_NO) {
              void k.tasks
                .enqueueIfIdle('video.scan', { libraryId: r.library_id }, { maxAttempts: 1 })
                .catch(() => null);
            }
            // 状态翻转时广播：客户端据此「连上才让 SMB 内容出现」，不用自己定时轮询探测。
            // 只在翻转时发，正常心跳不产生事件（历史环形队列只有 256 条）。
            if (state !== prev) {
              k.events.emit('video.smb.online', {
                libraryId: r.library_id,
                sourceId: r.id,
                onlineState: state,
              });
            }
          }
        }
      } catch (err) {
        k.log.warn({ err: String(err) }, 'smb probe heartbeat failed');
      }
    };
    // 启动就先探一轮：否则「刚打开客户端」的 20s 内，SMB 库用的是上次关机前的旧状态，
    // 断网时会去碰不存在的网络盘（请求超时、列表空白却不说明原因）。
    // 不 await：探测失败也不能拖慢内核启动。
    if (k.background.enabled) {
      void probeTick();
      const probeTimer = setInterval(() => void probeTick(), 20_000);
      probeTimer.unref?.();
      app.addHook('onClose', async () => {
        clearInterval(probeTimer);
      });
    } else {
      k.log.info('[dev] 重叠模式：跳过影视 SMB 在线探测');
    }

    // 启动时先导入一次外部生成的图集（别的电脑本地生成 → 各库根 trickplay_out）。
    // 只搬现成的、不自动入队全量生成，避免每次开机把所有库重跑一遍。
    setTimeout(() => {
      void importExternalTrickplay(k)
        .then((r) => {
          if (r.imported > 0) k.log.info(r, 'video.trickplay import on boot');
        })
        .catch(() => null);
    }, 15_000).unref?.();

    const absLibs = await sql<{ root_path: string }>`
      select distinct root_path from video_libraries
    `.execute(k.db);
    for (const row of absLibs.rows) {
      if (isAbsoluteInput(row.root_path)) registerExtraRoot(absoluteInput(row.root_path));
    }
    // SMB 来源刚被探测为在线时，入队补扫（任务队列保证去重 / 失败重试 / 重启续跑）
    k.tasks.register('video.scan', async (payload, ctx) => {
      const libraryId = String((payload as { libraryId?: string } | null)?.libraryId || '');
      if (!libraryId) return 0;
      const row = (
        await sql<VideoLibraryRow>`
          select * from video_libraries where id = ${libraryId}
        `.execute(k.db)
      ).rows[0];
      if (!row) return 0;
      // 百分比按来源粒度报，条目数按文件粒度报：一个来源要扫几万文件时，
      // 只给百分比的话面板会长时间停在 0%，看起来像没动
      let pct = 0;
      const r = await scanVideoLibrary(k.db, row, undefined, undefined, {
        prune: true,
        onProgress: (p) => {
          pct = p;
          void ctx.progress(p);
        },
        onFiles: (done, total) => void ctx.progress(pct, done, total),
      });
      // 入库即刮：本轮有新增，或库里还留着「没刮过」的条目（清空刮削结果 /
      // 上次联网失败后文件没变的情况）都要排队。且必须由库上的 auto_scrape 显式打开：
      // 复用 scrape_enabled 会让所有存量库在下次扫描后突然开始联网——那是替用户做决定。
      if (
        Number(row.auto_scrape) === 1 &&
        (r.added > 0 || (await hasPendingScrape(k.db, libraryId)))
      ) {
        void k.tasks
          .enqueueIfIdle('video.scrape.auto', { libraryId }, { maxAttempts: 1 })
          .catch(() => null);
      }
      // 进度条缩略图预览：扫完再排，避免和扫描本身的 IO 撞在一起。
      // 开关默认关闭；任务里还会再判一次，防止排队期间被关掉。
      if (trickplayConf(k).enabled) {
        void k.tasks
          .enqueueIfIdle('video.trickplay', { libraryId }, { maxAttempts: 2 })
          .catch(() => null);
      }
      // 扫完补字幕：库开了 auto_subtitle 且本轮有新增才排（以前扫描完全不触发，
      // 所以新片永远停在 PENDING，看起来像「自动补字幕停了」）
      kickSubtitleFetch(k, row, r.added);
      return r.added + r.updated;
    });
    // 进度条缩略图预览（Trickplay）：按库批量生成 sprite 图集。
    // payload 带 libraryId = 扫描后触发单库；空 payload = 全部库（设置页打开开关时入队）。
    // 已在缓存的条目直接跳过，所以重复入队的成本只是一次 SQL。
    // exclusive：缩略图生成单路串行——同一时刻只让一个库在跑，其余库排队中。
    k.tasks.register('video.trickplay', async (payload, ctx) => {
      if (!trickplayConf(k).enabled) return 0;
      const libraryId = String((payload as { libraryId?: string } | null)?.libraryId || '');
      // 兼容升级前入队的「空 payload 全库任务」：现在扫描/开关/补漏全部逐库入队，
      // 这类旧任务不该再存在。直接结束，避免它把整个库重跑一遍、还占住 exclusive
      // 锁让真正的逐库任务一直「排队中」（前端也挂不到它，因为 payload 没有 libraryId）。
      if (!libraryId) return 0;
      // 先导入外部生成好的图集（别的电脑本地生成，放在各库根 trickplay_out），
      // 这样下面的 runTrickplayForLibrary 会直接跳过这些已就绪的片。
      // 带 libraryId 时只扫该库，逐库任务不会互相重复扫描。
      const imp = await importExternalTrickplay(k, libraryId || undefined).catch(() => ({
        imported: 0,
        skipped: 0,
      }));
      if (imp.imported > 0) k.log.info(imp, 'video.trickplay import');
      const libs = (
        libraryId
          ? await sql<{ id: string }>`
              select id from video_libraries where id = ${libraryId}
            `.execute(k.db)
          : await sql<{ id: string }>`select id from video_libraries`.execute(k.db)
      ).rows;
      let generated = 0;
      for (const lib of libs) {
        const r = await runTrickplayForLibrary(k, lib.id, (pct, done, total) => {
          void ctx.progress(pct, done, total);
        });
        generated += r.generated;
        k.log.info(
          { library: lib.id, ...r },
          'video.trickplay',
        );
      }
      return generated;
    }, { exclusive: true });
    // 缩略图缓存目录迁移：把旧根下的库目录搬到 `<to>/trickplay`，成功后写回配置。
    // 进度按字节上报，客户端弹窗轮询 /tasks/:id 显示百分比，完成自动关闭。
    k.tasks.register('video.trickplay.relocate', async (payload, ctx) => {
      const to = String((payload as { to?: string } | null)?.to || '').trim();
      if (!to) return 0;
      const r = await relocateTrickplayCache(k, to, (done, total) =>
        void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      );
      k.log.info(r, 'video.trickplay.relocate');
      return r.moved;
    });
    // 每日刮削进度统计（2026-11-04）：只读本地库，不联网、几十毫秒。
    // 结果写 video_scrape_stats（一天一行），任务面板里也能看到这条跑过。
    k.tasks.register('video.scrape.progress', async (_payload, ctx) => {
      const stats = await computeScrapeStats(k.db);
      await saveScrapeStats(k.db, stats);
      // 进度条用「已刮 / 总数」，面板不用点进去就知道还差多少
      await ctx.progress(
        stats.total > 0 ? Math.round((stats.scraped / stats.total) * 100) : 100,
        stats.scraped,
        stats.total,
      );
      k.log.info(
        {
          scraped: stats.scraped,
          unscraped: stats.unscraped,
          noCNoSub: stats.noCNoSub,
        },
        'video.scrape.progress',
      );
      return 1;
    });
    // GFriends 头像仓库（2026-11-30）：日本演员头像最全的一份合集（10 万张，
    // 按名字索引）。前两级（NFO / TMDB）对日本演员基本拿不到照片，这一级专门
    // 补这个缺口。只写来源地址，图片仍由下面的 avatarCache 统一落盘。
    k.tasks.register('video.actor.gfriendsThumbs', async (payload, ctx) => {
      const p = payload as { force?: boolean } | null;
      const r = await fillActorThumbsFromGfriends(k, {
        force: p?.force === true,
        onProgress: (done, total) =>
          void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      });
      // 补上了新地址就立刻排一趟下载：用户不用等下一次启动才看到头像
      if (r.updated > 0) {
        void k.tasks
          .enqueueIfIdle('video.actor.avatarCache', {}, { maxAttempts: 1 })
          .catch(() => null);
      }
      return r.updated;
    });
    // 演员头像回填（2026-11-04）：老库的 thumb_path 全空，而 NFO 里其实带着
    // `<actor><thumb>`。增量扫描会跳过未变文件，所以必须单独读一趟 NFO。
    k.tasks.register('video.actor.thumbs', async (payload, ctx) => {
      const p = payload as { libraryId?: string } | null;
      const r = await backfillActorThumbs(k.db, {
        libraryId: p?.libraryId,
        onProgress: (done, total) =>
          void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      });
      k.log.info({ scanned: r.scanned, updated: r.updated }, 'video.actor.thumbs');
      return r.updated;
    });
    // 普通电影 / 剧集的演员头像没有来源（NFO 不带 actor thumb，刮削只取名字）：
    // 按已有 tmdb_id 回查一次 credits 把 profile_path 补进 thumb_path。
    // 只补空头像，已有 NFO 头像的演员一律不动。
    // 第二阶段再按**人名**搜一遍：没有 tmdb_id 的片、credits 里排在后面的人
    // 前者都覆盖不到，这两级合起来才是「尽量都有头像」。
    k.tasks.register('video.actor.tmdbThumbs', async (payload, ctx) => {
      const p = payload as { limit?: number } | null;
      const byCredits = await fillActorThumbsFromTmdb(k, {
        limit: p?.limit,
        onProgress: (done, total) =>
          void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      });
      const byName = await fillActorThumbsBySearch(k, {
        limit: p?.limit,
        onProgress: (done, total) =>
          void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      });
      const matched = byCredits.matched + byName.matched;
      k.log.info({ byCredits, byName, matched }, 'video.actor.tmdbThumbs');
      // 刚补上的地址还没落盘：补源之后立刻再排一趟下载，用户不用等下一次启动
      if (matched > 0) {
        void k.tasks
          .enqueueIfIdle('video.actor.avatarCache', {}, { maxAttempts: 1 })
          .catch(() => null);
      }
      return matched;
    });
    // 演员头像本地化：把 NFO / 档案里的第三方头像地址抓回本地目录，
    // 之后客户端只读本机（`/video/actor/avatar`）。首次全量约 500 张、
    // 并发 4，几分钟跑完；跑过之后再进任务会因为没有缺口秒退。
    k.tasks.register('video.actor.avatarCache', async (payload, ctx) => {
      const p = payload as { limit?: number } | null;
      const r = await cacheActorAvatars(k, {
        limit: p?.limit,
        onProgress: (done, total) =>
          void ctx.progress(total > 0 ? Math.round((done / total) * 100) : 100, done, total),
      });
      k.log.info(r, 'video.actor.avatarCache');
      return r.saved;
    });
    // 演员档案（身高 / 三围 / 生日 / 出身地）：来自日文维基，需要联网。
    // 头像不走这里（本地 NFO 就有），所以 withJavdb=false —— JavDB 不可达时
    // 每个演员要白等 8s 超时，一千多个演员就是几小时。
    k.tasks.register('video.actor.profile', async (payload, ctx) => {
      const p = payload as { limit?: number } | null;
      const limit = Math.max(1, Math.min(Number(p?.limit) || 600, 20000));
      const rows = (
        await sql<{ id: string; name: string }>`
          select a.id, a.name
            from jp_actors a
            left join jp_actor_items ai on ai.actor_id = a.id
           where coalesce(a.profile, '') = ''
           group by a.id, a.name
           order by count(ai.item_id) desc
           limit ${limit}
        `.execute(k.db)
      ).rows;
      const total = rows.length;
      if (total === 0) return 0;

      const nowSec = Math.floor(Date.now() / 1000);
      let done = 0;
      let filled = 0;
      const queue = [...rows];
      const worker = async () => {
        for (;;) {
          const a = queue.shift();
          if (!a) return;
          try {
            const prof = await fetchActorProfile(a.name, {
              dataDir: k.paths.dataDir,
              withJavdb: false,
              timeoutMs: 6000,
            });
            // 抓不到也落一条「已尝试」的占位（source 为空），避免每次都重新打维基；
            // 档案缓存 7 天过期，之后还会再试
            const body = prof ?? {
              key: a.id,
              name: a.name,
              avatarUrl: null,
              birthday: null,
              heightCm: null,
              bust: null,
              waist: null,
              hips: null,
              birthplace: null,
              source: [],
              fetchedAt: Date.now(),
            };
            await sql`
              update jp_actors set profile = ${JSON.stringify(body)}, updated_at = ${nowSec}
               where id = ${a.id}
            `.execute(k.db);
            if (prof) filled += 1;
          } catch {
            /* 单个失败不阻塞整批 */
          }
          done += 1;
          if (done % 5 === 0) void ctx.progress(Math.round((done / total) * 100), done, total);
        }
      };
      await Promise.all([worker(), worker(), worker()]);
      k.log.info({ total, filled }, 'video.actor.profile');
      return filled;
    });
    // 删除（后台任务）：查重页一次删几十个，SMB 上要几分钟。入队后客户端拿 taskId
    // 轮询进度，不再让 HTTP 请求顶着 30s 超时（2026-11-03 报的 TimeoutException）。
    k.tasks.register('video.items.delete', async (payload, ctx) => {
      const p = payload as { ids?: string[]; permanent?: boolean } | null;
      const ids = (p?.ids || []).filter((v) => typeof v === 'string' && v.trim() !== '');
      if (ids.length === 0) return 0;
      const r = await deleteVideoItems(k, ids, {
        onProgress: (done, total) =>
          void ctx.progress(
            Math.round((done / Math.max(1, total)) * 100),
            done,
            total,
          ),
        // 每条之间检查一次取消：跨卷复制一个 8 GB 的片要两分钟，不能等到全删完才发现
        shouldStop: () => ctx.isCanceled(),
        permanent: p?.permanent === true,
      });
      // 收尾上报真实条数：complete() 会把 done 对齐成 total，
      // 有失败时必须先把真实值写进去，否则界面显示「16/16 完成」但列表里还剩 8 个
      await ctx.progress(100, r.done.length, ids.length);
      if (r.failed.length > 0) {
        k.log.warn(
          { requested: ids.length, done: r.done.length, failed: r.failed.length },
          'video.items.delete: partial failure',
        );
        // 抛错让任务标记 failed：客户端弹窗能看到具体原因，也不会谎报全部成功
        throw new Error(
          `${r.failed.length} 个文件没删掉（成功 ${r.done.length}/${ids.length}）：` +
            r.failed
              .slice(0, 3)
              .map((f) => `${f.path.split('/').pop()} - ${f.error}`)
              .join('；'),
        );
      }
      return r.done.length;
    });
    // 自动字幕：扫描后 / 打开库开关时入队。此前只入队没有注册处理器，
    // 任务队列里是一次「未知任务」——看起来跑了，实际一个字幕都没下。
    // 日本片走 avsubtitles（番号），普通影视走多源（xunlei / assrt / opensubtitles）。
    k.tasks.register('video.subtitle.fetch', async (payload, ctx) => {
      const p = (payload || {}) as { libraryId?: string; force?: boolean };
      const libraryId = String(p.libraryId || '');
      if (!libraryId) return 0;
      // force 只来自用户主动触发（立即下载 / 打开开关）。
      // 不同 force 的 payload 不一样，enqueueIfIdle 不会把手动任务误判成重复的自动任务。
      return fetchSubtitlesForLibrary(
        k,
        libraryId,
        (pct, done, total) => void ctx.progress(pct, done, total),
        p.force === true,
        // 登录后是长跑（可能几小时），要能随时取消
        () => ctx.isCanceled(),
      );
    });
    // 启动即补字幕：开了「自动补字幕」的库在内核重启后立刻排一轮，
    // 不用等下一次扫描或每日调度（此前只有开关 / 扫描 / 每日定时器会入队）。
    try {
      const libs = (
        await sql<{ id: string }>`
          select id from video_libraries where auto_subtitle = 1
        `.execute(k.db)
      ).rows;
      for (const lib of libs) {
        await k.tasks
          .enqueueIfIdle('video.subtitle.fetch', { libraryId: lib.id }, { maxAttempts: 2 })
          .catch(() => null);
      }
      if (libs.length > 0) {
        k.log.info({ libs: libs.length }, 'video.subtitle.fetch enqueued on startup');
      }
    } catch (err) {
      k.log.warn({ err: String(err) }, 'video.subtitle startup enqueue failed');
    }
    // 自动刮削：一次最多补 batch 条，不递归续跑。
    // 理由：notfound 的条目会永远留在候选集里，链式续跑会变成"永远在刮"的死循环；
    // 剩下的量交给用户在设置页再点一次，或者由下一次扫描触发。
    k.tasks.register('video.scrape.auto', async (payload, ctx) => {
      const p = (payload || {}) as { libraryId?: string; batch?: number };
      const libraryId = String(p.libraryId || '');
      if (!libraryId) return 0;
      const lib = (
        await sql<{ auto_scrape: number | null; scrape_enabled: number | null }>`
          select auto_scrape, scrape_enabled from video_libraries where id = ${libraryId}
        `.execute(k.db)
      ).rows[0];
      if (!lib) return 0;
      // 排队后用户可能又把开关关了：执行前再确认一次
      if (Number(lib.auto_scrape) !== 1 || Number(lib.scrape_enabled) === 0) return 0;
      const batch = Math.max(1, Math.min(Number(p.batch) || 30, 200));
      const cutoff = Math.floor(Date.now() / 1000) - SCRAPE_RETRY_DAYS * 86400;
      const candidates = (
        await sql<{ id: string }>`
          select id from video_items
           where library_id = ${libraryId}
             -- 判据是 nfo_updated_at + 失败重试窗口（见 scrapeCandidateCond）：
             -- 既避免「失败一次就永久放弃」，也避免「每次扫描重刮同一批」。
             ${scrapeCandidateCond(cutoff)}
           order by created_at desc, id desc
           limit ${batch}
        `.execute(k.db)
      ).rows;
      let done = 0;
      for (let i = 0; i < candidates.length; i += 1) {
        const row = candidates[i];
        // 任务面板的进度条要动起来：按已处理条数上报（完成时队列会置 100）
        void ctx.progress(Math.round((i / candidates.length) * 100), i, candidates.length);
        try {
          const out = await scrapeItem(k, row.id, { mode: 'auto' });
          if (out.status === 'scraped') {
            done += 1;
          } else if (out.status === 'notfound') {
            // 已在网上搜过且确实没匹配：落 nfo_updated_at 让它退出候选集。
            // 否则同一批 notfound 每次扫描都被重刮一遍，进度永远不动、更老的条目排不上。
            // unavailable / failed（没网、限流）不落时间，网络恢复后还会重试。
            await sql`
              update video_items set nfo_updated_at = ${Math.floor(Date.now() / 1000)}
               where id = ${row.id}
            `.execute(k.db);
          }
        } catch (e) {
          // 单条失败不打断整批（网络抖动 / TMDB 限流都会发生）
          k.log.warn({ err: e, itemId: row.id }, 'video.scrape.auto: item failed');
        }
      }
      return done;
    });
    const libWatch = bindLibraryWatch<VideoWatchTarget>({
      k,
      domain: 'video',
      // 一个库 N 个来源 → 展开成 N 条订阅记录；复合键区分，事件里仍报真实库 id
      load: async () => {
        const libs = (await sql<VideoLibraryRow>`select * from video_libraries`.execute(k.db)).rows;
        const byLib = await sourcesOfMany(
          k.db,
          libs.map((l) => l.id),
        );
        const out: VideoWatchTarget[] = [];
        for (const lib of libs) {
          const srcs = byLib.get(lib.id) ?? [];
          if (srcs.length === 0) {
            out.push({ ...lib, watchRoot: lib.root_path });
            continue;
          }
          for (const src of srcs) {
            out.push({
              ...lib,
              // 覆盖来源相关字段，让 uncPathOf / 本地根解析都按「这一个来源」来
              root_path: src.root_path,
              conn_type: src.conn_type,
              host: src.host ?? null,
              share: src.share ?? null,
              sub_path: src.sub_path ?? null,
              unc_path: src.unc_path ?? null,
              smb_user: src.smb_user ?? null,
              smb_password_enc: src.smb_password_enc ?? null,
              watchRoot: src.root_path,
            });
          }
        }
        return out;
      },
      keyOf: (lib) => `${lib.id}|${lib.watchRoot ?? ''}`,
      idOf: (lib) => lib.id,
      scan: async (lib, subDir) => {
        const result = await scanVideoLibrary(k.db, lib, undefined, subDir, {
          sourceRoot: lib.watchRoot,
          // 整库监控触发的扫描也清理已删文件；子目录扫描不会 prune（数据不完整）
          prune: true,
        });
        // 下载完成后文件监控直接扫、不经过 video.scan 任务，挂在任务里的
        // 自动刮削钩子碰不到。判据与任务版一致：真有新增，或还有没刮过的存量条目
        // + 库显式开了「入库即刮」。enqueueIfIdle 自带去重，多子目录连续触发也只排一次。
        if (
          Number(lib.auto_scrape) === 1 &&
          (result.added > 0 || (await hasPendingScrape(k.db, lib.id)))
        ) {
          void k.tasks
            .enqueueIfIdle('video.scrape.auto', { libraryId: lib.id }, { maxAttempts: 1 })
            .catch(() => null);
        }
        // 进度条缩略图：监控扫到新增 / 替换的片子同样要补图集，不经过
        // `video.scan` 任务（那条钩子只挂在任务里）。enqueueIfIdle 自带去重，
        // 连续丢多个文件也只排一次。
        if (trickplayConf(k).enabled && (result.added > 0 || result.updated > 0)) {
          void k.tasks
            .enqueueIfIdle('video.trickplay', { libraryId: lib.id }, { maxAttempts: 2 })
            .catch(() => null);
        }
        // 新入库的片子补字幕（同一套判据：库开了自动字幕 + 真有新增）
        kickSubtitleFetch(k, lib, result.added);
        return result;
      },
      // 文件监控：视频 / 图片会入库；`.nfo` 不入库但**会触发增量扫描**，
      // 否则用户事后补一份 nfo，界面永远不更新（这条是真踩过的）
      accept: (name) => isVideoFile(name) || isImageFile(name) || /\.nfo$/i.test(name),
      remoteRootOf: (lib) => uncPathOf(lib),
    });
    // 同 photo：bindLibraryWatch 只建空壳，订阅要 refresh() 才建立。
    // 不调的话内核重启后往库目录丢新片不会触发增量扫描，要等人工改一次库配置。
    await libWatch.refresh();
    await registerJpRoutes(app, k);
    const h = makeVideoHelpers(k, libWatch);
    await registerVideoLibrary(app, k, h);
    await registerVideoItems(app, k, h);
    await registerVideoSearch(app, k, h);
    await registerVideoActorAvatar(app, k, h);
    await registerVideoSeriesDisplay(app, k);
    await registerVideoFacets(app, k, h);
    await registerVideoPlayback(app, k, h);
    await registerVideoTrickplay(app, k, h);
    await registerVideoSubtitles(app, k, h);
    await registerVideoCollections(app, k, h);
    await registerVideoBrowse(app, k, h);
    await registerVideoDuplicates(app, k, h);
    registerVideoImageFolders(app, k, h);
    await registerVideoSmartAlbums(app, k, h);
    await registerVideoScrape(app, k, h);
    await registerVideoSettings(app, k);
    // 演员头像本地化：升级后首次启动在后台补一趟（把第三方 CDN 的头像抓进
    // <dataDir>/actor-avatars）。没缺口时任务里是一次 SQL 秒退，重复启动无成本。
    // 延时 8s 让扫描 / 索引这类真正的启动任务先跑，别抢带宽。
    if (k.background.enabled && process.env.COLANAS_DISABLE_STARTUP_TASK_CHAIN !== '1') {
      const timer = setTimeout(() => {
        // 先 GFriends（日本演员的主力来源，命中率最高）→ 再 TMDB 补剩下的
        // → 最后统一下载落盘。队列串行执行，三个任务的顺序就是这里的顺序。
        void k.tasks
          .enqueueIfIdle('video.actor.gfriendsThumbs', {}, { maxAttempts: 1 })
          .then(() => k.tasks.enqueueIfIdle('video.actor.tmdbThumbs', {}, { maxAttempts: 1 }))
          .then(() => k.tasks.enqueueIfIdle('video.actor.avatarCache', {}, { maxAttempts: 1 }))
          .catch(() => null);
      }, 8000);
      timer.unref?.();
    }
    // 老数据的 search_pinyin 是空的（或只按文件名算过）：后台补齐，不阻塞启动。
    // nfo 里的中文名必须算进键里 —— 文件名多半是英文，光按 title 算出来的键
    // 拼音搜不到「奥德赛」这种中文名。判定条件写成「键里没有这个名字」而不是
    // 一次性置空，重跑也不会重复扫全表（补完一次就不再有行命中）。
    backfillTablePinyin(
      k,
      'video',
      'video_items',
      ['nfo_name', 'nfo_original_name', 'title', 'series', 'code'],
      `search_pinyin is null
        or (trim(coalesce(nfo_name, '')) <> ''
            and instr(search_pinyin, lower(trim(nfo_name))) = 0)
        or (trim(coalesce(nfo_original_name, '')) <> ''
            and instr(search_pinyin, lower(trim(nfo_original_name))) = 0)`,
    );
  },
};
