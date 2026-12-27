//! photo 账号私有状态 SQL 片段与批量写操作。
use rusqlite::Connection;
use serde_json::Value;

use super::util::{in_list, now_sec, q};

pub fn favorite_expr(alias: &str, uid: &str) -> String {
    format!(
        "coalesce((select s.favorite from photo_item_user_state s where s.owner_id={} and s.item_id={alias}.id),0)",
        q(uid)
    )
}

pub fn not_trashed(alias: &str, uid: &str) -> String {
    format!(
        "not exists (select 1 from photo_item_user_state s where s.owner_id={} and s.item_id={alias}.id and (s.in_trash=1 or s.removed=1))",
        q(uid)
    )
}

pub fn only_favorite(alias: &str, uid: &str) -> String {
    format!("{} = 1", favorite_expr(alias, uid))
}

pub fn owner_scope(alias: &str, uid: &str) -> String {
    format!(
        "{alias}.library_id in (select id from photo_library_scope where owner_id={})",
        q(uid)
    )
}

pub fn set_favorite(
    conn: &Connection,
    uid: &str,
    ids: &[String],
    favorite: bool,
) -> rusqlite::Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let visible: Vec<String> = {
        let sql = format!(
            "select i.id from photo_items i where i.id in {} and {}",
            in_list(ids),
            owner_scope("i", uid)
        );
        let mut st = conn.prepare(&sql)?;
        let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
        mapped.filter_map(|x| x.ok()).collect()
    };
    if visible.is_empty() {
        return Ok(0);
    }
    let fav = if favorite { 1 } else { 0 };
    let ts = now_sec();
    for id in &visible {
        conn.execute(
            "insert into photo_item_user_state (owner_id,item_id,favorite,updated_at) values (?1,?2,?3,?4)
             on conflict(owner_id,item_id) do update set favorite=excluded.favorite, updated_at=excluded.updated_at",
            rusqlite::params![uid, id, fav, ts],
        )?;
    }
    Ok(visible.len())
}

pub fn trash_items(
    conn: &Connection,
    uid: &str,
    ids: &[String],
    batch_id: &str,
) -> rusqlite::Result<(usize, Vec<String>)> {
    if ids.is_empty() {
        return Ok((0, Vec::new()));
    }
    let visible: Vec<String> = {
        let sql = format!(
            "select i.id from photo_items i where i.id in {} and {} and {}",
            in_list(ids),
            owner_scope("i", uid),
            not_trashed("i", uid)
        );
        let mut st = conn.prepare(&sql)?;
        let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
        mapped.filter_map(|x| x.ok()).collect()
    };
    let ts = now_sec();
    for id in &visible {
        conn.execute(
            "insert into photo_item_user_state (owner_id,item_id,in_trash,deleted_at,delete_batch_id,removed,updated_at)
             values (?1,?2,1,?3,?4,0,?3)
             on conflict(owner_id,item_id) do update set in_trash=1, deleted_at=excluded.deleted_at,
               delete_batch_id=excluded.delete_batch_id, removed=0, updated_at=excluded.updated_at",
            rusqlite::params![uid, id, ts, batch_id],
        )?;
    }
    Ok((visible.len(), visible))
}

pub fn remove_items_for_user(
    conn: &Connection,
    uid: &str,
    ids: &[String],
) -> rusqlite::Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let visible: Vec<String> = {
        let sql = format!(
            "select i.id from photo_items i where i.id in {} and {}",
            in_list(ids),
            owner_scope("i", uid)
        );
        let mut st = conn.prepare(&sql)?;
        let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
        mapped.filter_map(|x| x.ok()).collect()
    };
    let ts = now_sec();
    for id in &visible {
        conn.execute(
            "insert into photo_item_user_state (owner_id,item_id,in_trash,deleted_at,delete_batch_id,removed,updated_at)
             values (?1,?2,0,null,null,1,?3)
             on conflict(owner_id,item_id) do update set in_trash=0, deleted_at=null,
               delete_batch_id=null, removed=1, updated_at=excluded.updated_at",
            rusqlite::params![uid, id, ts],
        )?;
    }
    Ok(visible.len())
}

pub fn record_deleted_fingerprints(
    conn: &Connection,
    owner_id: &str,
    ids: &[String],
) -> rusqlite::Result<usize> {
    let uid = owner_id.trim();
    if ids.is_empty() {
        return Ok(0);
    }
    let now = now_sec();
    let sql = if uid.is_empty() {
        format!(
            "insert or ignore into photo_deleted_fp (owner_id,size,orig_size,content_md5,created_at)
             select l.owner_id,p.size,p.orig_size,coalesce(p.content_md5,''),?1
               from photo_items p join photo_libraries l on l.id=p.library_id
              where p.id in {}",
            in_list(ids)
        )
    } else {
        format!(
            "insert or ignore into photo_deleted_fp (owner_id,size,orig_size,content_md5,created_at)
             select {},p.size,p.orig_size,coalesce(p.content_md5,''),?1 from photo_items p where p.id in {}",
            q(uid),
            in_list(ids)
        )
    };
    conn.execute(&sql, rusqlite::params![now])
}

pub fn arr_is_trashed(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}
