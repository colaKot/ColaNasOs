import { sql } from 'kysely';
import type { ServerModule } from '../../../kernel/types';
import { PHOTO_SCHEMAS } from './schemas';
import { registerPhotoAi } from './ai';
import { enqueueScanOnce } from './ai/vision';
import { registerPhotoBackup } from './backup';
import { startContentMd5Backfill } from './content-md5-backfill';
import { registerPhotoCleanup } from './curation';
import { registerPhotoMap } from './map';
import { registerPhotoMemories } from './memories';
import { registerPhotoRetrieval } from './retrieval';
import { scanLibrary, type LibraryRow } from './scan';
import { isMediaFile } from './exif';
import { bindLibraryWatch } from '../library-watch';
import { registerExtraRoot } from '../files/fs-root';

import { PHOTO_MIGRATIONS } from './migrations';
import { makePhotoHelpers } from './helpers';
import { registerPhotoLibrary } from './routes/library';
import { registerPhotoTimeline } from './routes/timeline';
import { registerPhotoAlbums } from './routes/albums';
import { registerPhotoSmartRules } from './routes/smart-rules';
import { registerPhotoDelete } from './routes/delete';
import { registerPhotoLive } from './routes/live';
import { purgeExpiredTrash } from './delete';
import { registerPhotoGeo } from './routes/geo';
import { registerPhotoGrowth } from './routes/growth';
import { registerPhotoHome } from './routes/home';
import { registerPhotoMcp } from './mcp';
import { registerPhotoPhash } from './phash';
import { registerPhotoScanPolicy } from './routes/scan-policy';
import { registerPhotoThumbsCache } from './routes/thumbs-cache';
import { shouldSkipName, watchPolicyOf } from './scan-policy';
import { registerPhotoUpload } from './routes/upload';
import { registerPhotoMapTile } from './routes/map-tile';
import { registerPhotoCaptions } from './captions';
import { registerPhotoJourney } from './journey';

/**
 * SP3-02 photo：库 / 时间轴 / 搜索 / 相册（一期）。
 *
 *   POST /api/v1/photo/libraries        新建库（指向 files 根内的目录）
 *   GET  /api/v1/photo/libraries        库列表
 *   POST /api/v1/photo/libraries/remove 删除库（级联清理索引与相册成员）
 *   POST /api/v1/photo/scan             扫描索引（缺省扫描全部库）
 *   GET  /api/v1/photo/timeline         时间轴（taken_at 倒序，排序键 cursor）
 *   GET  /api/v1/photo/item             单张详情
 *   GET  /api/v1/photo/search           关键词 + 时间范围
 *   GET  /api/v1/photo/stats            总量与时间跨度
 *   POST /api/v1/photo/albums           新建相册
 *   GET  /api/v1/photo/albums           相册列表
 *   GET  /api/v1/photo/albums/items     相册成员（时间轴序）
 *   POST /api/v1/photo/albums/add       加入成员
 *   POST /api/v1/photo/albums/remove    移出成员
 *   POST /api/v1/photo/albums/delete    删除相册
 *
 * 人脸 / 场景 / 活动 / 地图 / 语义搜索 / 以图搜图 / 重复照片 依赖 AI 与向量库，
 * 属后续批次；一期先保证「库 → 索引 → 时间轴 / 相册 / 搜索」闭环。
 */
