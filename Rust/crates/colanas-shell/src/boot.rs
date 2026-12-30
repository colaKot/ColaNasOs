//! 崩溃自愈记账与版本目录装配（移植 `kernel/update/boot.ts` + `electron/versioned.ts` 的
//! `prepareBoot` / `preferInstalledKernel` / `pruneOldKernels`）。
//!
//! `<dataDir>/boot.json` 字段：`id` 本次启动的版本目录（D10314）、`attempts` 连续启动尝试次数
//! （健康后清零）、`firstBootAt`、`healthyAt`（null = 还没健康过）。
//! 连续 3 次起不来判定新版本坏 → 自动切回上一版并把坏指针改名留档。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const MAX_BOOT_ATTEMPTS: u32 = 3;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootState {
    pub id: String,
    pub attempts: u32,
    pub first_boot_at: u64,
    pub healthy_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    Ok,
    Reset,
    Rollback,
    Retry,
}

impl BootAction {
    pub fn as_str(self) -> &'static str {
        match self {
            BootAction::Ok => "ok",
            BootAction::Reset => "reset",
            BootAction::Rollback => "rollback",
            BootAction::Retry => "retry",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BootDecision {
    /// ok / reset / rollback / retry / local（回滚失败退回安装目录内核）
    pub action: &'static str,
    pub id: Option<String>,
    pub message: String,
}

pub fn read_boot(data_dir: &Path) -> Option<BootState> {
    let raw = fs::read_to_string(data_dir.join("boot.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let id = v.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let num = |key: &str| -> Option<u64> {
        v.get(key).and_then(|x| {
            x.as_u64()
                .or_else(|| x.as_f64().filter(|f| f.is_finite()).map(|f| f as u64))
                .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
    };
    Some(BootState {
        id,
        attempts: num("attempts").unwrap_or(0) as u32,
        first_boot_at: num("firstBootAt").unwrap_or_else(now_ms),
        healthy_at: match v.get("healthyAt") {
            Some(Value::Null) | None => None,
            _ => num("healthyAt"),
        },
    })
}

pub fn write_boot(data_dir: &Path, state: &BootState) {
    let _ = fs::create_dir_all(data_dir);
    let file = data_dir.join("boot.json");
    let tmp = data_dir.join("boot.json.tmp");
    let body = json!({
        "id": state.id,
        "attempts": state.attempts,
        "firstBootAt": state.first_boot_at,
        "healthyAt": state.healthy_at,
    });
    if fs::write(
        &tmp,
        serde_json::to_string_pretty(&body).unwrap_or_default(),
    )
    .is_ok()
    {
        let _ = fs::rename(&tmp, &file);
    }
}

/// 纯函数：给出「这次启动该怎么办」（与 TS `evaluateBoot` 逐分支一致）。
pub fn evaluate_boot(
    previous: Option<&BootState>,
    current_id: Option<&str>,
    now: u64,
) -> (BootAction, Option<BootState>) {
    let Some(cid) = current_id else {
        return (BootAction::Ok, previous.cloned());
    };
    let Some(prev) = previous else {
        return (
            BootAction::Ok,
            Some(BootState {
                id: cid.to_string(),
                attempts: 0,
                first_boot_at: now,
                healthy_at: None,
            }),
        );
    };
    if prev.id != cid {
        return (
            BootAction::Reset,
            Some(BootState {
                id: cid.to_string(),
                attempts: 0,
                first_boot_at: now,
                healthy_at: None,
            }),
        );
    }
    if prev.healthy_at.is_some() {
        return (
            BootAction::Ok,
            Some(BootState {
                attempts: 0,
                ..prev.clone()
            }),
        );
    }
    if prev.attempts >= MAX_BOOT_ATTEMPTS {
        return (BootAction::Rollback, Some(prev.clone()));
    }
    (
        BootAction::Retry,
        Some(BootState {
            attempts: prev.attempts + 1,
            ..prev.clone()
        }),
    )
}

/// 内核 listen 成功后调用：记一笔健康，之后不再累计 attempts。
pub fn mark_healthy(data_dir: &Path, id: &str) {
    if id.trim().is_empty() {
        return;
    }
    let prev = read_boot(data_dir);
    let first_boot_at = match prev {
        Some(p) if p.id == id => p.first_boot_at,
        _ => now_ms(),
    };
    write_boot(
        data_dir,
        &BootState {
            id: id.to_string(),
            attempts: 0,
            first_boot_at,
            healthy_at: Some(now_ms()),
        },
    );
}

pub fn version_id(n: u32) -> String {
    format!("D{n:03}")
}

pub fn parse_version_id(id: &str) -> Option<u32> {
    let rest = id.strip_prefix('D')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u32>().ok()
}

/// `X.Y.Z` → `major*10000 + minor*100 + patch`（与 TS `semverCode` 一致）。
pub fn semver_code(semver: &str) -> Option<u32> {
    let parts: Vec<&str> = semver.trim().split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let a: u32 = parts[0].parse().ok()?;
    let b: u32 = parts[1].parse().ok()?;
    let c: u32 = parts[2].parse().ok()?;
    Some(a * 10_000 + b * 100 + c)
}

pub fn current_pointer_id(data_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(data_dir.join("versions").join("current.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let id = v.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() || parse_version_id(&id).is_none() {
        return None;
    }
    Some(id)
}

pub fn write_pointer(data_dir: &Path, id: &str) -> Result<(), String> {
    let dir = data_dir.join("versions");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let p = dir.join("current.json");
    let tmp = dir.join(format!("current.json.tmp-{}", std::process::id()));
    fs::write(&tmp, json!({"id": id, "at": now_ms()}).to_string()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

fn list_versions(data_dir: &Path) -> Vec<(String, u32, PathBuf)> {
    let dir = data_dir.join("versions");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, u32, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(v) = parse_version_id(&name) {
            out.push((name, v, e.path()));
        }
    }
    out.sort_by_key(|x| x.1);
    out
}

/// 切回上一版本（允许降级）：返回回滚到的版本 id。
pub fn rollback_pointer(data_dir: &Path) -> Result<String, String> {
    let cur = current_pointer_id(data_dir);
    let all = list_versions(data_dir);
    if all.len() < 2 {
        return Err("没有可回滚的历史版本".to_string());
    }
    let idx = cur
        .as_deref()
        .and_then(|c| all.iter().position(|v| v.0 == c));
    let prev = match idx {
        Some(i) if i > 0 => all[i - 1].clone(),
        Some(_) => all[all.len() - 1].clone(),
        None => all[all.len() - 1].clone(),
    };
    if let Some(c) = &cur
        && &prev.0 == c
    {
        return Err("没有可回滚的历史版本".to_string());
    }
    write_pointer(data_dir, &prev.0)?;
    Ok(prev.0)
}

/// 启动前自愈判定（对应 TS `prepareBoot`）：
/// - rollback：切回上一版并重置 boot.json；无上一版 → 把坏指针改名留档，本次退回安装目录内核（local）；
/// - retry/reset/ok：按评估结论写 boot.json 并返回应使用的版本 id（None = 安装目录内核）。
pub fn prepare_boot(data_dir: &Path) -> BootDecision {
    let cur = current_pointer_id(data_dir);
    let prev = read_boot(data_dir);
    let (action, state) = evaluate_boot(prev.as_ref(), cur.as_deref(), now_ms());
    if action == BootAction::Rollback {
        match rollback_pointer(data_dir) {
            Ok(rolled) => {
                write_boot(
                    data_dir,
                    &BootState {
                        id: rolled.clone(),
                        attempts: 0,
                        first_boot_at: now_ms(),
                        healthy_at: None,
                    },
                );
                return BootDecision {
                    action: "rollback",
                    id: Some(rolled.clone()),
                    message: format!("已回滚到 {rolled}"),
                };
            }
            Err(err) => {
                let pointer = data_dir.join("versions").join("current.json");
                let _ = fs::rename(
                    &pointer,
                    data_dir
                        .join("versions")
                        .join(format!("current.bad-{}.json", now_ms())),
                );
                return BootDecision {
                    action: "local",
                    id: None,
                    message: format!("回滚失败（{err}），本次退回安装目录内核"),
                };
            }
        }
    }
    if let Some(s) = &state {
        write_boot(data_dir, s);
    }
    let message = match action {
        BootAction::Retry => format!(
            "第 {} 次启动 {}",
            state.as_ref().map(|s| s.attempts).unwrap_or(0),
            cur.clone().unwrap_or_default()
        ),
        BootAction::Reset => format!("指针指向 {}，重新计数", cur.clone().unwrap_or_default()),
        _ => String::new(),
    };
    BootDecision {
        action: action.as_str(),
        id: cur,
        message,
    }
}

/// 只留当前版 + 版本号最大的 keep 个（回滚够用；与 TS `pruneVersions` 一致）。
pub fn prune_versions(data_dir: &Path, keep: usize) -> Vec<String> {
    let all = list_versions(data_dir);
    let cur = current_pointer_id(data_dir);
    let mut keep_ids = std::collections::HashSet::new();
    if let Some(c) = &cur {
        keep_ids.insert(c.clone());
    }
    for v in all.iter().rev() {
        if keep_ids.len() >= keep && cur.is_some() && !keep_ids.contains(&v.0) {
            break;
        }
        keep_ids.insert(v.0.clone());
    }
    let mut removed = Vec::new();
    for v in all {
        if keep_ids.contains(&v.0) {
            continue;
        }
        if fs::remove_dir_all(&v.2).is_ok() {
            removed.push(v.0);
        }
    }
    removed
}

/// 版本目录里可用的 Rust 内核可执行文件（按优先级）。
/// 2.0.3 起内核名去 `_Rust` → `colanas-server.exe`；仍兼容旧版版本目录里的
/// `colanas-server_Rust.exe`（升级/回滚到 2.0.2 及更早版本时用）。
pub fn version_dir_exe(dir: &Path) -> Option<PathBuf> {
    for rel in [
        "kernel/colanas-server.exe",
        "resources/rust/colanas-server.exe",
        "colanas-server.exe",
        // 旧过渡期版本目录（2.0.2 及以前）
        "kernel/colanas-server_Rust.exe",
        "resources/rust/colanas-server_Rust.exe",
        "colanas-server_Rust.exe",
    ] {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 版本目录完整性（对齐 TS `resolveKernelEntry` 的「齐了才算可用」思路）：
/// 必须真的含有一份 Rust 内核可执行文件；否则视为不完整，退回安装目录内核。
pub fn version_dir_complete(dir: &Path) -> bool {
    dir.is_dir() && version_dir_exe(dir).is_some()
}

/// 稳定内核启动路径：`<dataDir>/bin/colanas-server.exe`。
///
/// 每次更新都会把内核复制进新的版本目录（`versions/D2000x/kernel/colanas-server.exe`），
/// 路径一变，Windows 防火墙就把新 exe 当新程序重新弹窗要许可。改为启动前把当前版本
/// 内核复制到固定路径（同版本已同步过则跳过），外壳始终从这个固定路径拉起内核：
/// 用户对固定路径允许一次后，后续升级/重装替换的只是同路径的新文件，不再重复询问。
pub fn materialize_stable_kernel(data_dir: &Path, source: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("bin");
    let dst = dir.join("colanas-server.exe");
    if source == dst {
        return Ok(dst);
    }
    let meta = fs::metadata(source).map_err(|e| format!("内核不存在 {}: {e}", source.display()))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sig = format!("{}\n{}\n{}", source.to_string_lossy(), meta.len(), mtime);
    let marker = dir.join("kernel.source");
    if dst.is_file()
        && fs::metadata(&dst).map(|m| m.len()).ok() == Some(meta.len())
        && fs::read_to_string(&marker).ok().as_deref() == Some(sig.as_str())
    {
        return Ok(dst);
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("colanas-server.exe.tmp-{}", std::process::id()));
    if let Err(e) = fs::copy(source, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(first) = fs::rename(&tmp, &dst) {
        // Windows 上目标文件被运行中的旧内核占用时 rename 会失败；尝试先删再改名。
        if fs::remove_file(&dst).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(first.to_string());
        }
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    fs::write(&marker, &sig).map_err(|e| e.to_string())?;
    Ok(dst)
}

/// 首装播种（对应 TS `seedIfNeeded` / `seedVersionDir`）：没有 `versions/current.json` 时，
/// 把安装包内核播种成 `versions/D<semverCode>/kernel/colanas-server.exe` 并写 `version.json`、
/// 切指针与 `boot.json`，让首装机型也进入受管版本目录（增量更新 / 自愈 / prefer 才会生效）。
/// 已有指针时返回 `Ok(None)`，不覆盖用户已激活的版本。
pub fn seed_if_needed(
    data_dir: &Path,
    install_exe: &Path,
    install_semver: &str,
) -> Result<Option<String>, String> {
    if data_dir.join("versions").join("current.json").exists() {
        return Ok(None);
    }
    let Some(install_n) = semver_code(install_semver) else {
        return Err(format!("非法版本号: {install_semver}"));
    };
    if !install_exe.is_file() {
        return Err(format!("安装包内核不存在: {}", install_exe.display()));
    }
    let id = version_id(install_n);
    let vdir = data_dir.join("versions").join(&id);
    let meta = vdir.join("version.json");
    let kdir = vdir.join("kernel");
    fs::create_dir_all(&kdir).map_err(|e| e.to_string())?;
    let dst = kdir.join("colanas-server.exe");
    // 同目录已存在（重装/指针丢失）时只补指针；缺 exe 时重新复制。
    if !dst.is_file() {
        fs::copy(install_exe, &dst).map_err(|e| e.to_string())?;
    }
    if !meta.is_file() {
        fs::write(
            &meta,
            json!({
                "semver": install_semver,
                "version": install_n,
                "buildNumber": install_n % 100,
                "versionCode": install_n,
                "source": "seed",
            })
            .to_string(),
        )
        .map_err(|e| e.to_string())?;
    }
    write_pointer(data_dir, &id)?;
    // 不在这里写 boot.json：随后 prepare_boot 会按「首次看到该 id」写 attempts=0；
    // 若这里先写，会被 prepare_boot 当成同版本续跑而误记成第 1 次重试。
    Ok(Some(id))
}

/// 安装包升级后的内核对齐（对应 TS `preferInstalledKernel`）：
/// 安装包版本比 `versions/current.json` 新 → 把安装包内核播种成新版本目录并切指针，返回新 id。
pub fn prefer_installed_kernel(
    data_dir: &Path,
    install_exe: &Path,
    install_semver: &str,
) -> Result<Option<String>, String> {
    let pointer = data_dir.join("versions").join("current.json");
    if !pointer.exists() {
        return Ok(None);
    }
    let Some(cur_id) = current_pointer_id(data_dir) else {
        return Ok(None);
    };
    let Some(cur_n) = parse_version_id(&cur_id) else {
        return Ok(None);
    };
    let Some(install_n) = semver_code(install_semver) else {
        return Ok(None);
    };
    if install_n <= cur_n {
        return Ok(None);
    }
    if !install_exe.is_file() {
        return Err(format!("安装包内核不存在: {}", install_exe.display()));
    }
    let id = version_id(install_n);
    let vdir = data_dir.join("versions").join(&id);
    let meta = vdir.join("version.json");
    if !meta.is_file() {
        let kdir = vdir.join("kernel");
        fs::create_dir_all(&kdir).map_err(|e| e.to_string())?;
        fs::copy(install_exe, kdir.join("colanas-server.exe")).map_err(|e| e.to_string())?;
        fs::write(
            &meta,
            json!({"semver": install_semver, "version": install_n, "source": "setup"}).to_string(),
        )
        .map_err(|e| e.to_string())?;
    }
    write_pointer(data_dir, &id)?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "colanas-boot-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn state(id: &str, attempts: u32, healthy: Option<u64>) -> BootState {
        BootState {
            id: id.to_string(),
            attempts,
            first_boot_at: 1,
            healthy_at: healthy,
        }
    }

    #[test]
    fn version_ids_and_semver() {
        assert_eq!(version_id(10313), "D10313");
        assert_eq!(version_id(104), "D104");
        assert_eq!(parse_version_id("D10313"), Some(10313));
        assert_eq!(parse_version_id("bad"), None);
        assert_eq!(semver_code("1.15.0"), Some(11500));
        assert_eq!(semver_code("1.3.13"), Some(10313));
        assert_eq!(semver_code("x.y.z"), None);
    }

    #[test]
    fn evaluate_boot_matches_ts() {
        let (a, s) = evaluate_boot(None, None, 10);
        assert_eq!(a, BootAction::Ok);
        assert!(s.is_none());
        let (a, s) = evaluate_boot(None, Some("D1"), 10);
        assert_eq!(a, BootAction::Ok);
        assert_eq!(s.unwrap().attempts, 0);
        let (a, s) = evaluate_boot(Some(&state("D1", 2, None)), Some("D2"), 10);
        assert_eq!(a, BootAction::Reset);
        assert_eq!(s.unwrap().id, "D2");
        let (a, s) = evaluate_boot(Some(&state("D1", 2, Some(5))), Some("D1"), 10);
        assert_eq!(a, BootAction::Ok);
        assert_eq!(s.unwrap().attempts, 0);
        let (a, s) = evaluate_boot(Some(&state("D1", 0, None)), Some("D1"), 10);
        assert_eq!(a, BootAction::Retry);
        assert_eq!(s.unwrap().attempts, 1);
        let (a, _) = evaluate_boot(Some(&state("D1", 3, None)), Some("D1"), 10);
        assert_eq!(a, BootAction::Rollback);
    }

    #[test]
    fn prepare_boot_retry_healthy_and_rollback() {
        let dir = tmp_dir("prepare");
        fs::create_dir_all(dir.join("versions").join("D100")).unwrap();
        fs::create_dir_all(dir.join("versions").join("D101")).unwrap();
        write_pointer(&dir, "D101").unwrap();
        // 第 1 次（无记录）→ ok attempts=0
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "ok");
        assert_eq!(read_boot(&dir).unwrap().attempts, 0);
        // 第 2、3、4 次 → retry attempts 1、2、3
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "retry");
        assert_eq!(read_boot(&dir).unwrap().attempts, 1);
        let _ = prepare_boot(&dir);
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "retry");
        assert_eq!(read_boot(&dir).unwrap().attempts, 3);
        // 第 5 次 → rollback 到 D100 并重置
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "rollback");
        assert_eq!(d.id.as_deref(), Some("D100"));
        assert_eq!(current_pointer_id(&dir).as_deref(), Some("D100"));
        let b = read_boot(&dir).unwrap();
        assert_eq!(b.id, "D100");
        assert_eq!(b.attempts, 0);
        // 健康后不再累计
        mark_healthy(&dir, "D100");
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "ok");
        assert_eq!(read_boot(&dir).unwrap().attempts, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_boot_without_previous_quarantines_pointer() {
        let dir = tmp_dir("badpointer");
        fs::create_dir_all(dir.join("versions").join("D101")).unwrap();
        write_pointer(&dir, "D101").unwrap();
        for _ in 0..4 {
            let _ = prepare_boot(&dir);
        }
        let d = prepare_boot(&dir);
        assert_eq!(d.action, "local");
        assert!(d.id.is_none());
        assert!(!dir.join("versions").join("current.json").exists());
        let bad = fs::read_dir(dir.join("versions"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("current.bad-"))
            .count();
        assert_eq!(bad, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefer_installed_kernel_seeds_and_switches() {
        let dir = tmp_dir("prefer");
        let exe = dir.join("resources").join("colanas-server.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"exe").unwrap();
        // 首装没有 pointer → 不切
        assert_eq!(prefer_installed_kernel(&dir, &exe, "1.15.0").unwrap(), None);
        // 有 pointer 但更旧 → 播种新版本并切指针
        fs::create_dir_all(dir.join("versions").join("D11400").join("kernel")).unwrap();
        write_pointer(&dir, "D11400").unwrap();
        let id = prefer_installed_kernel(&dir, &exe, "1.15.0").unwrap();
        assert_eq!(id.as_deref(), Some("D11500"));
        assert_eq!(current_pointer_id(&dir).as_deref(), Some("D11500"));
        assert!(
            dir.join("versions")
                .join("D11500")
                .join("kernel")
                .join("colanas-server.exe")
                .is_file()
        );
        assert!(
            dir.join("versions")
                .join("D11500")
                .join("version.json")
                .is_file()
        );
        // 同版本再次调用不再切
        assert_eq!(prefer_installed_kernel(&dir, &exe, "1.15.0").unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn seed_if_needed_creates_managed_version_dir() {
        let dir = tmp_dir("seed");
        let exe = dir
            .join("resources")
            .join("rust")
            .join("colanas-server.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"exe").unwrap();
        let id = seed_if_needed(&dir, &exe, "1.15.0").unwrap();
        assert_eq!(id.as_deref(), Some("D11500"));
        assert_eq!(current_pointer_id(&dir).as_deref(), Some("D11500"));
        let vdir = dir.join("versions").join("D11500");
        assert!(vdir.join("kernel").join("colanas-server.exe").is_file());
        assert!(vdir.join("version.json").is_file());
        assert!(read_boot(&dir).is_none());
        let decision = prepare_boot(&dir);
        assert_eq!(decision.action, "ok");
        assert_eq!(decision.id.as_deref(), Some("D11500"));
        let boot = read_boot(&dir).unwrap();
        assert_eq!(boot.id, "D11500");
        assert_eq!(boot.attempts, 0);
        assert!(version_dir_complete(&vdir));
        // 已有指针后再次播种不覆盖
        assert_eq!(seed_if_needed(&dir, &exe, "1.16.0").unwrap(), None);
        assert_eq!(current_pointer_id(&dir).as_deref(), Some("D11500"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incomplete_version_dir_is_not_complete() {
        let dir = tmp_dir("incomplete");
        let legacy = dir.join("versions").join("D11500");
        fs::create_dir_all(legacy.join("electron")).unwrap();
        fs::write(legacy.join("electron").join("kernel-host.js"), b"js").unwrap();
        assert!(!version_dir_complete(&legacy));
        fs::create_dir_all(legacy.join("kernel")).unwrap();
        fs::write(legacy.join("kernel").join("colanas-server.exe"), b"exe").unwrap();
        assert!(version_dir_complete(&legacy));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stable_kernel_path_is_reused_across_versions() {
        let dir = tmp_dir("stable-kernel");
        let v1 = dir
            .join("versions")
            .join("D20005")
            .join("kernel")
            .join("colanas-server.exe");
        fs::create_dir_all(v1.parent().unwrap()).unwrap();
        fs::write(&v1, b"kernel-v1").unwrap();
        let stable = materialize_stable_kernel(&dir, &v1).unwrap();
        assert_eq!(stable, dir.join("bin").join("colanas-server.exe"));
        assert_eq!(fs::read(&stable).unwrap(), b"kernel-v1");
        // 换版本目录后仍复用同一个稳定路径，但内容更新为新版内核
        let v2 = dir
            .join("versions")
            .join("D20006")
            .join("kernel")
            .join("colanas-server.exe");
        fs::create_dir_all(v2.parent().unwrap()).unwrap();
        fs::write(&v2, b"kernel-v2-new").unwrap();
        let stable2 = materialize_stable_kernel(&dir, &v2).unwrap();
        assert_eq!(stable2, stable);
        assert_eq!(fs::read(&stable2).unwrap(), b"kernel-v2-new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_current_and_newest() {
        let dir = tmp_dir("prune");
        for id in ["D100", "D101", "D102"] {
            fs::create_dir_all(dir.join("versions").join(id)).unwrap();
        }
        write_pointer(&dir, "D101").unwrap();
        let removed = prune_versions(&dir, 2);
        assert!(removed.contains(&"D100".to_string()));
        assert!(dir.join("versions").join("D101").exists());
        assert!(dir.join("versions").join("D102").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
