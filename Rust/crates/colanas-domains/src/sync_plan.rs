//! sync 域三向比对纯算法（逐语义对齐 `src/modules/sync/plan.ts`）。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value, json};

pub const MTIME_TOLERANCE_MS: f64 = 2000.0;

#[derive(Debug, Clone)]
pub struct SyncEntry {
    pub path: String,
    pub size: f64,
    pub mtime_ms: f64,
}

impl SyncEntry {
    pub fn to_json(&self) -> Value {
        json!({"path": self.path, "size": num_json(self.size), "mtimeMs": num_json(self.mtime_ms)})
    }
}

fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlanStats {
    pub upload: i64,
    pub download: i64,
    pub delete_local: i64,
    pub delete_remote: i64,
    pub conflict: i64,
    pub skip: i64,
    pub bytes: f64,
}

impl PlanStats {
    pub fn to_json(&self) -> Value {
        json!({
            "upload": self.upload,
            "download": self.download,
            "deleteLocal": self.delete_local,
            "deleteRemote": self.delete_remote,
            "conflict": self.conflict,
            "skip": self.skip,
            "bytes": num_json(self.bytes),
        })
    }
}

pub struct PlanOptions<'a> {
    pub conflict_strategy: &'a str,
    pub delete_extra: bool,
}

impl Default for PlanOptions<'_> {
    fn default() -> Self {
        Self {
            conflict_strategy: "manual",
            delete_extra: true,
        }
    }
}

pub struct PlanResult {
    pub actions: Vec<Value>,
    pub stats: PlanStats,
    pub compared: usize,
}

fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    s.trim_start_matches('/').trim_end_matches('/').to_string()
}

fn round_js(x: f64) -> f64 {
    // mtime 非负；.5 向 +∞（与 JS Math.round 一致）
    (x + 0.5).floor()
}

fn same_time(a: f64, b: f64) -> bool {
    (round_js(a) - round_js(b)).abs() <= MTIME_TOLERANCE_MS
}

fn same_file(a: &SyncEntry, b: &SyncEntry) -> bool {
    a.size == b.size && same_time(a.mtime_ms, b.mtime_ms)
}

fn index_of(list: &[SyncEntry]) -> HashMap<String, SyncEntry> {
    let mut m = HashMap::new();
    for e in list {
        m.insert(norm(&e.path), e.clone());
    }
    m
}

fn action_base(kind: &str, path: &str, reason: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("kind".into(), json!(kind));
    m.insert("path".into(), json!(path));
    m.insert("reason".into(), json!(reason));
    m
}

fn push_action(actions: &mut Vec<Value>, stats: &mut PlanStats, a: Map<String, Value>) {
    let kind = a
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let size = a.get("size").and_then(|v| v.as_f64());
    let remote_size = a.get("remoteSize").and_then(|v| v.as_f64());
    match kind.as_str() {
        "upload" => {
            stats.upload += 1;
            stats.bytes += size.unwrap_or(0.0);
        }
        "download" => {
            stats.download += 1;
            stats.bytes += remote_size.unwrap_or(0.0);
        }
        "deleteLocal" => stats.delete_local += 1,
        "deleteRemote" => stats.delete_remote += 1,
        "conflict" => stats.conflict += 1,
        "skip" => stats.skip += 1,
        _ => {}
    }
    actions.push(Value::Object(a));
}

fn resolve_conflict(
    strategy: &str,
    p: &str,
    l: &SyncEntry,
    r: &SyncEntry,
    reason: &str,
) -> Map<String, Value> {
    if strategy == "prefer_local" || strategy == "prefer_remote" {
        let to_local = strategy == "prefer_remote";
        if to_local {
            let mut a = action_base("download", p, &format!("{reason}:prefer_remote"));
            a.insert("remoteSize".into(), num_json(r.size));
            a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
            return a;
        }
        let mut a = action_base("upload", p, &format!("{reason}:prefer_local"));
        a.insert("size".into(), num_json(l.size));
        a.insert("mtimeMs".into(), num_json(l.mtime_ms));
        return a;
    }
    if strategy == "prefer_newer" {
        let lm = round_js(l.mtime_ms);
        let rm = round_js(r.mtime_ms);
        if lm > rm {
            let mut a = action_base("upload", p, &format!("{reason}:prefer_newer"));
            a.insert("size".into(), num_json(l.size));
            a.insert("mtimeMs".into(), num_json(l.mtime_ms));
            return a;
        }
        if rm > lm {
            let mut a = action_base("download", p, &format!("{reason}:prefer_newer"));
            a.insert("remoteSize".into(), num_json(r.size));
            a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
            return a;
        }
    }
    let mut a = action_base("conflict", p, reason);
    a.insert("size".into(), num_json(l.size));
    a.insert("mtimeMs".into(), num_json(l.mtime_ms));
    a.insert("remoteSize".into(), num_json(r.size));
    a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
    a
}

