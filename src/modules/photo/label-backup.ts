import crypto from 'node:crypto';
import { sql } from 'kysely';
import type { KernelApi } from '../../../kernel/types';

/**
 * 外部描述导入 → 场景 / 活动标签替换，以及导入前的旧标签备份。
 *
 * 为什么需要：`captions.jsonl` 里的 `tags` / `activity` 是主力机 VLM 识别出来的，
 * 比 NAS 上本地模型准确；用户要的是「导入后场景页 / 活动页直接显示这批新标签」，
 * 而不是只进搜索索引。替换前把旧标签整份抄进 `photo_label_backup`，
 * 一个 batch 对应一次导入，可随时按 batch 回滚。
 *
 * 三张表一起处理（口径不能分叉）：
 *   · photo_scenes        —— top-1 单标签，搜索 / 相册规则 / 老页面用
 *   · photo_scene_tags    —— 多标签 + 置信出口，场景页用
 *   · photo_activities    —— 活动标签，活动页用
 */

export interface CaptionLabelItem {
  photoId: string;
  tags: string[];
  /** captions 行里是否带 tags 字段（老数据可能只有 caption） */
  hasTags: boolean;
  activity: string;
  /** 行里是否带 activity 字段（空串表示「确认没有活动」） */
  hasActivity: boolean;
}

export interface LabelReplaceReport {
  /** 参与替换的照片数（有场景或活动可写） */
  photos: number;
  /** 写入的 top-1 场景行数 */
  scenes: number;
  /** 写入的多标签场景行数 */
  sceneTags: number;
  /** 写入的活动行数 */
  activities: number;
  /** 备份批次 id；没有替换任何内容时为空串 */
  backupBatch: string;
  /** 备份下来的旧标签行数 */
  backupRows: number;
}

const now = () => Math.floor(Date.now() / 1000);
const CHUNK = 300;

function dedupe(values: string[]): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of values) {
    const v = String(raw ?? '').trim();
    if (!v || seen.has(v)) continue;
    seen.add(v);
    out.push(v.slice(0, 64));
  }
  return out;
}

/** 活动字段可能是「聚餐、散步」这种复合串：拆开写多条，统计才能按活动聚合 */
function splitActivities(value: string): string[] {
  return dedupe(String(value || '').split(/[、,，/;；|]+/));
}

function idList(ids: string[]) {
  return sql.join(
    ids.map((id) => sql`${id}`),
    sql`, `,
  );
}

function rowValues(rows: unknown[][]) {
  return sql.join(
    rows.map((r) => sql`(${sql.join(r.map((v) => sql`${v}`), sql`, `)})`),
    sql`, `,
  );
}

/**
 * 用导入的 captions 替换场景 / 活动标签（先备份旧标签）。
 *
 * 只处理 `hasTags` / `hasActivity` 为 true 的照片：
 *   · 有 tags      → 备份并清空旧场景（top-1 + 多标签），写入新标签；
 *   · 有 activity  → 备份并清空旧活动；activity 为空串时就是「确认没有活动」，不写新行。
 * 没有对应字段的老行不碰，避免把「没给数据」误当成「没有标签」清掉。
 */
