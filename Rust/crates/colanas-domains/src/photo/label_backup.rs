//! 外部描述导入后的标签替换 / 旧标签备份 / 按批次回滚（对齐 `photo/label-backup.ts`）。
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use super::util::{new_id, now_sec, q};

pub struct CaptionLabelItem {
    pub photo_id: String,
    pub tags: Vec<String>,
    pub has_tags: bool,
    pub activity: String,
    pub has_activity: bool,
}

pub struct LabelReplaceReport {
    pub photos: i64,
    pub scenes: i64,
    pub scene_tags: i64,
    pub activities: i64,
    pub backup_batch: String,
    pub backup_rows: i64,
}

impl LabelReplaceReport {
    pub fn to_json(&self) -> Value {
        json!({
            "photos": self.photos,
            "scenes": self.scenes,
            "sceneTags": self.scene_tags,
            "activities": self.activities,
            "backupBatch": self.backup_batch,
            "backupRows": self.backup_rows,
        })
    }
}

fn dedupe(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in values {
        let v = raw.trim().to_string();
        if v.is_empty() || !seen.insert(v.clone()) {
            continue;
        }
        out.push(v.chars().take(64).collect());
    }
    out
}

fn split_activities(value: &str) -> Vec<String> {
    let parts: Vec<String> = value
        .split(['、', ',', '，', '/', ';', '；', '|'])
        .map(|s| s.to_string())
        .collect();
    dedupe(&parts)
}

fn in_list(ids: &[String]) -> String {
    ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ")
}