pub fn build_plan(
    local: &[SyncEntry],
    baseline: &[SyncEntry],
    remote: &[SyncEntry],
    mode: &str,
    options: &PlanOptions<'_>,
    in_local_scope: &dyn Fn(&str) -> bool,
    in_remote_scope: &dyn Fn(&str) -> bool,
) -> PlanResult {
    let lmap = index_of(local);
    let bmap = index_of(baseline);
    let rmap = index_of(remote);

    let mut paths: BTreeSet<String> = BTreeSet::new();
    paths.extend(lmap.keys().cloned());
    paths.extend(bmap.keys().cloned());
    paths.extend(rmap.keys().cloned());

    let mut actions: Vec<Value> = Vec::new();
    let mut stats = PlanStats::default();

    let push = |a: Map<String, Value>, actions: &mut Vec<Value>, stats: &mut PlanStats| {
        // 双端规则各管一边：要写远端（上传 / 删远端）的路径得远端放行，
        // 要写本地（下载 / 删本地）的路径得本地放行；被另一端排除的路径谁都不动。
        let kind = a
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let path = a
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let need_remote = kind == "upload" || kind == "deleteRemote";
        let need_local = kind == "download" || kind == "deleteLocal";
        if need_remote && !in_remote_scope(&path) {
            let s = action_base("skip", &path, "outOfRemoteScope");
            stats.skip += 1;
            actions.push(Value::Object(s));
            return;
        }
        if need_local && !in_local_scope(&path) {
            let s = action_base("skip", &path, "outOfLocalScope");
            stats.skip += 1;
            actions.push(Value::Object(s));
            return;
        }
        let mut a2 = a;
        // 保持字段顺序与 TS 一致（kind/path/reason 在前，其余按原序）
        let ordered = std::mem::take(&mut a2);
        push_action(actions, stats, ordered);
    };

    for p in &paths {
        let l = lmap.get(p);
        let b = bmap.get(p);
        let r = rmap.get(p);

        if let (Some(l), Some(r)) = (l, r) {
            if same_file(l, r) {
                let mut a = action_base("skip", p, "identical");
                a.insert("size".into(), num_json(l.size));
                a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                push(a, &mut actions, &mut stats);
                continue;
            }
            let local_changed = match b {
                Some(b) => !same_file(l, b),
                None => true,
            };
            let remote_changed = match b {
                Some(b) => !same_file(r, b),
                None => true,
            };
            if b.is_some() && !local_changed && remote_changed {
                let mut a = action_base("download", p, "remoteChanged");
                a.insert("remoteSize".into(), num_json(r.size));
                a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
                push(a, &mut actions, &mut stats);
                continue;
            }
            if b.is_some() && local_changed && !remote_changed {
                let mut a = action_base("upload", p, "localChanged");
                a.insert("size".into(), num_json(l.size));
                a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                push(a, &mut actions, &mut stats);
                continue;
            }
            if b.is_none() {
                if mode == "download_only" {
                    let mut a = action_base("download", p, "noBaseline");
                    a.insert("remoteSize".into(), num_json(r.size));
                    a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
                    push(a, &mut actions, &mut stats);
                } else if mode == "upload_only" {
                    let mut a = action_base("upload", p, "noBaseline");
                    a.insert("size".into(), num_json(l.size));
                    a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                    push(a, &mut actions, &mut stats);
                } else {
                    let a = resolve_conflict(options.conflict_strategy, p, l, r, "noBaseline");
                    push(a, &mut actions, &mut stats);
                }
                continue;
            }
            if mode == "download_only" {
                let mut a = action_base("download", p, "bothChanged");
                a.insert("remoteSize".into(), num_json(r.size));
                a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
                push(a, &mut actions, &mut stats);
            } else if mode == "upload_only" {
                let mut a = action_base("upload", p, "bothChanged");
                a.insert("size".into(), num_json(l.size));
                a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                push(a, &mut actions, &mut stats);
            } else {
                let a = resolve_conflict(options.conflict_strategy, p, l, r, "bothChanged");
                push(a, &mut actions, &mut stats);
            }
            continue;
        }

        if let (Some(l), None) = (l, r) {
            if b.is_some() {
                if mode == "upload_only" {
                    let mut a = action_base("upload", p, "remoteDeleted");
                    a.insert("size".into(), num_json(l.size));
                    a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                    push(a, &mut actions, &mut stats);
                } else if mode == "download_only" {
                    let mut a = action_base("skip", p, "remoteDeletedDownloadOnly");
                    a.insert("size".into(), num_json(l.size));
                    push(a, &mut actions, &mut stats);
                } else if options.delete_extra {
                    let mut a = action_base("deleteLocal", p, "remoteDeleted");
                    a.insert("size".into(), num_json(l.size));
                    push(a, &mut actions, &mut stats);
                } else {
                    let mut a = action_base("skip", p, "remoteDeletedKeep");
                    a.insert("size".into(), num_json(l.size));
                    push(a, &mut actions, &mut stats);
                }
                continue;
            }
            if mode == "download_only" {
                let mut a = action_base("skip", p, "localOnlyDownloadOnly");
                a.insert("size".into(), num_json(l.size));
                push(a, &mut actions, &mut stats);
            } else {
                let mut a = action_base("upload", p, "localNew");
                a.insert("size".into(), num_json(l.size));
                a.insert("mtimeMs".into(), num_json(l.mtime_ms));
                push(a, &mut actions, &mut stats);
            }
            continue;
        }

        if let (None, Some(r)) = (l, r) {
            if b.is_some() {
                if mode == "upload_only" {
                    let a = action_base("skip", p, "localDeletedUploadOnly");
                    push(a, &mut actions, &mut stats);
                } else if mode == "download_only" {
                    let a = action_base("skip", p, "localDeletedDownloadOnly");
                    push(a, &mut actions, &mut stats);
                } else if !options.delete_extra {
                    let a = action_base("skip", p, "localDeletedKeep");
                    push(a, &mut actions, &mut stats);
                } else {
                    let mut a = action_base("deleteRemote", p, "localDeleted");
                    a.insert("remoteSize".into(), num_json(r.size));
                    a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
                    push(a, &mut actions, &mut stats);
                }
                continue;
            }
            if mode == "upload_only" {
                let a = action_base("skip", p, "remoteOnlyUploadOnly");
                push(a, &mut actions, &mut stats);
            } else {
                let mut a = action_base("download", p, "remoteNew");
                a.insert("remoteSize".into(), num_json(r.size));
                a.insert("remoteMtimeMs".into(), num_json(r.mtime_ms));
                push(a, &mut actions, &mut stats);
            }
            continue;
        }

        // 仅基线有：两端都没了 ⇒ 从基线清理（客户端无需动作）
        let a = action_base("skip", p, "goneBothSides");
        push(a, &mut actions, &mut stats);
    }

    PlanResult {
        actions,
        stats,
        compared: paths.len(),
    }
}

