//! 影视来源 / 可见性 / 离线 SMB SQL 片段（迁移自 `src/modules/video/sources.ts` 与
//! `src/modules/files/visibility.ts#pathWhere` 的 P3-T3a 所需子集）。

use rusqlite::types::Value;
use rusqlite::{Connection, Row, params_from_iter};
use std::collections::HashMap;

use crate::files::visibility::{Visibility, like_prefixes};
use crate::video::util::{opt_i64, opt_str};

pub const ONLINE_UNKNOWN: i64 = 0;
pub const ONLINE_YES: i64 = 1;

pub fn sql_text(s: &str) -> Value {
    Value::Text(s.to_string())
}

pub fn sql_i64(n: i64) -> Value {
    Value::Integer(n)
}

pub fn normalize_conn_type(input: Option<&str>) -> String {
    let t = input.unwrap_or("").trim().to_lowercase();
    if t == "smb" {
        "smb".to_string()
    } else {
        "local".to_string()
    }
}

#[derive(Debug, Clone, Default)]
pub struct LibraryRow {
    pub id: String,
    pub root_path: String,
    pub lib_type: Option<String>,
    pub jp_movie: Option<i64>,
    pub conn_type: Option<String>,
    pub host: Option<String>,
    pub share: Option<String>,
    pub sub_path: Option<String>,
    pub unc_path: Option<String>,
    pub smb_user: Option<String>,
    pub smb_password_enc: Option<String>,
    pub online_state: Option<i64>,
    pub online_checked_at: Option<i64>,
    pub items: Option<i64>,
    pub last_scan_at: Option<i64>,
    pub created_at: Option<i64>,
}

impl LibraryRow {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(LibraryRow {
            id: opt_str(row, "id")?.unwrap_or_default(),
            root_path: opt_str(row, "root_path")?.unwrap_or_default(),
            lib_type: opt_str(row, "lib_type")?,
            jp_movie: opt_i64(row, "jp_movie")?,
            conn_type: opt_str(row, "conn_type")?,
            host: opt_str(row, "host")?,
            share: opt_str(row, "share")?,
            sub_path: opt_str(row, "sub_path")?,
            unc_path: opt_str(row, "unc_path")?,
            smb_user: opt_str(row, "smb_user")?,
            smb_password_enc: opt_str(row, "smb_password_enc")?,
            online_state: opt_i64(row, "online_state")?,
            online_checked_at: opt_i64(row, "online_checked_at")?,
            items: opt_i64(row, "items")?,
            last_scan_at: opt_i64(row, "last_scan_at")?,
            created_at: opt_i64(row, "created_at")?,
        })
    }
}

/// `helpers.ts#loadLibrary`
pub fn load_library(conn: &Connection, id: &str) -> rusqlite::Result<Option<LibraryRow>> {
    let mut stmt = conn.prepare(
        "select id, root_path, lib_type, jp_movie, conn_type, host, share, sub_path, unc_path, smb_user,
                smb_password_enc, online_state, online_checked_at, items, last_scan_at, created_at
           from video_libraries where id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(LibraryRow::from_row(r)?)),
        None => Ok(None),
    }
}

#[derive(Debug, Clone, Default)]
pub struct SourceRow {
    pub id: String,
    pub library_id: String,
    pub root_path: String,
    pub conn_type: String,
    pub host: Option<String>,
    pub share: Option<String>,
    pub sub_path: Option<String>,
    pub unc_path: Option<String>,
    pub smb_user: Option<String>,
    pub smb_password_enc: Option<String>,
    pub online_state: Option<i64>,
    pub online_checked_at: Option<i64>,
    pub sort_order: Option<i64>,
    pub items: Option<i64>,
    pub last_scan_at: Option<i64>,
    pub created_at: i64,
}

impl SourceRow {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(SourceRow {
            id: opt_str(row, "id")?.unwrap_or_default(),
            library_id: opt_str(row, "library_id")?.unwrap_or_default(),
            root_path: opt_str(row, "root_path")?.unwrap_or_default(),
            conn_type: opt_str(row, "conn_type")?.unwrap_or_default(),
            host: opt_str(row, "host")?,
            share: opt_str(row, "share")?,
            sub_path: opt_str(row, "sub_path")?,
            unc_path: opt_str(row, "unc_path")?,
            smb_user: opt_str(row, "smb_user")?,
            smb_password_enc: opt_str(row, "smb_password_enc")?,
            online_state: opt_i64(row, "online_state")?,
            online_checked_at: opt_i64(row, "online_checked_at")?,
            sort_order: opt_i64(row, "sort_order")?,
            items: opt_i64(row, "items")?,
            last_scan_at: opt_i64(row, "last_scan_at")?,
            created_at: opt_i64(row, "created_at")?.unwrap_or(0),
        })
    }
}