export async function replaceLabelsFromCaptions(
  k: KernelApi,
  owner: string,
  batchId: string,
  items: CaptionLabelItem[],
): Promise<LabelReplaceReport> {
  const report: LabelReplaceReport = {
    photos: 0,
    scenes: 0,
    sceneTags: 0,
    activities: 0,
    backupBatch: '',
    backupRows: 0,
  };
  const usable = items.filter(
    (i) => i.photoId && ((i.hasTags && i.tags.length > 0) || i.hasActivity),
  );
  if (usable.length === 0) return report;

  const ts = now();
  await sql`
    insert into photo_label_backup_batches
      (id, owner_id, source, created_at)
    values (${batchId}, ${owner}, 'caption_import', ${ts})
  `.execute(k.db);

  let backupRows = 0;
  let photos = 0;
  let scenes = 0;
  let sceneTags = 0;
  let activities = 0;

  for (let i = 0; i < usable.length; i += CHUNK) {
    const chunk = usable.slice(i, i + CHUNK);
    const sceneIds = chunk.filter((c) => c.hasTags && c.tags.length > 0).map((c) => c.photoId);
    const activityIds = chunk.filter((c) => c.hasActivity).map((c) => c.photoId);

    await k.db.transaction().execute(async (trx: any) => {
      // ---- 备份旧标签 ----
      if (sceneIds.length > 0) {
        const a = await sql`
          insert into photo_label_backup
            (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
          select ${batchId}, ${owner}, 'scene_tag', photo_id, label, score, gate,
                 'photo_scene_tags', ${ts}
            from photo_scene_tags
           where photo_id in (${idList(sceneIds)})
        `.execute(trx);
        backupRows += Number(a.numAffectedRows || 0);
        const b = await sql`
          insert into photo_label_backup
            (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
          select ${batchId}, ${owner}, 'scene', photo_id, label, score, '',
                 'photo_scenes', ${ts}
            from photo_scenes
           where photo_id in (${idList(sceneIds)})
        `.execute(trx);
        backupRows += Number(b.numAffectedRows || 0);
      }
      if (activityIds.length > 0) {
        const c = await sql`
          insert into photo_label_backup
            (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
          select ${batchId}, ${owner}, 'activity', photo_id, label, score, '',
                 'photo_activities', ${ts}
            from photo_activities
           where photo_id in (${idList(activityIds)})
        `.execute(trx);
        backupRows += Number(c.numAffectedRows || 0);
      }

      // ---- 清掉旧标签 ----
      if (sceneIds.length > 0) {
        await sql`delete from photo_scene_tags where photo_id in (${idList(sceneIds)})`.execute(trx);
        await sql`delete from photo_scenes where photo_id in (${idList(sceneIds)})`.execute(trx);
      }
      if (activityIds.length > 0) {
        await sql`delete from photo_activities where photo_id in (${idList(activityIds)})`.execute(trx);
      }

      // ---- 写入新标签 ----
      const tagRows: unknown[][] = [];
      const sceneRows: unknown[][] = [];
      const actRows: unknown[][] = [];
      for (const item of chunk) {
        const tags = item.hasTags ? dedupe(item.tags).slice(0, 12) : [];
        if (tags.length > 0) {
          // 场景页读的是多标签表；top-1 取模型输出里最靠前的标签，
          // 保持「一个主场景」的老口径（搜索 / 相册规则仍按这一条匹配）。
          for (const tag of tags) {
            tagRows.push([item.photoId, tag, 1, 'confident', ts]);
          }
          sceneRows.push([item.photoId, tags[0], 1, ts]);
        }
        if (item.hasActivity) {
          for (const label of splitActivities(item.activity).slice(0, 4)) {
            actRows.push([item.photoId, label, 1, ts]);
          }
        }
      }
      // 单条 SQL 的多行 values 控制在 200 行以内，避免变量数超限
      for (let p = 0; p < tagRows.length; p += 200) {
        await sql`
          insert into photo_scene_tags (photo_id, label, score, gate, updated_at)
          values ${rowValues(tagRows.slice(p, p + 200))}
        `.execute(trx);
      }
      for (let p = 0; p < sceneRows.length; p += 200) {
        await sql`
          insert into photo_scenes (photo_id, label, score, updated_at)
          values ${rowValues(sceneRows.slice(p, p + 200))}
        `.execute(trx);
      }
      for (let p = 0; p < actRows.length; p += 200) {
        await sql`
          insert into photo_activities (photo_id, label, score, updated_at)
          values ${rowValues(actRows.slice(p, p + 200))}
        `.execute(trx);
      }
      // 打过锁之后，AI 重新识别不会再把这三张标签表覆盖回去。
      const lockedIds = [...new Set([...sceneIds, ...activityIds])];
      if (lockedIds.length > 0) {
        await sql`
          update photo_items set labels_locked = 1 where id in (${idList(lockedIds)})
        `.execute(trx);
      }
      photos += new Set(chunk.map((c) => c.photoId)).size;
      scenes += sceneRows.length;
      sceneTags += tagRows.length;
      activities += actRows.length;
    });
  }

  await sql`
    update photo_label_backup_batches
       set photo_count = ${photos},
           scene_rows = ${scenes},
           scene_tag_rows = ${sceneTags},
           activity_rows = ${activities}
     where id = ${batchId}
  `.execute(k.db);

  report.photos = photos;
  report.scenes = scenes;
  report.sceneTags = sceneTags;
  report.activities = activities;
  report.backupBatch = batchId;
  report.backupRows = backupRows;
  return report;
}

export interface LabelBackupBatch {
  id: string;
  ownerId: string;
  source: string;
  photoCount: number;
  sceneRows: number;
  sceneTagRows: number;
  activityRows: number;
  createdAt: number;
  restoredAt: number | null;
}

export async function listLabelBackups(
  k: KernelApi,
  owner: string,
  isAdmin: boolean,
  limit: number,
): Promise<LabelBackupBatch[]> {
  const rows = (
    isAdmin
      ? await sql<Record<string, any>>`
          select * from photo_label_backup_batches
           order by created_at desc limit ${limit}
        `.execute(k.db)
      : await sql<Record<string, any>>`
          select * from photo_label_backup_batches
           where owner_id = ${owner}
           order by created_at desc limit ${limit}
        `.execute(k.db)
  ).rows;
  return rows.map((r) => ({
    id: String(r.id),
    ownerId: String(r.owner_id || ''),
    source: String(r.source || ''),
    photoCount: Number(r.photo_count) || 0,
    sceneRows: Number(r.scene_rows) || 0,
    sceneTagRows: Number(r.scene_tag_rows) || 0,
    activityRows: Number(r.activity_rows) || 0,
    createdAt: Number(r.created_at) || 0,
    restoredAt: r.restored_at == null ? null : Number(r.restored_at),
  }));
}