// ---------------------------------------------------------------------------
// include / exclude 规则（对齐 compilePattern / inScope）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Tok {
    Literal(char),
    QMark,
    Star,
    StarStar,
    StarStarSlash,
}

fn is_rule_comment(rule: &str) -> bool {
    rule.trim().starts_with('#')
}

fn is_rule_negated(rule: &str) -> bool {
    rule.trim().starts_with('!')
}

fn compile_pattern(pattern: &str) -> Option<(Vec<Tok>, bool)> {
    let mut raw = pattern.trim().to_string();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    if raw.starts_with('!') {
        raw = raw[1..].trim().to_string();
    }
    if raw.starts_with("\\#") || raw.starts_with("\\!") {
        raw = raw[1..].to_string();
    }
    if raw.is_empty() {
        return None;
    }
    let anchored = raw.starts_with('/');
    let pat = norm(&raw);
    if pat.is_empty() {
        return None;
    }
    let chars: Vec<char> = pat.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '*' {
            if i + 1 < chars.len() && chars[i + 1] == '*' {
                i += 1;
                if i + 1 < chars.len() && chars[i + 1] == '/' {
                    toks.push(Tok::StarStarSlash);
                    i += 1;
                } else {
                    toks.push(Tok::StarStar);
                }
            } else {
                toks.push(Tok::Star);
            }
        } else if ch == '?' {
            toks.push(Tok::QMark);
        } else {
            toks.push(Tok::Literal(ch));
        }
        i += 1;
    }
    Some((toks, anchored))
}

