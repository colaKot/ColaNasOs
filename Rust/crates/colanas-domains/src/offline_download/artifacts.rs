//! 离线下载产物（对齐 `src/modules/offline-download/artifacts.ts`）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};

use axum::body::Bytes;
use colanas_http::state::KernelState;
use futures_util::Stream;
use rusqlite::{Row, params};
use serde_json::{Value, json};
use sha1::{Digest as Sha1Digest, Sha1};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use super::repo::now;

#[derive(Debug, Clone, Default)]
pub struct ArtifactSpec {
    pub preset: String,
    pub codec: String,
    pub height: i64,
    pub video_kbps: i64,
    pub audio_kbps: i64,
    pub audio_index: i64,
    pub container: String,
    pub subtitle_mode: String,
}

impl ArtifactSpec {
    pub fn to_json(&self) -> Value {
        json!({
            "preset": self.preset,
            "codec": self.codec,
            "height": self.height,
            "videoKbps": self.video_kbps,
            "audioKbps": self.audio_kbps,
            "audioIndex": self.audio_index,
            "container": self.container,
            "subtitleMode": self.subtitle_mode,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ArtifactRow {
    pub id: String,
    pub cache_key: String,
    pub rel_path: String,
    pub size: i64,
    pub sha256: String,
    pub etag: String,
    pub mime: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<i64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub bitrate: Option<i64>,
    pub container: String,
    pub state: String,
    pub ref_count: i64,
    pub created_at: i64,
    pub last_hit_at: i64,
}

pub fn artifact_from_row(r: &Row<'_>) -> rusqlite::Result<ArtifactRow> {
    Ok(ArtifactRow {
        id: r.get::<_, Option<String>>("id")?.unwrap_or_default(),
        cache_key: r.get::<_, Option<String>>("cache_key")?.unwrap_or_default(),
        rel_path: r.get::<_, Option<String>>("rel_path")?.unwrap_or_default(),
        size: r.get::<_, Option<i64>>("size")?.unwrap_or(0),
        sha256: r.get::<_, Option<String>>("sha256")?.unwrap_or_default(),
        etag: r.get::<_, Option<String>>("etag")?.unwrap_or_default(),
        mime: r.get::<_, Option<String>>("mime")?.unwrap_or_default(),
        width: r.get("width")?,
        height: r.get("height")?,
        duration: r.get("duration")?,
        video_codec: r.get("video_codec")?,
        audio_codec: r.get("audio_codec")?,
        bitrate: r.get("bitrate")?,
        container: r.get::<_, Option<String>>("container")?.unwrap_or_default(),
        state: r.get::<_, Option<String>>("state")?.unwrap_or_default(),
        ref_count: r.get::<_, Option<i64>>("ref_count")?.unwrap_or(0),
        created_at: r.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        last_hit_at: r.get::<_, Option<i64>>("last_hit_at")?.unwrap_or(0),
    })
}

pub struct ArtifactInput {
    pub cache_key: String,
    pub rel_path: String,
    pub size: i64,
    pub sha256: String,
    pub etag: String,
    pub container: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub bitrate_kbps: Option<i64>,
}

pub fn artifacts_root_of(state: &KernelState) -> PathBuf {
    state.data_dir.join("offline").join("artifacts")
}

pub fn artifact_dir_of(state: &KernelState, cache_key: &str) -> String {
    artifacts_root_of(state)
        .join(cache_key)
        .to_string_lossy()
        .to_string()
}

pub fn artifact_abs_of(state: &KernelState, rel_path: &str) -> PathBuf {
    state.data_dir.join(rel_path)
}

pub fn cache_key_of(item_id: &str, spec: &ArtifactSpec) -> String {
    let raw = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        item_id,
        spec.codec,
        spec.height,
        spec.video_kbps,
        spec.audio_index,
        spec.audio_kbps,
        spec.subtitle_mode,
        spec.container
    );
    let mut h = Sha1::new();
    h.update(raw.as_bytes());
    hex::encode(h.finalize())[..24].to_string()
}

pub fn mime_of(container: &str) -> &'static str {
    if container == "mkv" {
        "video/x-matroska"
    } else {
        "video/mp4"
    }
}

pub async fn sha256_file(abs: &str) -> Result<String, String> {
    let mut f = tokio::fs::File::open(abs)
        .await
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub async fn artifact_exists(state: &KernelState, row: &ArtifactRow) -> bool {
    if row.state != "active" {
        return false;
    }
    let abs = artifact_abs_of(state, &row.rel_path);
    match tokio::fs::metadata(&abs).await {
        Ok(m) => m.is_file() && m.len() as i64 == row.size,
        Err(_) => false,
    }
}

pub async fn artifact_by_cache_key(state: &KernelState, cache_key: &str) -> Option<ArtifactRow> {
    let key = cache_key.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from offline_artifacts where cache_key = ?1")?;
            let mut rs = stmt.query_map(params![key], |r| artifact_from_row(r))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn artifact_by_id(state: &KernelState, id: &str) -> Option<ArtifactRow> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from offline_artifacts where id = ?1")?;
            let mut rs = stmt.query_map(params![id], |r| artifact_from_row(r))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn upsert_artifact(state: &KernelState, input: ArtifactInput) -> Option<ArtifactRow> {
    let existing = artifact_by_cache_key(state, &input.cache_key).await;
    let t = now();
    if let Some(ex) = existing {
        let ex_id = ex.id.clone();
        let mime = mime_of(&input.container).to_string();
        let rel = input.rel_path.clone();
        let size = input.size;
        let sha = input.sha256.clone();
        let etag = input.etag.clone();
        let width = input.width;
        let height = input.height;
        let duration = input.duration_ms;
        let vcodec = input.video_codec.clone();
        let acodec = input.audio_codec.clone();
        let bitrate = input.bitrate_kbps;
        let container = input.container.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update offline_artifacts
                       set rel_path = ?1, size = ?2, sha256 = ?3, etag = ?4, mime = ?5,
                           width = ?6, height = ?7, duration = ?8, video_codec = ?9,
                           audio_codec = ?10, bitrate = ?11, container = ?12,
                           state = 'active', last_hit_at = ?13
                     where id = ?14",
                    params![
                        rel, size, sha, etag, mime, width, height, duration, vcodec, acodec,
                        bitrate, container, t, ex_id
                    ],
                )?;
                Ok(())
            })
            .await;
        return artifact_by_id(state, &ex.id).await.or(Some(ex));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let id_c = id.clone();
    let cache_key = input.cache_key.clone();
    let rel = input.rel_path.clone();
    let size = input.size;
    let sha = input.sha256.clone();
    let etag = input.etag.clone();
    let mime = mime_of(&input.container).to_string();
    let width = input.width;
    let height = input.height;
    let duration = input.duration_ms;
    let vcodec = input.video_codec.clone();
    let acodec = input.audio_codec.clone();
    let bitrate = input.bitrate_kbps;
    let container = input.container.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into offline_artifacts
                  (id, cache_key, rel_path, size, sha256, etag, mime, width, height, duration,
                   video_codec, audio_codec, bitrate, container, state, ref_count, created_at, last_hit_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'active', 0, ?15, ?15)",
                params![
                    id_c, cache_key, rel, size, sha, etag, mime, width, height, duration,
                    vcodec, acodec, bitrate, container, t
                ],
            )?;
            Ok(())
        })
        .await;
    if res.is_err() {
        return None;
    }
    artifact_by_id(state, &id).await
}

