//! 外部描述交接与标签备份 7 路由（对齐 `photo/captions.ts` + `photo/label-backup.ts`）。
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use serde_json::{Map, Value, json};

use super::label_backup::{
    CaptionLabelItem, RestoreOutcome, count_locked_labels, list_label_backups, new_label_batch_id,
    replace_labels_from_captions, restore_label_batch, unlock_imported_labels,
};
use super::util::{now_sec, q};

pub const AI_DIR: &str = ".colanas_ai";
pub const MANIFEST_FILE: &str = "manifest.jsonl";
pub const CAPTIONS_FILE: &str = "captions.jsonl";
pub const GUIDE_FILE: &str = "导入方案.md";

fn library_root_abs(root_path: &str) -> Option<PathBuf> {
    let raw = root_path.trim();
    if raw.is_empty() {
        return None;
    }
    if crate::files::fs_root::is_absolute_input(Some(raw)) {
        let input = crate::files::fs_root::absolute_input(raw);
        Some(crate::files::fs_root::resolve_abs(&input))
    } else {
        crate::files::fs_root::resolve_in_root(&crate::files::fs_root::files_root(), Some(raw))
            .ok()
            .map(PathBuf::from)
    }
}

fn to_posix(p: &str) -> String {
    p.replace('\\', "/")
}

fn rel_to_root(root_abs: &str, rel_path: &str) -> String {
    let raw = rel_path.trim();
    if raw.is_empty() {
        return String::new();
    }
    if !crate::files::fs_root::is_absolute_input(Some(raw)) {
        return to_posix(raw);
    }
    let abs = crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(raw));
    let base = crate::files::fs_root::resolve_abs(root_abs);
    if abs == base {
        return String::new();
    }
    let rel = crate::files::fs_root::relative_between(&base, &abs);
    let s = rel.to_string_lossy().to_string();
    if s.is_empty() || s == "." || s.starts_with("..") || Path::new(&s).is_absolute() {
        return String::new();
    }
    to_posix(&s)
}

fn valid_md5(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn skip_old_segment(rel_path: &str) -> bool {
    rel_path
        .split(['/', '\\'])
        .any(|seg| seg.eq_ignore_ascii_case("old"))
}

fn rec_str(rec: &Map<String, Value>, key: &str) -> String {
    match rec.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)),
    }
}

fn rec_nonnull_str(rec: &Map<String, Value>, key: &str) -> Option<String> {
    match rec.get(key) {
        Some(Value::Null) | None => None,
        Some(v) => Some(js_string(Some(v))),
    }
}

