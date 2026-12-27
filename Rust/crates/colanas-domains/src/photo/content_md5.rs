//! 照片原始内容指纹（对齐 `photo/content-md5.ts`）。
use colanas_http::state::KernelState;

use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, resolve_abs, resolve_in_root,
};
use crate::photo::util::q;

#[derive(Clone)]
pub struct FingerprintRow {
    pub id: String,
    pub rel_path: String,
    pub root_path: Option<String>,
    pub size: i64,
    pub orig_size: Option<i64>,
    pub content_md5: Option<String>,
}

fn is_md5_hex(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn photo_item_abs(root_path: &str, rel_path: &str) -> String {
    let raw = rel_path.trim();
    let root = files_root();
    let mut cands: Vec<String> = Vec::new();
    if is_absolute_input(Some(raw)) {
        cands.push(
            resolve_abs(&absolute_input(raw))
                .to_string_lossy()
                .to_string(),
        );
    }
    if let Ok(v) = resolve_in_root(&root, Some(raw)) {
        cands.push(v);
    }
    let base = if is_absolute_input(Some(root_path)) {
        Some(
            resolve_abs(&absolute_input(root_path))
                .to_string_lossy()
                .to_string(),
        )
    } else {
        resolve_in_root(&root, Some(root_path)).ok()
    };
    if let Some(base) = base
        && let Ok(v) = resolve_in_root(&base, Some(raw))
    {
        cands.push(v);
    }
    if cands.is_empty() {
        return std::path::Path::new(&root)
            .join(raw)
            .to_string_lossy()
            .to_string();
    }
    cands
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .cloned()
        .unwrap_or_else(|| cands[0].clone())
}

pub async fn content_md5_of(abs: &str) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(abs)
        .await
        .map_err(|e| e.to_string())?;
    let mut md5 = crate::music::md5::Md5::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        md5.update(&buf[..n]);
    }
    Ok(md5.finalize())
}

/// 任何会改写照片文件的操作前固化原始指纹：已有值不覆盖，读文件失败不阻断。
pub async fn preserve_original_fingerprint(
    state: &KernelState,
    row: &FingerprintRow,
) -> (String, i64) {
    let md5 = row
        .content_md5
        .clone()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let orig_size = row.orig_size.unwrap_or(0);
    if is_md5_hex(&md5) && orig_size > 0 {
        return (md5, orig_size);
    }
    let mut next_md5 = md5.clone();
    let mut next_orig = orig_size;
    if !is_md5_hex(&next_md5)
        && let Some(root) = row.root_path.as_deref()
        && !root.is_empty()
    {
        let abs = photo_item_abs(root, &row.rel_path);
        next_md5 = content_md5_of(&abs)
            .await
            .unwrap_or_default()
            .trim()
            .to_lowercase();
    }
    if next_orig <= 0 {
        next_orig = row.size;
    }
    let patch_md5 = is_md5_hex(&next_md5) && !is_md5_hex(&md5);
    let patch_orig = next_orig > 0 && orig_size <= 0;
    if patch_md5 || patch_orig {
        let id = row.id.clone();
        let md5_c = next_md5.clone();
        let _ = state
            .db
            .write(move |tx| {
                if patch_md5 {
                    tx.execute(
                        &format!(
                            "update photo_items set content_md5={} where id={}",
                            q(&md5_c),
                            q(&id)
                        ),
                        [],
                    )?;
                }
                if patch_orig {
                    tx.execute(
                        &format!(
                            "update photo_items set orig_size={} where id={}",
                            next_orig,
                            q(&id)
                        ),
                        [],
                    )?;
                }
                Ok(())
            })
            .await;
    }
    (next_md5, next_orig)
}