pub async fn touch_artifact(state: &KernelState, id: &str) {
    let id = id.to_string();
    let t = now();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update offline_artifacts set last_hit_at = ?1 where id = ?2",
                params![t, id],
            )?;
            Ok(())
        })
        .await;
}

pub async fn release_artifact(state: &KernelState, id: &str) -> i64 {
    let Some(row) = artifact_by_id(state, id).await else {
        return 0;
    };
    let next = (row.ref_count - 1).max(0);
    let id_c = row.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update offline_artifacts set ref_count = ?1 where id = ?2",
                params![next, id_c],
            )?;
            Ok(())
        })
        .await;
    next
}

static DOWNLOADING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

struct GuardedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>,
    id: String,
}

impl Stream for GuardedStream {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for GuardedStream {
    fn drop(&mut self) {
        if let Ok(mut g) = DOWNLOADING.lock() {
            g.remove(&self.id);
        }
    }
}

pub fn guarded_download_stream(
    id: &str,
    inner: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    DOWNLOADING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string());
    GuardedStream {
        inner: Box::pin(inner),
        id: id.to_string(),
    }
}

fn is_downloading(id: &str) -> bool {
    DOWNLOADING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(id)
}

#[derive(Debug, Clone, Default)]
pub struct StorageUsage {
    pub count: i64,
    pub bytes: i64,
    pub oldest_days: i64,
}