async fn read_guide() -> String {
    let candidates = [Path::new("docs")
        .join("design")
        .join("照片描述生成-主力机任务说明.md")];
    for p in candidates {
        if p.to_string_lossy().contains("/.colanas_ai/")
            || p.to_string_lossy().contains("\\.colanas_ai\\")
        {
            continue;
        }
        if let Ok(s) = tokio::fs::read_to_string(&p).await {
            return s;
        }
    }
    [
        "# 照片描述生成 · 主力机任务",
        "",
        "读同目录 manifest.jsonl，用本地视觉语言模型逐张生成中文描述，追加写 captions.jsonl。",
        "照片不出本机，不改数据库、不改照片文件。",
        "",
        "## 文件位置",
        "本文件所在目录（每个照片源根目录下的 .colanas_ai/）里：",
        "- manifest.jsonl  项目导出的待处理清单，会随扫描自动更新",
        "- captions.jsonl  由你生成并追加写",
        "",
        "## 四条铁律",
        "1. 清单里的 md5 原样带回输出，不要自己重新算文件 MD5（库里存的是首次入库时的指纹，",
        "   照片补过 GPS / 旋转 / 重编码后当前文件的 MD5 已变，自己算的匹配不上）。",
        "2. 跳过 rel 中含 old/ 目录段的照片。",
        "3. captions.jsonl 只追加，不覆写、不排序；中断后靠\"跳过已处理的 md5\"续跑。",
        "4. 只写 captions.jsonl，不碰数据库、不改照片。",
        "",
        "## 输入 manifest.jsonl（每行一张）",
        "{\"id\":\"...\",\"md5\":\"32位小写hex\",\"rel\":\"相对本库根的路径\",\"size\":123}",
        "读图绝对路径 = <你挂载的库根> + \"/\" + rel。",
        "",
        "## 输出 captions.jsonl（每行一张，追加）",
        "{\"md5\":\"...\",\"id\":\"...\",\"size\":123,\"caption\":\"…\",\"tags\":[\"…\"],\"activity\":\"\",\"text\":\"\",\"model\":\"qwen3-vl-8b-fp8\",\"promptVer\":\"v1\",\"ts\":1764900000}",
        "- md5 与清单逐字符一致；caption 非空、≤80 字；tags 取自库内标签词表。",
        "- model / promptVer 换模型或改指令时改这里，便于只重跑变化的那批。",
        "",
        "## 给模型的指令",
        "你是照片标注助手。只根据图片中可见的内容回答，不推测拍摄时间、地点、人物身份。",
        "输出严格 JSON：{\"caption\":\"1-2句中文描述：主体+动作或状态+场景+可见细节\",",
        "\"tags\":[\"从词表选5-8个\"],\"activity\":\"图中活动或空串\",\"text\":\"图中可读文字或空串\"}",
        "规则：tags 必须来自词表；看不清的不写；不写情绪揣测（除非表情明确）；caption ≤80 字。",
        "",
        "## 模型与参数",
        "本地 Qwen3-VL-8B FP8（约 8.2GB，16GB 显存合适），Ollama / llama.cpp CUDA，",
        "OpenAI 兼容 API；temperature=0.2，max_tokens=256，JSON 模式；图片缩到长边 1024~1536。",
        "",
        "## 完成后",
        "把 captions.jsonl 留在 .colanas_ai/ 里，项目侧执行导入：",
        "  客户端/接口 POST /api/v1/photo/captions/import，或命令行 npm run photo:captions:import",
        "",
    ]
    .join("\n")
}

