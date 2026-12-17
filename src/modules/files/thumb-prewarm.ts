import { sql } from 'kysely';
import type { KernelApi } from '../../../kernel/types';
import { migrateLegacyFlatThumbs, thumbLastRequestAt, warmThumbCache } from './thumb';

/**
 * 相册 320px 缩略图后台预热。
 *
 * 320px 是相册所有小图共用的尺寸（网格、相册封面、地图标记、旅程照片条等）。
 * 用户空闲（最近 20s 没有任何前台缩略图请求）时，用**单并发**慢慢把
 * photo_items 里所有未删除照片的 320px 缩略图生成到磁盘缓存，之后打开
 * 相册/旅程直接命中缓存。
 *
 * 1024px 大图和 640px 中图不预热，用户点开/看到时按需生成。
 * 66k 张 × 320px 平均约 25KB ≈ 1.6GB，配额 3GB 内；生成前先排最近的照片，
 * 视频排最后（抽帧较慢）。
 */

const PREWARM_SIZE = 320;
const IDLE_BEFORE_ITEM_MS = 20_000;
const IDLE_POLL_MS = 5_000;
const ITEM_GAP_MS = 20;
const PROGRESS_EVERY = 1000;

const started = new WeakSet<object>();

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitUntilIdle(): Promise<void> {
  while (Date.now() - thumbLastRequestAt() < IDLE_BEFORE_ITEM_MS) {
    await sleep(IDLE_POLL_MS);
  }
}

async function run(k: KernelApi): Promise<void> {
  await sleep(20_000);
  if (!k.media.available()) return;
  // 先把旧平铺缓存移到 legacy/<前两位>/（只移动文件，很快；失败由兼容读取兜底）
  try {
    const moved = await migrateLegacyFlatThumbs(k);
    if (moved > 0) k.log.info({ moved }, 'legacy thumbnail cache migrated');
  } catch {
    /* 迁移失败不影响后续预热 */
  }

  let paths: string[];
  try {
    const rows = await sql<{ path: string }>`
      select rel_path as path
        from photo_items
       where in_trash = 0
         and rel_path <> ''
       group by rel_path
       order by case when max(media_kind) = 'image' then 0 else 1 end,
                max(taken_at) desc
    `.execute(k.db);
    paths = rows.rows.map((r) => String(r.path || '')).filter(Boolean);
  } catch {
    return;
  }
  if (!paths.length) return;

  let generated = 0;
  let cached = 0;
  let skipped = 0;

  for (let i = 0; i < paths.length; i += 1) {
    await waitUntilIdle();
    if (!k.media.available()) break;
    const res = await warmThumbCache(k, paths[i], PREWARM_SIZE);
    if (res === 'generated') {
      generated += 1;
      await sleep(ITEM_GAP_MS);
    } else if (res === 'cached') {
      cached += 1;
    } else {
      skipped += 1;
    }
    if ((i + 1) % PROGRESS_EVERY === 0) {
      k.log.info({ done: i + 1, total: paths.length, generated, cached, skipped }, 'thumbs 320 prewarm progress');
    }
  }

  k.log.info(
    { total: paths.length, generated, cached, skipped },
    'album 320px thumbnail prewarm finished',
  );
}

export function kickJourneyThumbPrewarm(k: KernelApi): void {
  const key = k as unknown as object;
  if (started.has(key)) return;
  started.add(key);
  void run(k).catch((err) => {
    k.log.warn({ err: String((err as Error)?.message || err) }, 'thumbnail prewarm failed');
  });
}