impl StorageUsage {
    pub fn to_json(&self) -> Value {
        json!({
            "count": self.count,
            "bytes": self.bytes,
            "oldestDays": self.oldest_days,
        })
    }
}

pub async fn storage_usage_of(state: &KernelState) -> StorageUsage {
    let row: Option<(Option<i64>, Option<i64>, Option<i64>)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select count(*), coalesce(sum(size), 0), min(last_hit_at) from offline_artifacts",
            )?;
            let mut rs = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let (n, bytes, oldest) = row.unwrap_or((Some(0), Some(0), None));
    let n = n.unwrap_or(0);
    let bytes = bytes.unwrap_or(0);
    let oldest = oldest.unwrap_or(0);
    let oldest_days = if n > 0 && oldest > 0 {
        ((now() - oldest) / 86400).max(0)
    } else {
        0
    };
    StorageUsage {
        count: n,
        bytes,
        oldest_days,
    }
}

const ARTIFACT_TTL_SEC: i64 = 24 * 3600;
const ARTIFACT_HARD_TTL_SEC: i64 = 7 * 24 * 3600;
const CLEANUP_RECENT_READY_SEC: i64 = 120;

fn mtime_age_secs(path: &Path) -> Option<i64> {
    let st = std::fs::metadata(path).ok()?;
    let m = st.modified().ok()?;
    let d = std::time::SystemTime::now().duration_since(m).ok()?;
    Some(d.as_secs() as i64)
}

pub async fn cleanup_artifacts(
    state: &Arc<KernelState>,
    older_than_days: f64,
    force: bool,
) -> Value {
    let t = now();
    let days = if older_than_days.is_finite() {
        older_than_days.max(0.0)
    } else {
        0.0
    };
    let cutoff = t as f64 - days * 86400.0;
    let rows: Vec<(String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            if days == 0.0 {
                let mut stmt = conn.prepare("select id, rel_path, size from offline_artifacts")?;
                let mut rs = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ))
                })?;
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "select id, rel_path, size from offline_artifacts where last_hit_at < ?1",
                )?;
                let mut rs = stmt.query_map(params![cutoff], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ))
                })?;
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut fresh: HashSet<String> = HashSet::new();
    if !force {
        let since = t - CLEANUP_RECENT_READY_SEC;
        let ids: Vec<String> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select distinct artifact_id from offline_jobs
                      where state = 'ready' and artifact_id is not null and updated_at >= ?1",
                )?;
                let mut rs = stmt.query_map(params![since], |r| r.get::<_, Option<String>>(0))?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?.unwrap_or_default());
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for id in ids {
            fresh.insert(id);
        }
    }
    let mut freed = 0i64;
    let mut removed = 0i64;
    let mut skipped = 0i64;
    for (id, rel_path, size) in rows {
        if is_downloading(&id) || fresh.contains(&id) {
            skipped += 1;
            continue;
        }
        let abs = artifact_abs_of(state, &rel_path);
        if let Some(dir) = abs.parent() {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        let id_c = id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute("delete from offline_artifacts where id = ?1", params![id_c])?;
                Ok(())
            })
            .await;
        freed += size;
        removed += 1;
    }
    cleanup_orphan_dirs(state, CLEANUP_RECENT_READY_SEC).await;
    let after = storage_usage_of(state).await;
    if removed > 0 || skipped > 0 {
        tracing::info!(
            removed,
            skipped,
            freed,
            days,
            force,
            "offline artifacts cleaned"
        );
    }
    json!({
        "removed": removed,
        "freedBytes": freed,
        "skipped": skipped,
        "count": after.count,
        "bytes": after.bytes,
    })
}

