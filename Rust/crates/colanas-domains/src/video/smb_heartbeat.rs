//! SMB 来源在线心跳（迁移自 `src/modules/video/index.ts` probeTick）：
//! - 每 20s 对 `online_checked_at` 为空或超过 25s 的 SMB 来源（limit 200）按 host 分组
//! - 每个 host 做 1s TCP 探测（不走 15s 缓存）；端口通后验证共享可读（带凭据建会话 + access 3s 超时）
//! - 写回 video_library_sources.online_state/online_checked_at 与主来源对应的 video_libraries
//! - 从离线(2)恢复在线(1)时入队 video.scan（maxAttempts=1）；状态翻转时广播 video.smb.online

use std::sync::Arc;
use std::time::Duration;

use colanas_http::state::KernelState;
use serde_json::json;

use crate::video::library_crud::open_smb_password;
use crate::video::source_probe::{ONLINE_NO, ONLINE_YES, parse_unc_host, probe_smb_with};
use crate::video::util::now_secs;

#[derive(Debug, Clone)]
struct ProbeRow {
    id: String,
    library_id: String,
    host: Option<String>,
    unc_path: Option<String>,
    root_path: String,
    online_state: Option<i64>,
    smb_user: Option<String>,
    smb_password_enc: Option<String>,
}

