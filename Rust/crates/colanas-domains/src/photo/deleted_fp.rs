//! 已删除照片指纹墓碑查询（对齐 `photo/deleted-fp.ts#findDeletedMatches`）。
use std::collections::HashSet;

use colanas_http::state::KernelState;

use crate::photo::util::q;

pub struct DeletedMatches {
    pub sizes: HashSet<i64>,
    pub md5s: Vec<String>,
    pub size_only: Vec<i64>,
}

fn valid_md5(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub async fn find_deleted_matches(
    state: &KernelState,
    owner_id: &str,
    sizes: &[i64],
) -> DeletedMatches {
    let mut out = DeletedMatches {
        sizes: HashSet::new(),
        md5s: Vec::new(),
        size_only: Vec::new(),
    };
    let uid = owner_id.trim();
    if uid.is_empty() || sizes.is_empty() {
        return out;
    }
    let list = sizes
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let uid_c = uid.to_string();
    let rows: Vec<(i64, i64, Option<String>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select size, orig_size, content_md5 from photo_deleted_fp
                  where owner_id={}
                    and (size in ({list}) or orig_size in ({list}))
                  limit 20000",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            Ok(v)
        })
        .await
        .unwrap_or_default();
    for (size, orig_size, md5_raw) in rows {
        let md5 = md5_raw.unwrap_or_default().trim().to_lowercase();
        let md5_ok = valid_md5(&md5);
        for v in [size, orig_size] {
            if v <= 0 {
                continue;
            }
            out.sizes.insert(v);
            if !md5_ok && !out.size_only.contains(&v) {
                out.size_only.push(v);
            }
        }
        if md5_ok && !out.md5s.contains(&md5) {
            out.md5s.push(md5);
        }
    }
    out
}