struct GlobMatcher<'a> {
    toks: Vec<Tok>,
    s: Vec<char>,
    memo: HashMap<(usize, usize), bool>,
    _phantom: std::marker::PhantomData<&'a ()>,
}

impl GlobMatcher<'_> {
    fn rec(&mut self, pi: usize, si: usize) -> bool {
        if let Some(v) = self.memo.get(&(pi, si)) {
            return *v;
        }
        let res = if pi >= self.toks.len() {
            si == self.s.len() || self.s[si] == '/'
        } else {
            match &self.toks[pi] {
                Tok::Literal(c) => {
                    si < self.s.len() && self.s[si] == *c && self.rec(pi + 1, si + 1)
                }
                Tok::QMark => si < self.s.len() && self.s[si] != '/' && self.rec(pi + 1, si + 1),
                Tok::Star => {
                    let mut k = si;
                    let mut ok = self.rec(pi + 1, si);
                    while !ok && k < self.s.len() && self.s[k] != '/' {
                        k += 1;
                        ok = self.rec(pi + 1, k);
                    }
                    ok
                }
                Tok::StarStar => {
                    let mut ok = false;
                    for k in si..=self.s.len() {
                        if self.rec(pi + 1, k) {
                            ok = true;
                            break;
                        }
                    }
                    ok
                }
                Tok::StarStarSlash => {
                    let mut ok = self.rec(pi + 1, si);
                    if !ok {
                        let mut k = si;
                        while k < self.s.len() {
                            if self.s[k] == '/' && self.rec(pi + 1, k + 1) {
                                ok = true;
                                break;
                            }
                            k += 1;
                        }
                    }
                    ok
                }
            }
        };
        self.memo.insert((pi, si), res);
        res
    }
}

fn match_pattern_norm(rel_path: &str, pattern: &str) -> bool {
    let Some((toks, anchored)) = compile_pattern(pattern) else {
        return false;
    };
    let s: Vec<char> = norm(rel_path).chars().collect();
    let mut starts: Vec<usize> = vec![0];
    if !anchored {
        for (i, ch) in s.iter().enumerate() {
            if *ch == '/' {
                starts.push(i + 1);
            }
        }
    }
    for st in starts {
        let mut m = GlobMatcher {
            toks: toks.clone(),
            s: s.clone(),
            memo: HashMap::new(),
            _phantom: std::marker::PhantomData,
        };
        if m.rec(0, st) {
            return true;
        }
    }
    false
}

fn rule_winner(rel_path: &str, rules: &[String]) -> Option<String> {
    let p = norm(rel_path);
    let mut hit: Option<String> = None;
    for rule in rules {
        if is_rule_comment(rule) {
            continue;
        }
        if match_pattern_norm(&p, rule) {
            hit = Some(rule.trim().to_string());
        }
    }
    hit
}

fn exclude_rule_hit(rel_path: &str, exclude: &[String]) -> Option<String> {
    let hit = rule_winner(rel_path, exclude)?;
    if is_rule_negated(&hit) {
        return None;
    }
    Some(hit)
}

fn include_rule_hit(rel_path: &str, include: &[String]) -> Option<String> {
    let hit = rule_winner(rel_path, include)?;
    if is_rule_negated(&hit) {
        return None;
    }
    Some(hit)
}

pub fn in_scope(rel_path: &str, include: &[String], exclude: &[String]) -> bool {
    if exclude_rule_hit(rel_path, exclude).is_some() {
        return false;
    }
    if include.is_empty() {
        return true;
    }
    include_rule_hit(rel_path, include).is_some()
}

#[allow(dead_code)]
pub fn _debug_entries(entries: &[SyncEntry]) -> Vec<Value> {
    entries.iter().map(|e| e.to_json()).collect()
}

#[allow(dead_code)]
fn _keep_btreemap_used(_: &BTreeMap<String, SyncEntry>) {}