fn row_values(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|r| format!("({})", r.join(", ")))
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn replace_labels_from_captions(
    state: &KernelState,
    owner: &str,
    batch_id: &str,
    items: &[CaptionLabelItem],
) -> Result<LabelReplaceReport, String> {
    let mut report = LabelReplaceReport {
        photos: 0,
        scenes: 0,
        scene_tags: 0,
        activities: 0,
        backup_batch: String::new(),
        backup_rows: 0,
    };
    let usable: Vec<&CaptionLabelItem> = items
        .iter()
        .filter(|i| {
            !i.photo_id.is_empty() && ((i.has_tags && !i.tags.is_empty()) || i.has_activity)
        })
        .collect();
    if usable.is_empty() {
        return Ok(report);
    }
    let ts = now_sec();
    let bid = batch_id.to_string();
    let own = owner.to_string();
    state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "insert into photo_label_backup_batches (id, owner_id, source, created_at)
                     values ({}, {}, 'caption_import', {ts})",
                    q(&bid),
                    q(&own)
                ),
                [],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;

    let mut backup_rows = 0i64;
    let mut photos = 0i64;
    let mut scenes = 0i64;
    let mut scene_tags = 0i64;
    let mut activities = 0i64;
    for chunk in usable.chunks(300) {
        let scene_ids: Vec<String> = chunk
            .iter()
            .filter(|c| c.has_tags && !c.tags.is_empty())
            .map(|c| c.photo_id.clone())
            .collect();
        let activity_ids: Vec<String> = chunk
            .iter()
            .filter(|c| c.has_activity)
            .map(|c| c.photo_id.clone())
            .collect();
        let mut tag_rows: Vec<Vec<String>> = Vec::new();
        let mut scene_rows: Vec<Vec<String>> = Vec::new();
        let mut act_rows: Vec<Vec<String>> = Vec::new();
        for item in chunk {
            let tags = if item.has_tags {
                let mut t = dedupe(&item.tags);
                t.truncate(12);
                t
            } else {
                Vec::new()
            };
            if !tags.is_empty() {
                for tag in &tags {
                    tag_rows.push(vec![
                        q(&item.photo_id),
                        q(tag),
                        "1".to_string(),
                        q("confident"),
                        ts.to_string(),
                    ]);
                }
                scene_rows.push(vec![
                    q(&item.photo_id),
                    q(&tags[0]),
                    "1".to_string(),
                    ts.to_string(),
                ]);
            }
            if item.has_activity {
                let mut acts = split_activities(&item.activity);
                acts.truncate(4);
                for label in &acts {
                    act_rows.push(vec![
                        q(&item.photo_id),
                        q(label),
                        "1".to_string(),
                        ts.to_string(),
                    ]);
                }
            }
        }
        let mut locked_ids: Vec<String> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        for id in scene_ids.iter().chain(activity_ids.iter()) {
            if seen_ids.insert(id.clone()) {
                locked_ids.push(id.clone());
            }
        }
        let photo_count = {
            let mut s = std::collections::HashSet::new();
            for c in chunk {
                s.insert(c.photo_id.clone());
            }
            s.len() as i64
        };
        let bid_c = batch_id.to_string();
        let own_c = owner.to_string();
        let counts = state
            .db
            .write(move |tx| {
                let mut backup_rows = 0i64;
                if !scene_ids.is_empty() {
                    let list = in_list(&scene_ids);
                    backup_rows += tx.execute(
                        &format!(
                            "insert into photo_label_backup
                              (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
                             select {}, {}, 'scene_tag', photo_id, label, score, gate,
                                    'photo_scene_tags', {ts}
                               from photo_scene_tags
                              where photo_id in ({list})",
                            q(&bid_c),
                            q(&own_c)
                        ),
                        [],
                    )? as i64;
                    backup_rows += tx.execute(
                        &format!(
                            "insert into photo_label_backup
                              (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
                             select {}, {}, 'scene', photo_id, label, score, '',
                                    'photo_scenes', {ts}
                               from photo_scenes
                              where photo_id in ({list})",
                            q(&bid_c),
                            q(&own_c)
                        ),
                        [],
                    )? as i64;
                    tx.execute(
                        &format!("delete from photo_scene_tags where photo_id in ({list})"),
                        [],
                    )?;
                    tx.execute(
                        &format!("delete from photo_scenes where photo_id in ({list})"),
                        [],
                    )?;
                }
                if !activity_ids.is_empty() {
                    let list = in_list(&activity_ids);
                    backup_rows += tx.execute(
                        &format!(
                            "insert into photo_label_backup
                              (batch_id, owner_id, kind, photo_id, label, score, gate, source_table, created_at)
                             select {}, {}, 'activity', photo_id, label, score, '',
                                    'photo_activities', {ts}
                               from photo_activities
                              where photo_id in ({list})",
                            q(&bid_c),
                            q(&own_c)
                        ),
                        [],
                    )? as i64;
                    tx.execute(
                        &format!("delete from photo_activities where photo_id in ({list})"),
                        [],
                    )?;
                }
                let mut p = 0;
                while p < tag_rows.len() {
                    let end = (p + 200).min(tag_rows.len());
                    tx.execute(
                        &format!(
                            "insert into photo_scene_tags (photo_id, label, score, gate, updated_at)
                             values {}",
                            row_values(&tag_rows[p..end])
                        ),
                        [],
                    )?;
                    p = end;
                }
                let mut p = 0;
                while p < scene_rows.len() {
                    let end = (p + 200).min(scene_rows.len());
                    tx.execute(
                        &format!(
                            "insert into photo_scenes (photo_id, label, score, updated_at)
                             values {}",
                            row_values(&scene_rows[p..end])
                        ),
                        [],
                    )?;
                    p = end;
                }
                let mut p = 0;
                while p < act_rows.len() {
                    let end = (p + 200).min(act_rows.len());
                    tx.execute(
                        &format!(
                            "insert into photo_activities (photo_id, label, score, updated_at)
                             values {}",
                            row_values(&act_rows[p..end])
                        ),
                        [],
                    )?;
                    p = end;
                }
                if !locked_ids.is_empty() {
                    tx.execute(
                        &format!(
                            "update photo_items set labels_locked = 1 where id in ({})",
                            in_list(&locked_ids)
                        ),
                        [],
                    )?;
                }
                Ok((
                    backup_rows,
                    tag_rows.len() as i64,
                    scene_rows.len() as i64,
                    act_rows.len() as i64,
                ))
            })
            .await
            .map_err(|e| e.to_string())?;
        backup_rows += counts.0;
        scene_tags += counts.1;
        scenes += counts.2;
        activities += counts.3;
        photos += photo_count;
    }
    let bid_c = batch_id.to_string();
    state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_label_backup_batches
                        set photo_count = {photos},
                            scene_rows = {scenes},
                            scene_tag_rows = {scene_tags},
                            activity_rows = {activities}
                      where id = {}",
                    q(&bid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    report.photos = photos;
    report.scenes = scenes;
    report.scene_tags = scene_tags;
    report.activities = activities;
    report.backup_batch = batch_id.to_string();
    report.backup_rows = backup_rows;
    Ok(report)
}

pub async fn list_label_backups(
    state: &KernelState,
    owner: &str,
    is_admin: bool,
    limit: i64,
) -> Vec<Value> {
    let owner_c = owner.to_string();
    let rows: Vec<(String, String, String, i64, i64, i64, i64, i64, Option<i64>)> = state
        .db
        .read(move |conn| {
            let sql = if is_admin {
                format!(
                    "select id, owner_id, source, photo_count, scene_rows, scene_tag_rows,
                            activity_rows, created_at, restored_at
                       from photo_label_backup_batches
                      order by created_at desc limit {limit}"
                )
            } else {
                format!(
                    "select id, owner_id, source, photo_count, scene_rows, scene_tag_rows,
                            activity_rows, created_at, restored_at
                       from photo_label_backup_batches
                      where owner_id = {}
                      order by created_at desc limit {limit}",
                    q(&owner_c)
                )
            };
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(8)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    rows.into_iter()
        .map(
            |(
                id,
                owner_id,
                source,
                photo_count,
                scene_rows,
                scene_tag_rows,
                activity_rows,
                created_at,
                restored_at,
            )| {
                json!({
                    "id": id,
                    "ownerId": owner_id,
                    "source": source,
                    "photoCount": photo_count,
                    "sceneRows": scene_rows,
                    "sceneTagRows": scene_tag_rows,
                    "activityRows": activity_rows,
                    "createdAt": created_at,
                    "restoredAt": restored_at,
                })
            },
        )
        .collect()
}

pub enum RestoreOutcome {
    Ok {
        photos: i64,
        scene_tags: i64,
        scenes: i64,
        activities: i64,
    },
    NotFound,
    Forbidden,
}

pub async fn restore_label_batch(
    state: &KernelState,
    owner: &str,
    is_admin: bool,
    batch_id: &str,
) -> RestoreOutcome {
    let bid_c = batch_id.to_string();
    let batch: Option<String> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select owner_id from photo_label_backup_batches where id = {}",
                q(&bid_c)
            ))?;
            let mut rows = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
            match rows.next() {
                Some(v) => Ok(v?.map(|s| s).or(Some(String::new()))),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some(batch_owner) = batch else {
        return RestoreOutcome::NotFound;
    };
    if !is_admin && batch_owner != owner {
        return RestoreOutcome::Forbidden;
    }
    let bid_c = batch_id.to_string();
    let ids: Vec<String> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select distinct photo_id from photo_label_backup where batch_id = {}",
                q(&bid_c)
            ))?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut photos = 0i64;
    let mut scene_tags = 0i64;
    let mut scenes = 0i64;
    let mut activities = 0i64;
    let ts = now_sec();
    for chunk in ids.chunks(300) {
        let list = in_list(chunk);
        let bid_c = batch_id.to_string();
        let counts = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!("delete from photo_scene_tags where photo_id in ({list})"),
                    [],
                )?;
                tx.execute(
                    &format!("delete from photo_scenes where photo_id in ({list})"),
                    [],
                )?;
                tx.execute(
                    &format!("delete from photo_activities where photo_id in ({list})"),
                    [],
                )?;
                let a = tx.execute(
                    &format!(
                        "insert into photo_scene_tags (photo_id, label, score, gate, updated_at)
                         select photo_id, label, score, coalesce(nullif(gate, ''), 'confident'), {ts}
                           from photo_label_backup
                          where batch_id = {} and kind = 'scene_tag'
                            and photo_id in ({list})",
                        q(&bid_c)
                    ),
                    [],
                )? as i64;
                let b = tx.execute(
                    &format!(
                        "insert into photo_scenes (photo_id, label, score, updated_at)
                         select photo_id, label, score, {ts}
                           from photo_label_backup
                          where batch_id = {} and kind = 'scene'
                            and photo_id in ({list})",
                        q(&bid_c)
                    ),
                    [],
                )? as i64;
                let c = tx.execute(
                    &format!(
                        "insert into photo_activities (photo_id, label, score, updated_at)
                         select photo_id, label, score, {ts}
                           from photo_label_backup
                          where batch_id = {} and kind = 'activity'
                            and photo_id in ({list})",
                        q(&bid_c)
                    ),
                    [],
                )? as i64;
                tx.execute(
                    &format!("update photo_items set labels_locked = 0 where id in ({list})"),
                    [],
                )?;
                Ok((a, b, c))
            })
            .await;
        if let Ok((a, b, c)) = counts {
            scene_tags += a;
            scenes += b;
            activities += c;
            photos += chunk.len() as i64;
        }
    }
    let bid_c = batch_id.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_label_backup_batches set restored_at = {ts} where id = {}",
                    q(&bid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    RestoreOutcome::Ok {
        photos,
        scene_tags,
        scenes,
        activities,
    }
}

