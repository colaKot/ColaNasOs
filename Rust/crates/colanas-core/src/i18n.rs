//! i18n 键注册表（对齐 `kernel/i18n.ts`，单一真源 `contracts/locales.json`）。
//!
//! 只做键登记与语言清单：`register(namespace, keys)`、`has(namespace, key)`、
//! `allKeys()`、`localeCodes()`、`enabledCodes()`（`/ready.locales` 取 `enabledCodes().len()`）。

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocaleFiles {
    pub electron: String,
    pub flutter: String,
    pub harmony: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocaleEntry {
    pub code: String,
    pub native: String,
    pub enabled: bool,
    pub files: LocaleFiles,
}

pub struct I18nRegistry {
    locales: Vec<LocaleEntry>,
    by_namespace: Mutex<HashMap<String, HashSet<String>>>,
}

impl I18nRegistry {
    /// 对齐 `I18nRegistry.fromJSON`：必须是数组，否则报错 `locales.json must be an array`；
    /// `enabled` 缺省按 `true`；`files.electron` 缺省 `${code}.json`、`flutter`/`harmony` 缺省 ''。
    pub fn from_json(json: &Value) -> Result<Self, String> {
        let arr = json
            .as_array()
            .ok_or_else(|| "locales.json must be an array".to_string())?;
        let mut locales = Vec::with_capacity(arr.len());
        for item in arr {
            let code = crate::json_util::js_string(item.get("code"));
            let native = match item.get("native") {
                Some(v) if !v.is_null() => crate::json_util::js_string(Some(v)),
                _ => code.clone(),
            };
            let enabled = match item.get("enabled") {
                None | Some(Value::Null) => true,
                Some(v) => js_truthy(v),
            };
            let files = item.get("files");
            let file_str = |key: &str, default: &str| -> String {
                match files.and_then(|f| f.get(key)) {
                    None | Some(Value::Null) => default.to_string(),
                    Some(v) => crate::json_util::js_string(Some(v)),
                }
            };
            locales.push(LocaleEntry {
                native,
                enabled,
                files: LocaleFiles {
                    electron: file_str("electron", &format!("{code}.json")),
                    flutter: file_str("flutter", ""),
                    harmony: file_str("harmony", ""),
                },
                code,
            });
        }
        Ok(I18nRegistry {
            locales,
            by_namespace: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(&self, namespace: &str, keys: &[&str]) {
        let mut map = self.by_namespace.lock().unwrap_or_else(|e| e.into_inner());
        let set = map.entry(namespace.to_string()).or_default();
        for k in keys {
            set.insert((*k).to_string());
        }
    }

    pub fn has(&self, namespace: &str, key: &str) -> bool {
        self.by_namespace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(namespace)
            .map(|s| s.contains(key))
            .unwrap_or(false)
    }

    pub fn all_keys(&self) -> Vec<(String, String)> {
        let map = self.by_namespace.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (ns, keys) in map.iter() {
            for k in keys {
                out.push((ns.clone(), k.clone()));
            }
        }
        out
    }

    pub fn locale_codes(&self) -> Vec<String> {
        self.locales.iter().map(|l| l.code.clone()).collect()
    }

    pub fn enabled_codes(&self) -> Vec<String> {
        self.locales
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.code.clone())
            .collect()
    }
}

/// JS 真值判断（`Boolean(v)`）
fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 运行时契约文件定位（对齐 `kernel/contracts.ts:resolveContractFile` 的 4 级顺序）。
pub fn resolve_contract_file(name: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("COLANAS_CONTRACTS_DIR")
        && !dir.is_empty()
    {
        candidates.push(PathBuf::from(dir));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("contracts"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        // <exe dir>/../../contracts（对应 dist/kernel → 仓库根）
        if let Some(p) = dir.parent().and_then(|p| p.parent()) {
            candidates.push(p.join("contracts"));
        }
        // <exe dir>/../contracts（版本目录：versions/D<NNN>/kernel → 同级 contracts）
        if let Some(p) = dir.parent() {
            candidates.push(p.join("contracts"));
        }
    }
    for dir in candidates {
        let file = dir.join(name);
        if file.is_file() {
            return Some(file);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_contract_has_two_enabled_of_13() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../contracts/locales.json"
        );
        let raw = std::fs::read_to_string(path).expect("locales.json");
        let json: Value = serde_json::from_str(&raw).expect("json");
        let reg = I18nRegistry::from_json(&json).expect("registry");
        assert_eq!(reg.locale_codes().len(), 13);
        assert_eq!(
            reg.enabled_codes(),
            vec!["zh-CN".to_string(), "en-US".to_string()]
        );
        assert!(reg.enabled_codes().len() == 2);
    }

    #[test]
    fn non_array_is_rejected() {
        assert_eq!(
            I18nRegistry::from_json(&serde_json::json!({}))
                .err()
                .unwrap(),
            "locales.json must be an array"
        );
    }
}