pub fn sources_of(conn: &Connection, library_id: &str) -> rusqlite::Result<Vec<SourceRow>> {
    let mut stmt = conn.prepare(
        "select * from video_library_sources
          where library_id = ?1
          order by sort_order asc, created_at asc, id asc",
    )?;
    let mut rows = stmt.query([library_id])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(SourceRow::from_row(r)?);
    }
    Ok(out)
}

/// 按来源 id 取单行（SMB 探测等按 sourceId 直查）
pub fn source_by_id(conn: &Connection, id: &str) -> rusqlite::Result<Option<SourceRow>> {
    let mut stmt = conn.prepare("select * from video_library_sources where id = ?1")?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(SourceRow::from_row(r)?)),
        None => Ok(None),
    }
}

/// `sources.ts#sourcesOfMany`：批量取来源（按库分桶，顺序同 `sourcesOf`）
pub fn sources_of_many(
    conn: &Connection,
    library_ids: &[String],
) -> rusqlite::Result<HashMap<String, Vec<SourceRow>>> {
    let mut out: HashMap<String, Vec<SourceRow>> = HashMap::new();
    if library_ids.is_empty() {
        return Ok(out);
    }
    let placeholders = vec!["?"; library_ids.len()].join(", ");
    let sql = format!(
        "select * from video_library_sources
          where library_id in ({placeholders})
          order by library_id asc, sort_order asc, created_at asc, id asc"
    );
    let params: Vec<Value> = library_ids
        .iter()
        .map(|id| Value::Text(id.clone()))
        .collect();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params))?;
    while let Some(r) = rows.next()? {
        let row = SourceRow::from_row(r)?;
        out.entry(row.library_id.clone()).or_default().push(row);
    }
    Ok(out)
}

pub(crate) fn fallback_source(lib: &LibraryRow) -> SourceRow {
    SourceRow {
        id: format!("src_{}_0", lib.id),
        library_id: lib.id.clone(),
        root_path: lib.root_path.clone(),
        conn_type: normalize_conn_type(lib.conn_type.as_deref()),
        host: lib.host.clone(),
        share: lib.share.clone(),
        sub_path: lib.sub_path.clone(),
        unc_path: lib.unc_path.clone(),
        smb_user: lib.smb_user.clone(),
        smb_password_enc: lib.smb_password_enc.clone(),
        online_state: Some(lib.online_state.unwrap_or(ONLINE_UNKNOWN)),
        online_checked_at: lib.online_checked_at,
        sort_order: Some(0),
        items: Some(lib.items.unwrap_or(0)),
        last_scan_at: lib.last_scan_at,
        created_at: lib.created_at.unwrap_or(0),
    }
}

/// `sources.ts#effectiveSources`：来源表为空时退回老的单来源字段
pub fn effective_sources(conn: &Connection, lib: &LibraryRow) -> rusqlite::Result<Vec<SourceRow>> {
    let rows = sources_of(conn, &lib.id)?;
    if !rows.is_empty() {
        return Ok(rows);
    }
    Ok(vec![fallback_source(lib)])
}

/// `sources.ts#offlineSmbPrefixes`
pub fn offline_smb_prefixes(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "select root_path from video_library_sources
          where conn_type = 'smb' and coalesce(online_state, 0) <> ?1
         union
         select root_path from video_libraries
          where conn_type = 'smb' and coalesce(online_state, 0) <> ?1",
    )?;
    let mut rows = stmt.query([ONLINE_YES])?;
    let mut out: Vec<String> = Vec::new();
    while let Some(r) = rows.next()? {
        let raw = opt_str(r, "root_path")?.unwrap_or_default();
        let p = raw.replace('\\', "/").trim_end_matches('/').to_string();
        if !p.is_empty() {
            let pref = format!("{p}/");
            if !out.contains(&pref) {
                out.push(pref);
            }
        }
    }
    Ok(out)
}

/// `sources.ts#offlineCond`：`not (...)`，每个前缀 `substr(replace(column,'\\','/'),1,len)=p`
pub fn offline_cond(prefixes: &[String], column: &str) -> (String, Vec<Value>) {
    if prefixes.is_empty() {
        return ("1 = 1".to_string(), Vec::new());
    }
    let mut parts = Vec::new();
    let mut params = Vec::new();
    for raw in prefixes {
        let p = raw.replace('\\', "/");
        let len = p.encode_utf16().count() as i64;
        parts.push(format!("substr(replace({column}, '\\', '/'), 1, ?) = ?"));
        params.push(sql_i64(len));
        params.push(sql_text(&p));
    }
    (format!("not ({})", parts.join(" or ")), params)
}