pub fn new_label_batch_id() -> String {
    new_id()
}

pub async fn unlock_imported_labels(state: &KernelState, owner: &str, is_admin: bool) -> i64 {
    let owner_c = owner.to_string();
    state
        .db
        .write(move |tx| {
            let sql = if is_admin {
                "update photo_items set labels_locked = 0 where labels_locked = 1".to_string()
            } else {
                format!(
                    "update photo_items set labels_locked = 0
                      where labels_locked = 1
                        and library_id in (select id from photo_library_scope where owner_id = {})",
                    q(&owner_c)
                )
            };
            Ok(tx.execute(&sql, [])? as i64)
        })
        .await
        .unwrap_or(0)
}

pub async fn count_locked_labels(state: &KernelState, owner: &str, is_admin: bool) -> i64 {
    let owner_c = owner.to_string();
    state
        .db
        .read(move |conn| {
            let sql = if is_admin {
                "select count(*) as n from photo_items where labels_locked = 1".to_string()
            } else {
                format!(
                    "select count(*) as n from photo_items
                      where labels_locked = 1
                        and library_id in (select id from photo_library_scope where owner_id = {})",
                    q(&owner_c)
                )
            };
            let n: Option<i64> = conn.query_row(&sql, [], |r| r.get(0)).unwrap_or(None);
            Ok(n.unwrap_or(0))
        })
        .await
        .unwrap_or(0)
}