export const photo: ServerModule = {
  id: 'photo',
  prefix: '/api/v1/photo',
  permissions: ['photo:read', 'photo:write'],

  migrations: PHOTO_MIGRATIONS,

  async register(app, k) {
    for (const schema of PHOTO_SCHEMAS) app.addSchema(schema);
    // 相册来源可以是任意本机目录：启动时恢复已登记的绝对来源根，
    // 否则重启后的缩略图 / AI 识别会把绝对路径判成越界（403）。
    const libs = await sql<{ root_path: string }>`
  select distinct root_path from photo_libraries where root_path <> ''
`.execute(k.db);
    for (const r of libs.rows) {
      if (/^[a-zA-Z]:[\\/]/.test(r.root_path) || r.root_path.startsWith('\\\\')) {
        registerExtraRoot(r.root_path);
      }
    }

    const libWatch = bindLibraryWatch<LibraryRow>({
      k,
      domain: 'photo',
      load: async () => (await sql<LibraryRow>`select * from photo_libraries`.execute(k.db)).rows,
      scan: (lib, subDir) => scanLibrary(k.db, lib, undefined, subDir),
      // 增量重扫同样要认视频：只判图片的话，往相册目录里丢个 mp4 永远不会被索引
      accept: (name) => isMediaFile(name) && !shouldSkipName(k, name),
      policy: () => watchPolicyOf(k),
      // 相册库最大：几万张照片 + Windows 上缩略图读取 / 杀毒 / 索引都会触发 fs.watch。
      // 冷却 10 分钟，避免同一批目录被反复重扫（added=0）把 CPU 和客户端刷新拖死；
      // App 上传走 upload 路由自己的即时扫描，不受这个冷却影响。
      watchCooldownMs: 10 * 60 * 1000,
    });
    // 订阅关系要 refresh() 才建立，bindLibraryWatch 只建空壳 + 定时校验。
    // 不调的话：fs.watch 根本不会订阅相册根目录，6 小时周期校验遍历的 libs
    // 也是空的 —— 两条路一起断，往相册目录拷照片永远不会被索引，只有手动点
    // 「扫描」才刷新（2026-11-26 用户反馈：好几天前传的照片一直不出现在相册里）。
    // music 早就补过这一步，photo / video 当时漏了。
    await libWatch.refresh();
    await registerPhotoAi(app, k);
    await registerPhotoMap(app, k);
    await registerPhotoRetrieval(app, k);
    await registerPhotoCleanup(app, k);
    await registerPhotoMemories(app, k);
    await registerPhotoBackup(app, k);
    const h = makePhotoHelpers(k, libWatch);
    await registerPhotoLibrary(app, k, h);
    await registerPhotoTimeline(app, k, h);
    await registerPhotoAlbums(app, k, h);
    await registerPhotoSmartRules(app, k, h);
    await registerPhotoGeo(app, k, h);
    await registerPhotoGrowth(app, k, h);
    await registerPhotoHome(app, k, h);
    await registerPhotoMcp(app, k);
    await registerPhotoPhash(app, k);
    await registerPhotoScanPolicy(app, k, h, libWatch);
    await registerPhotoThumbsCache(app, k, h);
    await registerPhotoUpload(app, k);
    await registerPhotoMapTile(app, k);
    await registerPhotoCaptions(app, k);
    // 旅程回放（Trip → Stop → Leg）：与 /photo/map/journey 并存，
    // 后者是足迹地图画线用的「按 12 小时间隔切段」，判据和结构都不是一回事。
    await registerPhotoJourney(app, k);
    await registerPhotoDelete(app, k, h);
    await registerPhotoLive(app, k, h);

    // 重启后自动接着识别：还有没识别的照片就入队一次。
    // 开关关着 / 已暂停 / 已经全部识别完 都直接跳过（判断在 enqueueScanOnce 里）。
    // 结果要落日志：以前 .catch(() => null) 把「为什么没启动」全吞了，
    // 用户只看到任务栏空闲、排查无从下手（2026-11-06）。
    if (k.background.enabled) {
      void enqueueScanOnce(k)
        .then((r) => k.log.info({ ...r }, 'photo.ai autostart'))
        .catch((err) => k.log.warn({ err: String(err) }, 'photo.ai autostart failed'));

      // 全库内容指纹回填：老库 content_md5 基本都是 NULL，不补的话手机备份
      // 会把已经备份过的照片全部重新传一遍。启动即跑、限速分批、重启自动续跑。
      startContentMd5Backfill(k);

      // 回收站保留 30 天：启动先清一次，之后每小时一次（unref 不阻止进程退出）
      void purgeExpiredTrash(k).catch(() => null);
      const purgeTimer = setInterval(() => {
        void purgeExpiredTrash(k).catch(() => null);
      }, 3600_000);
      purgeTimer.unref?.();
    } else {
      k.log.info('[dev] 重叠模式：跳过相册 AI 续跑 / 指纹回填 / 回收站清理');
    }
  },
};