async fn cleanup_orphan_dirs(state: &Arc<KernelState>, min_age_secs: i64) {
    let alive: HashSet<String> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select cache_key from offline_artifacts")?;
            let mut rs = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
            let mut out = HashSet::new();
            while let Some(r) = rs.next() {
                out.insert(r?.unwrap_or_default());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let root = artifacts_root_of(state);
    let Ok(mut rd) = tokio::fs::read_dir(&root).await else {
        return;
    };
    while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name().to_string_lossy().to_string();
        if alive.contains(&name) {
            continue;
        }
        let path = e.path();
        let Ok(meta) = tokio::fs::metadata(&path).await else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        if let Some(age) = mtime_age_secs(&path) {
            if age < min_age_secs {
                continue;
            }
        }
        let _ = tokio::fs::remove_dir_all(&path).await;
    }
}

pub async fn sweep_artifacts(state: &Arc<KernelState>) -> usize {
    let t = now();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, rel_path from offline_artifacts
                  where last_hit_at < ?1
                    and (ref_count = 0 or last_hit_at < ?2)",
            )?;
            let mut rs = stmt.query_map(
                params![t - ARTIFACT_TTL_SEC, t - ARTIFACT_HARD_TTL_SEC],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                },
            )?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let n = rows.len();
    for (id, rel_path) in rows {
        let abs = artifact_abs_of(state, &rel_path);
        if let Some(dir) = abs.parent() {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        let id_c = id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute("delete from offline_artifacts where id = ?1", params![id_c])?;
                Ok(())
            })
            .await;
    }
    cleanup_orphan_dirs(state, ARTIFACT_TTL_SEC).await;
    if n > 0 {
        tracing::info!(removed = n, "offline artifacts swept");
    }
    n
}

pub fn start_sweeper(state: &Arc<KernelState>) {
    let st = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let _ = sweep_artifacts(&st).await;
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(3600));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = sweep_artifacts(&st).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(
        codec: &str,
        height: i64,
        vk: i64,
        ak: i64,
        sub: &str,
        container: &str,
    ) -> ArtifactSpec {
        ArtifactSpec {
            preset: "1080p_3m".into(),
            codec: codec.into(),
            height,
            video_kbps: vk,
            audio_kbps: ak,
            audio_index: 0,
            container: container.into(),
            subtitle_mode: sub.into(),
        }
    }

    #[test]
    fn cache_key_excludes_preset_and_matches_ts() {
        let s = spec("h265", 1080, 3000, 128, "none", "mp4");
        assert_eq!(cache_key_of("v1", &s), "581b875caab95d80cf62a080");
        let mut s2 = s.clone();
        s2.preset = "custom".into();
        assert_eq!(cache_key_of("v1", &s2), cache_key_of("v1", &s));
    }

    #[test]
    fn cache_key_original_matches_ts() {
        let s = spec("original", 0, 0, 0, "none", "mkv");
        assert_eq!(cache_key_of("voff_1", &s), "b056ad94187508542dd77eea");
        assert_eq!(mime_of("mkv"), "video/x-matroska");
        assert_eq!(mime_of("mp4"), "video/mp4");
    }
}