export interface RestoreReport {
  ok: boolean;
  reason?: 'not_found' | 'forbidden';
  photos: number;
  sceneTags: number;
  scenes: number;
  activities: number;
}

/**
 * 按 batch 回滚：用备份行覆盖一次导入改过的所有照片标签。
 *
 * 回滚是「整批还原」：先删当前批次涉及照片的标签，再从备份表按 kind 回插，
 * 这样导入后再让 AI 重跑过也不会把两批结果混在一起。
 */
export async function restoreLabelBatch(
  k: KernelApi,
  owner: string,
  isAdmin: boolean,
  batchId: string,
): Promise<RestoreReport> {
  const batch = (
    await sql<{ owner_id: string }>`
      select owner_id from photo_label_backup_batches where id = ${batchId}
    `.execute(k.db)
  ).rows[0];
  if (!batch) return { ok: false, reason: 'not_found', photos: 0, sceneTags: 0, scenes: 0, activities: 0 };
  if (!isAdmin && String(batch.owner_id || '') !== owner) {
    return { ok: false, reason: 'forbidden', photos: 0, sceneTags: 0, scenes: 0, activities: 0 };
  }

  const ids = (
    await sql<{ photo_id: string }>`
      select distinct photo_id from photo_label_backup where batch_id = ${batchId}
    `.execute(k.db)
  ).rows.map((r) => String(r.photo_id));

  let photos = 0;
  let sceneTags = 0;
  let scenes = 0;
  let activities = 0;
  const ts = now();
  for (let i = 0; i < ids.length; i += CHUNK) {
    const chunk = ids.slice(i, i + CHUNK);
    await k.db.transaction().execute(async (trx: any) => {
      await sql`delete from photo_scene_tags where photo_id in (${idList(chunk)})`.execute(trx);
      await sql`delete from photo_scenes where photo_id in (${idList(chunk)})`.execute(trx);
      await sql`delete from photo_activities where photo_id in (${idList(chunk)})`.execute(trx);

      const a = await sql`
        insert into photo_scene_tags (photo_id, label, score, gate, updated_at)
        select photo_id, label, score, coalesce(nullif(gate, ''), 'confident'), ${ts}
          from photo_label_backup
         where batch_id = ${batchId} and kind = 'scene_tag'
           and photo_id in (${idList(chunk)})
      `.execute(trx);
      sceneTags += Number(a.numAffectedRows || 0);
      const b = await sql`
        insert into photo_scenes (photo_id, label, score, updated_at)
        select photo_id, label, score, ${ts}
          from photo_label_backup
         where batch_id = ${batchId} and kind = 'scene'
           and photo_id in (${idList(chunk)})
      `.execute(trx);
      scenes += Number(b.numAffectedRows || 0);
      const c = await sql`
        insert into photo_activities (photo_id, label, score, updated_at)
        select photo_id, label, score, ${ts}
          from photo_label_backup
         where batch_id = ${batchId} and kind = 'activity'
           and photo_id in (${idList(chunk)})
      `.execute(trx);
      activities += Number(c.numAffectedRows || 0);
      // 回滚后这批照片不再持有外部标签，解除锁定，允许 AI 重新识别覆盖。
      await sql`
        update photo_items set labels_locked = 0 where id in (${idList(chunk)})
      `.execute(trx);
      photos += chunk.length;
    });
  }

  await sql`
    update photo_label_backup_batches set restored_at = ${ts} where id = ${batchId}
  `.execute(k.db);

  return { ok: true, photos, sceneTags, scenes, activities };
}

export function newLabelBatchId(): string {
  return crypto.randomBytes(9).toString('base64url');
}

/**
 * 解除「导入标签锁定」。
 *
 * 锁定是「外部标签优先」的开关：解除后，下一次 AI 识别会重新写场景 / 活动。
 * 只清当前账号相册来源内的照片（超管可清全库）。
 */
export async function unlockImportedLabels(
  k: KernelApi,
  owner: string,
  isAdmin: boolean,
): Promise<number> {
  const res = isAdmin
    ? await sql`
        update photo_items set labels_locked = 0 where labels_locked = 1
      `.execute(k.db)
    : await sql`
        update photo_items set labels_locked = 0
         where labels_locked = 1
           and library_id in (select id from photo_library_scope where owner_id = ${owner})
      `.execute(k.db);
  return Number(res.numAffectedRows || 0);
}

/** 当前账号（或超管全库）还有多少张照片处于「导入标签锁定」状态 */
export async function countLockedLabels(
  k: KernelApi,
  owner: string,
  isAdmin: boolean,
): Promise<number> {
  const row = (
    isAdmin
      ? await sql<{ n: number }>`
          select count(*) as n from photo_items where labels_locked = 1
        `.execute(k.db)
      : await sql<{ n: number }>`
          select count(*) as n from photo_items
           where labels_locked = 1
             and library_id in (select id from photo_library_scope where owner_id = ${owner})
        `.execute(k.db)
  ).rows[0];
  return Number(row?.n) || 0;
}
