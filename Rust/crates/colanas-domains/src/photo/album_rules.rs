//! 规则相册：条件规范化、SQL 条件拼接、回填与扫描后归集。

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::state::{not_trashed, owner_scope};
use super::util::{in_list, now_sec, q};

fn finite_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn parse_rules_value(raw: Option<&Value>) -> Vec<Value> {
    match raw {
        Some(Value::Array(rows)) => normalize_rows(rows),
        Some(Value::String(s)) => parse_album_rules(Some(s)),
        _ => Vec::new(),
    }
}

pub fn parse_album_rules(raw: Option<&str>) -> Vec<Value> {
    let text = raw.unwrap_or("").trim();
    if text.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(rows)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    normalize_rows(&rows)
}

fn normalize_rows(rows: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for r in rows.iter().take(20) {
        let Some(obj) = r.as_object() else { continue };
        let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "face" | "scene" | "activity" => {
                let value = obj
                    .get("value")
                    .map(|v| match v {
                        Value::String(s) => s.trim().to_string(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                if !value.is_empty() {
                    out.push(json!({"kind": kind, "value": value}));
                }
            }
            "date" => {
                let from = finite_num(obj.get("from"));
                let to = finite_num(obj.get("to"));
                if from.is_none() && to.is_none() {
                    continue;
                }
                let mut o = Map::new();
                o.insert("kind".into(), json!("date"));
                if let Some(f) = from {
                    o.insert("from".into(), json!(f as i64));
                }
                if let Some(t) = to {
                    o.insert("to".into(), json!(t as i64));
                }
                out.push(Value::Object(o));
            }
            _ => {}
        }
    }
    out
}

pub fn serialize_album_rules(rules: &[Value]) -> String {
    serde_json::to_string(rules).unwrap_or_else(|_| "[]".into())
}

pub fn normalize_album_rules_json(raw: Option<&str>) -> String {
    serialize_album_rules(&parse_album_rules(raw))
}

/// 单条规则对别名 `i`（photo_items）的 SQL 条件（不含外层括号）。
pub fn rule_sql(rule: &Value, alias: &str) -> Option<String> {
    let obj = rule.as_object()?;
    let kind = obj.get("kind").and_then(|v| v.as_str())?;
    match kind {
        "face" => {
            let value = obj.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if value.is_empty() {
                return None;
            }
            Some(format!(
                "exists (select 1 from photo_faces f where f.photo_id={alias}.id and f.cluster_id={})",
                q(value)
            ))
        }
        "scene" => {
            let value = obj.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if value.is_empty() {
                return None;
            }
            Some(format!(
                "exists (select 1 from photo_scenes s where s.photo_id={alias}.id and s.label={})",
                q(value)
            ))
        }
        "activity" => {
            let value = obj.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if value.is_empty() {
                return None;
            }
            Some(format!(
                "exists (select 1 from photo_activities a where a.photo_id={alias}.id and a.label={})",
                q(value)
            ))
        }
        "date" => {
            let mut parts = Vec::new();
            if let Some(f) = finite_num(obj.get("from")) {
                parts.push(format!("{alias}.taken_at >= {}", f as i64));
            }
            if let Some(t) = finite_num(obj.get("to")) {
                parts.push(format!("{alias}.taken_at <= {}", t as i64));
            }
            if parts.is_empty() {
                None
            } else {
                Some(format!("({})", parts.join(" and ")))
            }
        }
        _ => None,
    }
}

pub fn rules_where_sql(rules: &[Value], alias: &str) -> Option<String> {
    let parts: Vec<String> = rules
        .iter()
        .filter_map(|r| rule_sql(r, alias))
        .map(|s| format!("({s})"))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(format!("({})", parts.join(" or ")))
    }
}

pub fn backfill_album_by_rules(
    conn: &Connection,
    album_id: &str,
    rules: &[Value],
    owner: &str,
) -> rusqlite::Result<usize> {
    let Some(where_rules) = rules_where_sql(rules, "i") else {
        return Ok(0);
    };
    let scope = if owner.is_empty() {
        String::new()
    } else {
        format!(
            " and {} and {}",
            owner_scope("i", owner),
            not_trashed("i", owner)
        )
    };
    let sql = format!(
        "insert or ignore into photo_album_items (album_id,item_id,added_at)
         select {}, i.id, ?1 from photo_items i where {where_rules}{scope}",
        q(album_id)
    );
    conn.execute(&sql, rusqlite::params![now_sec()])
}

pub fn apply_album_rules_for_items(
    conn: &Connection,
    item_ids: &[String],
) -> rusqlite::Result<usize> {
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<String> = item_ids
        .iter()
        .filter(|x| !x.is_empty() && seen.insert((*x).clone()))
        .take(500)
        .cloned()
        .collect();
    if ids.is_empty() {
        return Ok(0);
    }
    let list = in_list(&ids);
    let albums: Vec<(String, String, String)> = {
        let sql = format!(
            "select distinct a.id, a.owner_id, a.rules_json
               from photo_albums a
               join photo_library_scope l on l.owner_id=a.owner_id
               join photo_items i on i.library_id=l.id
              where a.rules_json <> '[]' and i.id in {list}"
        );
        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.filter_map(|x| x.ok()).collect()
    };
    let mut inserted = 0usize;
    let now = now_sec();
    for (album_id, owner, rules_json) in albums {
        let rules = parse_album_rules(Some(&rules_json));
        let Some(where_rules) = rules_where_sql(&rules, "i") else {
            continue;
        };
        let sql = format!(
            "insert or ignore into photo_album_items (album_id,item_id,added_at)
             select {}, i.id, ?1 from photo_items i
              where i.id in {list} and {where_rules} and {}",
            q(&album_id),
            not_trashed("i", &owner)
        );
        let n = conn.execute(&sql, rusqlite::params![now])?;
        inserted += n;
    }
    Ok(inserted)
}