/// `sources.ts#sourceRootCond`
/// `sources.ts#sourceLabelOf`
pub fn source_label_of(src: &SourceRow) -> String {
    if normalize_conn_type(Some(&src.conn_type)) == "smb" {
        let host = src.host.as_deref().unwrap_or("").trim().to_string();
        let share = src.share.as_deref().unwrap_or("").trim().to_string();
        let sub = src
            .sub_path
            .as_deref()
            .unwrap_or("")
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        let base = [host, share]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        return if !sub.is_empty() {
            format!("{base}/{sub}")
        } else if !base.is_empty() {
            base
        } else {
            src.root_path.clone()
        };
    }
    let norm = src.root_path.replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    let segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    let start = segs.len().saturating_sub(2);
    let tail = segs[start..].join("/");
    if tail.is_empty() {
        src.root_path.clone()
    } else {
        tail
    }
}

/// `smb.ts#uncPathOf`
pub fn unc_path_of(src: &SourceRow) -> Option<String> {
    if normalize_conn_type(Some(&src.conn_type)) != "smb" {
        return None;
    }
    if let Some(u) = src.unc_path.as_deref()
        && !u.is_empty()
    {
        return Some(u.to_string());
    }
    let host = src
        .host
        .as_deref()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '/' || c == '\\');
    let share = src
        .share
        .as_deref()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '/' || c == '\\');
    if host.is_empty() || share.is_empty() {
        return None;
    }
    let sub = src
        .sub_path
        .as_deref()
        .unwrap_or("")
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    Some(if sub.is_empty() {
        format!("\\\\{host}\\{share}")
    } else {
        format!(
            "\\\\{host}\\{share}\\{}",
            sub.split('/').collect::<Vec<_>>().join("\\")
        )
    })
}

/// `image-folders.ts#sourceLabelOfRoot`
pub fn source_label_of_root(root: &str, sources: &[SourceRow]) -> String {
    let fold = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let target = fold(root);
    match sources.iter().find(|s| fold(&s.root_path) == target) {
        Some(src) => source_label_of(src),
        None => root.to_string(),
    }
}

pub fn source_root_cond(root: &str, column: &str) -> (String, Vec<Value>) {
    let p = format!("{}/", root.replace('\\', "/").trim_end_matches('/'));
    let len = p.encode_utf16().count() as i64;
    (
        format!("substr(replace({column}, '\\', '/'), 1, ?) = ?"),
        vec![sql_i64(len), sql_text(&p)],
    )
}

/// `files/visibility.ts#pathWhere`
pub fn path_where(vis: &Visibility, column: &str) -> (String, Vec<Value>) {
    if vis.unrestricted {
        return ("1 = 1".to_string(), Vec::new());
    }
    let prefs = like_prefixes(vis);
    if prefs.is_empty() {
        return ("1 = 0".to_string(), Vec::new());
    }
    let norm = format!("replace(lower({column}), '\\', '/')");
    let mut cond = "1 = 0".to_string();
    let mut params = Vec::new();
    for p in prefs {
        cond.push_str(&format!(" or {norm} like ?"));
        params.push(sql_text(&format!("{}%", p.to_lowercase())));
    }
    (cond, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_source_from_lib() {
        let lib = LibraryRow {
            id: "l1".into(),
            root_path: "\\\\nas\\share".into(),
            conn_type: Some("smb".into()),
            host: Some("nas".into()),
            share: Some("share".into()),
            unc_path: Some("\\\\nas\\share".into()),
            smb_user: Some("u".into()),
            smb_password_enc: Some("v1:a:b:c".into()),
            online_state: Some(1),
            items: Some(7),
            last_scan_at: Some(123),
            created_at: Some(99),
            ..Default::default()
        };
        let s = fallback_source(&lib);
        assert_eq!(s.id, "src_l1_0");
        assert_eq!(s.library_id, "l1");
        assert_eq!(s.root_path, "\\\\nas\\share");
        assert_eq!(s.conn_type, "smb");
        assert_eq!(s.host.as_deref(), Some("nas"));
        assert_eq!(s.smb_user.as_deref(), Some("u"));
        assert_eq!(s.online_state, Some(1));
        assert_eq!(s.sort_order, Some(0));
        assert_eq!(s.items, Some(7));
        assert_eq!(s.last_scan_at, Some(123));
        assert_eq!(s.created_at, 99);
    }
}