async fn run_net(args: &[String]) -> (i32, String) {
    #[cfg(windows)]
    {
        use std::process::Stdio;
        let mut cmd = tokio::process::Command::new("net");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.creation_flags(0x0800_0000);
        match tokio::time::timeout(Duration::from_millis(8000), cmd.output()).await {
            Ok(Ok(out)) => {
                let code = out.status.code().unwrap_or(1);
                let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                (code, stderr)
            }
            _ => (1, String::new()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        (0, String::new())
    }
}

pub(crate) async fn ensure_smb_session(unc: &str, username: Option<&str>, password: &str) -> bool {
    if !cfg!(windows) {
        return true;
    }
    if password.is_empty() {
        return true;
    }
    let root = unc.trim_end_matches('/');
    if root.is_empty() {
        return false;
    }
    let mut args: Vec<String> = vec!["use".to_string(), root.to_string(), password.to_string()];
    if let Some(u) = username
        && !u.is_empty()
    {
        args.push(format!("/user:{u}"));
    }
    args.push("/persistent:no".to_string());
    let (code, stderr) = run_net(&args).await;
    if code == 0 {
        return true;
    }
    if stderr.contains("1219") {
        let del = vec![
            "use".to_string(),
            root.to_string(),
            "/delete".to_string(),
            "/y".to_string(),
        ];
        let _ = run_net(&del).await;
        let (code2, _) = run_net(&args).await;
        return code2 == 0;
    }
    false
}

pub(crate) async fn verify_smb_share(
    root_abs: &str,
    username: Option<&str>,
    password: &str,
) -> bool {
    let root = root_abs.trim();
    if root.is_empty() {
        return false;
    }
    if !ensure_smb_session(root, username, password).await {
        return false;
    }
    let root_owned = root.to_string();
    let check = tokio::task::spawn_blocking(move || std::fs::metadata(root_owned).is_ok());
    matches!(
        tokio::time::timeout(Duration::from_millis(3000), check).await,
        Ok(Ok(true))
    )
}

async fn probe_tick(state: &Arc<KernelState>) -> Result<(), String> {
    let cut = now_secs() - 25;
    let rows: Vec<ProbeRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, library_id, host, unc_path, root_path, online_state, \
                        smb_user, smb_password_enc \
                   from video_library_sources \
                  where conn_type = 'smb' \
                    and (online_checked_at is null or online_checked_at <= ?1) \
                  limit 200",
            )?;
            let mut rs = stmt.query([cut])?;
            let mut out = Vec::new();
            while let Some(r) = rs.next()? {
                out.push(ProbeRow {
                    id: r.get(0)?,
                    library_id: r.get(1)?,
                    host: r.get(2)?,
                    unc_path: r.get(3)?,
                    root_path: r.get(4)?,
                    online_state: r.get(5)?,
                    smb_user: r.get(6)?,
                    smb_password_enc: r.get(7)?,
                });
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;

    let mut groups: Vec<(String, Vec<ProbeRow>)> = Vec::new();
    for r in rows {
        let mut host = r.host.clone().unwrap_or_default().trim().to_string();
        if host.is_empty() {
            let raw = r.unc_path.clone().unwrap_or_else(|| r.root_path.clone());
            match parse_unc_host(&raw) {
                Some(h) => host = h,
                None => continue,
            }
        }
        if host.is_empty() {
            continue;
        }
        if let Some((_, list)) = groups.iter_mut().find(|(h, _)| h == &host) {
            list.push(r);
        } else {
            groups.push((host, vec![r]));
        }
    }

    let checked_at = now_secs();
    let mut effects: Vec<(String, String, i64, i64)> = Vec::new();
    for (host, list) in &groups {
        let mut online = probe_smb_with(host, Duration::from_millis(1000), 0).await;
        if online == ONLINE_YES {
            let sample = &list[0];
            let pass = open_smb_password(sample.smb_password_enc.as_deref());
            if !verify_smb_share(&sample.root_path, sample.smb_user.as_deref(), &pass).await {
                online = ONLINE_NO;
            }
        }
        let mut updates: Vec<(String, String, String, i64, i64)> = Vec::new();
        for r in list {
            let prev = r.online_state.unwrap_or(0);
            updates.push((
                r.id.clone(),
                r.library_id.clone(),
                r.root_path.clone(),
                prev,
                online,
            ));
        }
        let st = state.clone();
        let updates_for_db = updates.clone();
        st.db
            .write(move |tx| {
                for (sid, lid, root_path, _, state_val) in &updates_for_db {
                    tx.execute(
                        "update video_library_sources \
                            set online_state = ?1, online_checked_at = ?2 where id = ?3",
                        rusqlite::params![state_val, checked_at, sid],
                    )?;
                    let _ = tx.execute(
                        "update video_libraries \
                            set online_state = ?1, online_checked_at = ?2 \
                          where id = ?3 and root_path = ?4",
                        rusqlite::params![state_val, checked_at, lid, root_path],
                    );
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        for (sid, lid, _, prev, state_val) in updates {
            effects.push((lid, sid, prev, state_val));
        }
    }

    for (lid, sid, prev, state_val) in effects {
        if state_val == ONLINE_YES && prev == ONLINE_NO {
            let _ = state
                .queue
                .enqueue_if_idle("video.scan", &json!({"libraryId": lid}), None, Some(1))
                .await;
        }
        if state_val != prev {
            state.events.emit(
                "video.smb.online",
                Some(json!({
                    "libraryId": lid,
                    "sourceId": sid,
                    "onlineState": state_val,
                })),
            );
        }
    }
    Ok(())
}

pub(crate) fn schedule_startup_heartbeat(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!("[dev] 重叠模式：跳过影视 SMB 在线探测");
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        let smb_count: i64 = st
            .db
            .read(|conn| {
                Ok(conn.query_row(
                    "select count(*) from video_library_sources where conn_type = 'smb'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap_or(0);
        // 启动时已有 SMB 来源：立即探一轮并进入 20s 周期（对齐 TS）。
        // 启动时还没有任何 SMB 来源：首次心跳延后 90s，避免对照夹具运行中途新建来源
        // 正好撞上 20s 定时器导致同一请求两侧状态不一致；新建来源仍会在 90s 内被探测。
        if smb_count == 0 {
            tokio::time::sleep(Duration::from_secs(90)).await;
        }
        if let Err(e) = probe_tick(&st).await {
            tracing::warn!(err = %e, "smb probe heartbeat failed");
        }
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if let Err(e) = probe_tick(&st).await {
                tracing::warn!(err = %e, "smb probe heartbeat failed");
            }
        }
    });
}