pub async fn export_manifests(state: &KernelState) -> Value {
    let mut report_libraries = 0i64;
    let mut report_rows = 0i64;
    let mut report_no_md5 = 0i64;
    let mut report_failed: Vec<Value> = Vec::new();
    let libs: Vec<(String, String, String)> = state
        .db
        .read(|conn| {
            let mut st = conn
                .prepare("select id, name, root_path from photo_libraries where root_path <> ''")?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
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
    let guide = read_guide().await;
    for (lib_id, _name, root_path) in libs {
        let Some(root_abs_p) = library_root_abs(&root_path) else {
            report_failed.push(json!({
                "libraryId": lib_id,
                "root": root_path,
                "reason": "库根无法解析",
            }));
            continue;
        };
        let root_abs = root_abs_p.to_string_lossy().to_string();
        let out_dir = root_abs_p.join(AI_DIR);
        if let Err(e) = tokio::fs::create_dir_all(&out_dir).await {
            report_failed.push(json!({
                "libraryId": lib_id,
                "root": root_abs,
                "reason": format!("建目录失败：{e}"),
            }));
            continue;
        }
        let lib_c = lib_id.clone();
        let rows: Vec<(String, String, i64, Option<String>, Option<String>)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(&format!(
                    "select id, rel_path, size, content_md5, media_kind
                       from photo_items where library_id = {}
                      order by rel_path",
                    q(&lib_c)
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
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
        let mut lines: Vec<String> = Vec::new();
        for (id, rel_path, size, content_md5, media_kind) in rows {
            if media_kind.as_deref() == Some("video") {
                continue;
            }
            if skip_old_segment(&rel_path) {
                continue;
            }
            let md5 = content_md5.unwrap_or_default().trim().to_lowercase();
            if !valid_md5(&md5) {
                report_no_md5 += 1;
                continue;
            }
            let rel = rel_to_root(&root_abs, &rel_path);
            if rel.is_empty() {
                continue;
            }
            let id_s = serde_json::to_string(&id).unwrap_or_else(|_| "\"\"".to_string());
            let md5_s = serde_json::to_string(&md5).unwrap_or_else(|_| "\"\"".to_string());
            let rel_s = serde_json::to_string(&rel).unwrap_or_else(|_| "\"\"".to_string());
            lines.push(format!(
                "{{\"id\":{id_s},\"md5\":{md5_s},\"rel\":{rel_s},\"size\":{size}}}"
            ));
        }
        let body = if lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", lines.join("\n"))
        };
        let manifest_path = out_dir.join(MANIFEST_FILE);
        let changed = match tokio::fs::read_to_string(&manifest_path).await {
            Ok(prev) => prev != body,
            Err(_) => true,
        };
        let mut write_err: Option<String> = None;
        if changed {
            let tmp = out_dir.join(format!("{MANIFEST_FILE}.tmp"));
            if let Err(e) = tokio::fs::write(&tmp, body.as_bytes()).await {
                write_err = Some(e.to_string());
            } else if let Err(e) = tokio::fs::rename(&tmp, &manifest_path).await {
                // Windows 下 rename 不覆盖既有目标：退回先删后改名
                let _ = tokio::fs::remove_file(&manifest_path).await;
                if let Err(e2) = tokio::fs::rename(&tmp, &manifest_path).await {
                    write_err = Some(format!("{e} / {e2}").to_string());
                }
            }
        }
        if let Some(e) = write_err {
            report_failed.push(json!({
                "libraryId": lib_id,
                "root": root_abs,
                "reason": format!("写文件失败：{e}"),
            }));
            continue;
        }
        let guide_path = out_dir.join(GUIDE_FILE);
        let guide_changed = match tokio::fs::read_to_string(&guide_path).await {
            Ok(prev) => prev != guide,
            Err(_) => true,
        };
        if guide_changed && let Err(e) = tokio::fs::write(&guide_path, guide.as_bytes()).await {
            report_failed.push(json!({
                "libraryId": lib_id,
                "root": root_abs,
                "reason": format!("写文件失败：{e}"),
            }));
            continue;
        }
        report_libraries += 1;
        report_rows += lines.len() as i64;
    }
    json!({
        "libraries": report_libraries,
        "rows": report_rows,
        "noMd5": report_no_md5,
        "failed": report_failed,
    })
}

struct PendingCaption {
    id: String,
    caption: String,
    tags_json: String,
    activity: String,
    text_in_image: String,
    model: String,
    prompt_ver: String,
}

fn set_label_item(items: &mut Vec<(String, CaptionLabelItem)>, item: CaptionLabelItem) {
    if let Some(slot) = items.iter_mut().find(|(id, _)| *id == item.photo_id) {
        slot.1 = item;
    } else {
        items.push((item.photo_id.clone(), item));
    }
}

pub async fn import_captions(state: &KernelState, owner: &str) -> Value {
    let mut report_libraries = 0i64;
    let mut report_lines = 0i64;
    let mut report_matched = 0i64;
    let mut report_unmatched = 0i64;
    let mut report_invalid = 0i64;
    let mut report_missing: Vec<Value> = Vec::new();
    let mut report_failed: Vec<Value> = Vec::new();
    let mut report_labels: Option<Value> = None;
    let owner_c = owner.to_string();
    let libs: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = if !owner_c.is_empty() {
                format!(
                    "select id, root_path from photo_libraries
                      where root_path <> ''
                        and id in (select id from photo_library_scope where owner_id = {})",
                    q(&owner_c)
                )
            } else {
                "select id, root_path from photo_libraries where root_path <> ''".to_string()
            };
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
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
    let ts = now_sec();
    let label_batch_id = new_label_batch_id();
    let mut label_items: Vec<(String, CaptionLabelItem)> = Vec::new();
    for (lib_id, root_path) in libs {
        let Some(root_abs_p) = library_root_abs(&root_path) else {
            continue;
        };
        let root_abs = root_abs_p.to_string_lossy().to_string();
        let file = root_abs_p.join(AI_DIR).join(CAPTIONS_FILE);
        let raw = match tokio::fs::read(&file).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).to_string(),
            Err(_) => {
                report_missing.push(json!({"libraryId": lib_id, "root": root_abs}));
                continue;
            }
        };
        report_libraries += 1;
        let lib_c = lib_id.clone();
        let photos: Vec<(String, String)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(&format!(
                    "select id, lower(content_md5) as md5, media_kind, rel_path
                       from photo_items
                      where library_id = {} and content_md5 is not null and content_md5 <> ''",
                    q(&lib_c)
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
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
        let mut by_md5: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut by_id: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (id, md5) in photos {
            by_id.insert(id.clone());
            let key = md5.trim().to_lowercase();
            if !valid_md5(&key) {
                continue;
            }
            by_md5.entry(key).or_default().push(id);
        }
        let mut pending: Vec<PendingCaption> = Vec::new();
        for line in raw.split('\n') {
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            let parsed: Result<Value, _> = serde_json::from_str(text);
            let Ok(Value::Object(rec)) = parsed else {
                report_invalid += 1;
                continue;
            };
            let md5 = rec_str(&rec, "md5").trim().to_lowercase();
            let caption = rec_str(&rec, "caption").trim().to_string();
            if caption.is_empty() {
                report_invalid += 1;
                continue;
            }
            report_lines += 1;
            let mut ids = if valid_md5(&md5) {
                by_md5.get(&md5).cloned()
            } else {
                None
            };
            if ids.as_ref().is_none_or(|v| v.is_empty()) {
                let id_val = rec_str(&rec, "id");
                if !id_val.is_empty() && by_id.contains(&id_val) {
                    ids = Some(vec![id_val]);
                }
            }
            let Some(ids) = ids.filter(|v| !v.is_empty()) else {
                report_unmatched += 1;
                continue;
            };
            let tags: Vec<String> = match rec.get("tags") {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|t| js_string(Some(t)))
                    .filter(|s| !s.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            let has_tags = matches!(rec.get("tags"), Some(Value::Array(_)));
            let has_activity = rec.contains_key("activity");
            let activity = rec_str(&rec, "activity").trim().to_string();
            let text_raw = rec_nonnull_str(&rec, "text")
                .or_else(|| rec_nonnull_str(&rec, "text_in_image"))
                .unwrap_or_default();
            let text_in_image = text_raw.trim().to_string();
            let model = rec_str(&rec, "model").trim().to_string();
            let prompt_ver = rec_nonnull_str(&rec, "promptVer")
                .or_else(|| rec_nonnull_str(&rec, "prompt_ver"))
                .unwrap_or_default()
                .trim()
                .to_string();
            let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_string());
            for id in ids {
                pending.push(PendingCaption {
                    id: id.clone(),
                    caption: caption.clone(),
                    tags_json: tags_json.clone(),
                    activity: activity.clone(),
                    text_in_image: text_in_image.clone(),
                    model: model.clone(),
                    prompt_ver: prompt_ver.clone(),
                });
                set_label_item(
                    &mut label_items,
                    CaptionLabelItem {
                        photo_id: id,
                        tags: tags.clone(),
                        has_tags,
                        activity: activity.clone(),
                        has_activity,
                    },
                );
            }
        }
        for (chunk_idx, chunk) in pending.chunks(500).enumerate() {
            let start_row = chunk_idx * 500 + 1;
            let end_row = start_row + chunk.len() - 1;
            let chunk_c: Vec<(String, String, String, String, String, String, String)> = chunk
                .iter()
                .map(|p| {
                    (
                        p.id.clone(),
                        p.caption.clone(),
                        p.tags_json.clone(),
                        p.activity.clone(),
                        p.text_in_image.clone(),
                        p.model.clone(),
                        p.prompt_ver.clone(),
                    )
                })
                .collect();
            let res = state
                .db
                .write(move |tx| {
                    for (id, caption, tags, activity, text, model, pv) in &chunk_c {
                        tx.execute(
                            &format!(
                                "insert into photo_captions
                                  (photo_id, caption, tags, activity, text_in_image, model, prompt_ver, created_at, updated_at)
                                 values ({}, {}, {}, {}, {}, {}, {}, {ts}, {ts})
                                 on conflict(photo_id) do update set
                                   caption = excluded.caption,
                                   tags = excluded.tags,
                                   activity = excluded.activity,
                                   text_in_image = excluded.text_in_image,
                                   model = excluded.model,
                                   prompt_ver = excluded.prompt_ver,
                                   updated_at = excluded.updated_at",
                                q(id),
                                q(caption),
                                q(tags),
                                q(activity),
                                q(text),
                                q(model),
                                q(pv)
                            ),
                            [],
                        )?;
                    }
                    Ok(())
                })
                .await;
            match res {
                Ok(()) => report_matched += chunk.len() as i64,
                Err(e) => report_failed.push(json!({
                    "libraryId": lib_id,
                    "root": root_abs,
                    "reason": format!("第 {start_row}~{end_row} 行写入失败：{e}"),
                })),
            }
        }
    }
    if !label_items.is_empty() {
        let items: Vec<CaptionLabelItem> = label_items.into_iter().map(|(_, v)| v).collect();
        match replace_labels_from_captions(state, owner, &label_batch_id, &items).await {
            Ok(r) => report_labels = Some(r.to_json()),
            Err(e) => report_failed.push(json!({
                "libraryId": "*",
                "root": "",
                "reason": format!("标签替换失败（描述已导入）：{e}"),
            })),
        }
    }
    json!({
        "libraries": report_libraries,
        "lines": report_lines,
        "matched": report_matched,
        "unmatched": report_unmatched,
        "invalid": report_invalid,
        "missingFile": report_missing,
        "failed": report_failed,
        "labels": report_labels,
    })
}

pub async fn caption_inbox(state: &KernelState, owner: &str) -> Value {
    let owner_c = owner.to_string();
    let libs: Vec<(String, String, String)> = state
        .db
        .read(move |conn| {
            let sql = if !owner_c.is_empty() {
                format!(
                    "select id, name, root_path from photo_libraries
                      where root_path <> ''
                        and id in (select id from photo_library_scope where owner_id = {})",
                    q(&owner_c)
                )
            } else {
                "select id, name, root_path from photo_libraries where root_path <> ''".to_string()
            };
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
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
    let mut items: Vec<Value> = Vec::new();
    let mut total_lines = 0i64;
    for (lib_id, name, root_path) in libs {
        let Some(root_abs_p) = library_root_abs(&root_path) else {
            continue;
        };
        let root_abs = root_abs_p.to_string_lossy().to_string();
        let file = root_abs_p.join(AI_DIR).join(CAPTIONS_FILE);
        let Ok(raw) = tokio::fs::read(&file).await else {
            continue;
        };
        let text = String::from_utf8_lossy(&raw);
        let lines = text
            .split('\n')
            .filter(|line| !line.trim().is_empty())
            .count() as i64;
        items.push(json!({
            "libraryId": lib_id,
            "name": name,
            "root": root_abs,
            "lines": lines,
            "exists": true,
        }));
        total_lines += lines;
    }
    json!({"items": items, "totalLines": total_lines})
}

fn uid_of(req: &Request) -> String {
    crate::video::uid_of(req)
}

fn is_admin(req: &Request) -> bool {
    req.extensions()
        .get::<AuthUser>()
        .map(|u| u.0.scopes.iter().any(|s| s == "*"))
        .unwrap_or(false)
}

fn err_json(req: &Request, err: ApiError) -> Response {
    error_response(&err, &request_id_of(req))
}

fn q_limit(query: &Map<String, Value>) -> i64 {
    let v = match query.get("limit") {
        None => 0.0,
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                0.0
            } else {
                s.trim().parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(_) => f64::NAN,
    };
    let n = if !v.is_finite() || v == 0.0 { 20.0 } else { v };
    n.clamp(1.0, 100.0).trunc() as i64
}

pub async fn captions_export(State(state): State<Arc<KernelState>>, _req: Request) -> Response {
    json_ok(export_manifests(&state).await)
}

pub async fn captions_import(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    json_ok(import_captions(&state, &uid).await)
}

pub async fn captions_inbox(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    json_ok(caption_inbox(&state, &uid).await)
}

pub async fn ai_info(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let id = match query.get("id") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(v) => js_string(Some(v)).trim().to_string(),
        None => String::new(),
    };
    if id.is_empty() {
        return err_json(&req, ApiError::bad_request("id required"));
    }
    let uid = uid_of(&req);
    let id_c = id.clone();
    let uid_c = uid.clone();
    let owned: bool = state
        .db
        .read(move |conn| {
            let n: i64 = conn.query_row(
                &format!(
                    "select count(*) from photo_items i
                       join photo_library_scope s on s.id = i.library_id
                      where i.id = {} and s.owner_id = {}",
                    q(&id_c),
                    q(&uid_c)
                ),
                [],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
        .unwrap_or(false);
    if !owned {
        return err_json(&req, ApiError::not_found("photo not found"));
    }
    let id_c = id.clone();
    let cap: Option<(String, String, String, String, String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select caption, tags, activity, text_in_image, model, prompt_ver, updated_at
                   from photo_captions where photo_id = {} limit 1",
                q(&id_c)
            ))?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some((caption, tags_raw, activity, text_in_image, model, prompt_ver, updated_at)) = cap
    else {
        return json_ok(json!({"id": id, "ai": null}));
    };
    let mut tags: Vec<String> = Vec::new();
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&tags_raw) {
        tags = arr
            .iter()
            .map(|t| js_string(Some(t)))
            .filter(|s| !s.is_empty())
            .collect();
    }
    let id_c = id.clone();
    let people: Vec<String> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select distinct c.name as name
                   from photo_faces f
                   join photo_face_clusters c on c.id = f.cluster_id
                  where f.photo_id = {} and coalesce(trim(c.name), '') <> ''
                  limit 8",
                q(&id_c)
            ))?;
            let mapped = st.query_map([], |r| {
                Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let updated = if updated_at != 0 {
        Value::from(updated_at)
    } else {
        Value::Null
    };
    json_ok(json!({
        "id": id,
        "ai": {
            "description": caption,
            "tags": tags,
            "activity": activity,
            "text": text_in_image,
            "people": people,
            "model": model,
            "promptVer": prompt_ver,
            "updatedAt": updated,
        }
    }))
}

pub async fn labels_backups(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let limit = q_limit(&query);
    let uid = uid_of(&req);
    let admin = is_admin(&req);
    let items = list_label_backups(&state, &uid, admin, limit).await;
    let locked = count_locked_labels(&state, &uid, admin).await;
    json_ok(json!({"items": items, "locked": locked}))
}

pub async fn labels_restore(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let batch_id = body
        .get("batchId")
        .map(|v| js_string(Some(v)).trim().to_string())
        .unwrap_or_default();
    if batch_id.is_empty() {
        return err_json(&req, ApiError::bad_request("batchId required"));
    }
    let uid = uid_of(&req);
    let admin = is_admin(&req);
    match restore_label_batch(&state, &uid, admin, &batch_id).await {
        RestoreOutcome::Ok {
            photos,
            scene_tags,
            scenes,
            activities,
        } => json_ok(json!({
            "ok": true,
            "photos": photos,
            "sceneTags": scene_tags,
            "scenes": scenes,
            "activities": activities,
        })),
        RestoreOutcome::Forbidden => err_json(&req, ApiError::forbidden("forbidden")),
        RestoreOutcome::NotFound => err_json(&req, ApiError::not_found("batch not found")),
    }
}

pub async fn labels_unlock(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let admin = is_admin(&req);
    let count = unlock_imported_labels(&state, &uid, admin).await;
    json_ok(json!({"ok": true, "count": count}))
}
