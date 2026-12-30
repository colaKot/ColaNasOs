//! Fastify/Ajv 风格的路由 schema 校验（querystring + body）。
//!
//! 对齐的规则（均来自 oracle 实测，见计划书 §13.66）：
//! - 校验发生在**鉴权之前**（Fastify preValidation 先于 preHandler）→ 错误不带 `statusCode` 与否
//!   由路由的 `response` schema 决定，见 `lib.rs` 中间件按 `RouteMeta::error_schemas` 裁剪
//! - Fastify 默认 ajv `coerceTypes`：数字 ↔ 字符串、`true/false` ↔ 布尔、单元素数组 ↔ 标量
//! - 只报第一个错误（ajv allErrors:false）；`Type.Union([Literal, Literal])` 例外——报
//!   `must be equal to constant, must be equal to constant, must match a schema in anyOf`
//! - 消息前缀：`{location}{instancePath} {ajvMessage}`（`body/path must NOT have fewer than 1 characters`）
//! - **校验会改写 body**（类型强制后的值回写进 handler 看到的 body，如 `path:123` → `"123"`）

use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use serde_json::{Map, Value, json};

use crate::state::BodyValue;

#[derive(Debug, Clone, Copy)]
pub enum Ty {
    Str {
        min: Option<usize>,
        max: Option<usize>,
    },
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Num {
        min: Option<f64>,
        max: Option<f64>,
    },
    Bool,
    /// Type.Union([Type.Literal(a), Type.Literal(b), ...])
    Enum(&'static [&'static str]),
    /// Type.String({ pattern })，目前只支持少数固定模式
    Pattern(&'static str),
    Arr {
        min_items: Option<usize>,
        max_items: Option<usize>,
        items: &'static Ty,
    },
    /// 嵌套对象（Type.Ref('SystemLlmPatch') 这类可选子对象）
    Obj(&'static Obj),
    /// Type.Union([T, Type.Null()])：null 直接通过，否则按内部类型校验
    Nullable(&'static Ty),
}

impl Ty {
    pub const fn str_plain() -> Ty {
        Ty::Str {
            min: None,
            max: None,
        }
    }
    pub const fn str_len(min: Option<usize>, max: Option<usize>) -> Ty {
        Ty::Str { min, max }
    }
    pub const fn int(min: Option<i64>, max: Option<i64>) -> Ty {
        Ty::Int { min, max }
    }
    pub const fn num(min: Option<f64>, max: Option<f64>) -> Ty {
        Ty::Num { min, max }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Obj {
    pub required: &'static [&'static str],
    pub props: &'static [(&'static str, Ty)],
}

pub struct Spec {
    pub query: Option<&'static Obj>,
    pub body: Option<&'static Obj>,
}

pub fn validation_error(message: String) -> ApiError {
    ApiError::fst("FST_ERR_VALIDATION", 400, message)
}

fn err_at(loc: &str, path: &str, msg: &str) -> String {
    format!("{loc}{path} {msg}")
}

fn fmt_bound(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// 校验并强制转换一个值；返回错误消息（不带 location/instancePath 前缀）。
fn check_value(loc: &str, path: &str, v: &mut Value, ty: &Ty) -> Result<(), String> {
    check_value_inner(loc, path, v, ty)
}

fn check_value_inner(loc: &str, path: &str, v: &mut Value, ty: &Ty) -> Result<(), String> {
    match ty {
        Ty::Nullable(inner) => {
            if v.is_null() {
                return Ok(());
            }
            check_value_inner(loc, path, v, inner)
        }
        Ty::Pattern(pat) => {
            let ok = match v {
                Value::String(s) => match *pat {
                    "^(auto|delta|full)$" => matches!(s.as_str(), "auto" | "delta" | "full"),
                    "^[a-zA-Z0-9_.-]{3,64}$" => {
                        (3..=64).contains(&s.len())
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == 95 || b == 46 || b == 45)
                    }
                    _ => true,
                },
                _ => false,
            };
            if !ok {
                return Err(err_at(loc, path, &format!("must match pattern \"{pat}\"")));
            }
            Ok(())
        }
        Ty::Str { min, max } => {
            if !v.is_string() {
                match v {
                    Value::Number(_) | Value::Bool(_) => {
                        let s = js_string(Some(v));
                        *v = Value::String(s);
                    }
                    Value::Array(arr) if arr.len() == 1 && arr[0].is_string() => {
                        *v = arr[0].clone();
                    }
                    _ => return Err(err_at(loc, path, "must be string")),
                }
            }
            let Some(s) = v.as_str() else {
                return Err(err_at(loc, path, "must be string"));
            };
            let len = s.chars().count();
            if let Some(m) = min
                && len < *m
            {
                return Err(err_at(
                    loc,
                    path,
                    &format!("must NOT have fewer than {m} characters"),
                ));
            }
            if let Some(m) = max
                && len > *m
            {
                return Err(err_at(
                    loc,
                    path,
                    &format!("must NOT have more than {m} characters"),
                ));
            }
            Ok(())
        }
        Ty::Int { min, max } => {
            // 强制转换：字符串 / 布尔 → 数字
            match &*v {
                Value::Number(n) => {
                    let f = n.as_f64().unwrap_or(f64::NAN);
                    if !f.is_finite() || f.fract() != 0.0 {
                        return Err(err_at(loc, path, "must be integer"));
                    }
                    if let Some(i) = n.as_i64() {
                        *v = json!(i);
                    } else {
                        *v = json!(f as i64);
                    }
                }
                Value::String(s) => {
                    let t = s.trim();
                    let f: f64 = if t.is_empty() {
                        0.0
                    } else {
                        match t.parse::<f64>() {
                            Ok(f) if f.is_finite() => f,
                            _ => return Err(err_at(loc, path, "must be integer")),
                        }
                    };
                    if f.fract() != 0.0 || f.abs() > 9_007_199_254_740_991.0 {
                        return Err(err_at(loc, path, "must be integer"));
                    }
                    *v = json!(f as i64);
                }
                Value::Bool(b) => {
                    *v = json!(if *b { 1 } else { 0 });
                }
                Value::Array(arr) if arr.len() == 1 => {
                    let mut inner = arr[0].clone();
                    check_value(loc, path, &mut inner, ty)?;
                    *v = inner;
                }
                _ => return Err(err_at(loc, path, "must be integer")),
            }
            let n = v.as_i64().unwrap_or(0);
            if let Some(m) = min
                && n < *m
            {
                return Err(err_at(loc, path, &format!("must be >= {m}")));
            }
            if let Some(m) = max
                && n > *m
            {
                return Err(err_at(loc, path, &format!("must be <= {m}")));
            }
            Ok(())
        }
        Ty::Num { min, max } => {
            let f = match &*v {
                Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                Value::String(s) => {
                    let t = s.trim();
                    let parsed = if t.is_empty() {
                        0.0
                    } else {
                        t.parse::<f64>().unwrap_or(f64::NAN)
                    };
                    if !parsed.is_finite() {
                        return Err(err_at(loc, path, "must be number"));
                    }
                    *v = json!(parsed);
                    parsed
                }
                Value::Bool(b) => {
                    let x = if *b { 1.0 } else { 0.0 };
                    *v = json!(x);
                    x
                }
                Value::Array(arr) if arr.len() == 1 => {
                    let mut inner = arr[0].clone();
                    check_value(loc, path, &mut inner, ty)?;
                    let f = inner.as_f64().unwrap_or(0.0);
                    *v = inner;
                    f
                }
                _ => return Err(err_at(loc, path, "must be number")),
            };
            if !f.is_finite() {
                return Err(err_at(loc, path, "must be number"));
            }
            if let Some(m) = min
                && f < *m
            {
                return Err(err_at(loc, path, &format!("must be >= {}", fmt_bound(*m))));
            }
            if let Some(m) = max
                && f > *m
            {
                return Err(err_at(loc, path, &format!("must be <= {}", fmt_bound(*m))));
            }
            Ok(())
        }
        Ty::Bool => {
            match &*v {
                Value::Bool(_) => {}
                Value::String(s) => match s.as_str() {
                    "true" | "1" => *v = json!(true),
                    "false" | "0" => *v = json!(false),
                    _ => return Err(err_at(loc, path, "must be boolean")),
                },
                Value::Number(n) => {
                    let f = n.as_f64().unwrap_or(f64::NAN);
                    if f == 1.0 {
                        *v = json!(true);
                    } else if f == 0.0 {
                        *v = json!(false);
                    } else {
                        return Err(err_at(loc, path, "must be boolean"));
                    }
                }
                _ => return Err(err_at(loc, path, "must be boolean")),
            }
            Ok(())
        }
        Ty::Enum(list) => {
            if let Some(s) = v.as_str()
                && list.contains(&s)
            {
                return Ok(());
            }
            let mut parts: Vec<String> = list
                .iter()
                .map(|_| err_at(loc, path, "must be equal to constant"))
                .collect();
            parts.push(err_at(loc, path, "must match a schema in anyOf"));
            Err(parts.join(", "))
        }
        Ty::Arr {
            min_items,
            max_items,
            items,
        } => {
            if !v.is_array() {
                // Fastify 默认 ajv coerceTypes:'array'：标量 → 单元素数组
                *v = Value::Array(vec![v.clone()]);
            }
            let arr = v.as_array_mut().expect("array");
            if let Some(m) = min_items
                && arr.len() < *m
            {
                return Err(err_at(
                    loc,
                    path,
                    &format!("must NOT have fewer than {m} items"),
                ));
            }
            if let Some(m) = max_items
                && arr.len() > *m
            {
                return Err(err_at(
                    loc,
                    path,
                    &format!("must NOT have more than {m} items"),
                ));
            }
            for (i, item) in arr.iter_mut().enumerate() {
                let ipath = format!("{path}/{i}");
                check_value(loc, &ipath, item, items)?;
            }
            Ok(())
        }
        Ty::Obj(schema) => {
            if !v.is_object() {
                return Err(err_at(loc, path, "must be object"));
            }
            let obj = v.as_object_mut().expect("object");
            for req in schema.required {
                if !obj.contains_key(*req) {
                    return Err(err_at(
                        loc,
                        path,
                        &format!("must have required property '{req}'"),
                    ));
                }
            }
            for (key, ty) in schema.props {
                if let Some(child) = obj.get_mut(*key) {
                    let cpath = format!("{path}/{key}");
                    check_value(loc, &cpath, child, ty)?;
                }
            }
            Ok(())
        }
    }
}

fn check_obj(loc: &str, value: Option<&Value>, schema: &Obj) -> Result<Value, String> {
    let Some(Value::Object(map)) = value else {
        return Err(err_at(loc, "", "must be object"));
    };
    let mut out: Map<String, Value> = map.clone();
    for req in schema.required {
        if !out.contains_key(*req) {
            return Err(err_at(
                loc,
                "",
                &format!("must have required property '{req}'"),
            ));
        }
    }
    for (key, ty) in schema.props {
        let Some(v) = out.get_mut(*key) else {
            continue;
        };
        let path = format!("/{key}");
        check_value(loc, &path, v, ty)?;
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// schema 表（与 `src/modules/files/schemas.ts` 一一对应）
// ---------------------------------------------------------------------------

const FILES_PATH_MIN1: Ty = Ty::str_len(Some(1), None);
const FILES_PATHS: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(500),
    items: &Ty::str_len(Some(1), None),
};
const OP_STATUS_VALUES: &[&str] = &["ok", "failed"];

const Q_LIST: Obj = Obj {
    required: &[],
    props: &[
        ("path", Ty::str_plain()),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_CHECK: Obj = Obj {
    required: &["path"],
    props: &[
        ("path", FILES_PATH_MIN1),
        ("size", Ty::int(Some(0), None)),
        ("hash", Ty::str_plain()),
    ],
};
const B_MERGE: Obj = Obj {
    required: &["path", "total"],
    props: &[
        ("path", FILES_PATH_MIN1),
        ("total", Ty::int(Some(0), None)),
        ("size", Ty::int(Some(0), None)),
        ("hash", Ty::str_plain()),
        ("mtimeMs", Ty::num(Some(0.0), None)),
    ],
};
const Q_DOWNLOAD: Obj = Obj {
    required: &["path"],
    props: &[("path", FILES_PATH_MIN1), ("inline", Ty::str_plain())],
};
const Q_THUMB: Obj = Obj {
    required: &["path"],
    props: &[
        ("path", FILES_PATH_MIN1),
        ("size", Ty::int(Some(32), Some(2048))),
        ("at", Ty::num(Some(0.0), Some(10800.0))),
    ],
};
const Q_SEARCH: Obj = Obj {
    required: &["q"],
    props: &[
        ("q", Ty::str_len(Some(1), Some(200))),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_OP_PATH: Obj = Obj {
    required: &["path"],
    props: &[("path", FILES_PATH_MIN1)],
};
const B_RENAME: Obj = Obj {
    required: &["path", "name"],
    props: &[
        ("path", FILES_PATH_MIN1),
        ("name", Ty::str_len(Some(1), Some(255))),
    ],
};
const B_MOVE: Obj = Obj {
    required: &["paths", "to"],
    props: &[
        ("paths", FILES_PATHS),
        ("to", Ty::str_plain()),
        ("copy", Ty::Bool),
    ],
};
const B_DELETE: Obj = Obj {
    required: &["paths"],
    props: &[("paths", FILES_PATHS), ("permanent", Ty::Bool)],
};
const B_TRASH_RESTORE: Obj = Obj {
    required: &["batch", "paths"],
    props: &[("batch", FILES_PATH_MIN1), ("paths", FILES_PATHS)],
};
const B_TRASH_EMPTY: Obj = Obj {
    required: &[],
    props: &[("batch", Ty::str_plain())],
};
const Q_OPLOGS: Obj = Obj {
    required: &[],
    props: &[
        ("uid", Ty::str_plain()),
        ("action", Ty::str_plain()),
        ("status", Ty::Enum(OP_STATUS_VALUES)),
        ("q", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), Some(1_000_000))),
    ],
};

// transfer 域（`src/modules/transfer/schemas.ts` + retention/prune 内联 schema）
const Q_TRANSFER_SESSIONS: Obj = Obj {
    required: &[],
    props: &[
        ("state", Ty::str_plain()),
        ("direction", Ty::str_plain()),
        ("owner", Ty::str_plain()),
        ("q", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), None)),
    ],
};
const B_TRANSFER_BEGIN: Obj = Obj {
    required: &["path"],
    props: &[
        ("id", Ty::str_plain()),
        ("direction", Ty::str_plain()),
        ("path", FILES_PATH_MIN1),
        ("size", Ty::int(Some(0), None)),
        ("totalChunks", Ty::int(Some(0), None)),
        ("origin", Ty::str_plain()),
        ("device", Ty::str_plain()),
    ],
};
const B_TRANSFER_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", FILES_PATH_MIN1)],
};
const B_TRANSFER_PRUNE: Obj = Obj {
    required: &[],
    props: &[("days", Ty::int(Some(0), Some(3650)))],
};
const B_TRANSFER_RETENTION: Obj = Obj {
    required: &["days"],
    props: &[("days", Ty::int(Some(0), Some(3650)))],
};

// system 域（`src/modules/system/index.ts` 内联 schema）
const Q_SYSTEM_PROCESSES: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(1000))),
        ("filter", Ty::str_len(None, Some(64))),
    ],
};
const EXEC_ARGS: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(16),
    items: &Ty::str_len(None, Some(256)),
};
const B_SYSTEM_EXEC: Obj = Obj {
    required: &["command"],
    props: &[
        ("command", Ty::str_len(Some(1), Some(64))),
        ("args", EXEC_ARGS),
        ("cwd", Ty::str_len(None, Some(512))),
    ],
};
const LLM_PATCH: Obj = Obj {
    required: &[],
    props: &[
        ("enabled", Ty::Bool),
        ("provider", Ty::str_len(None, Some(40))),
        ("baseUrl", Ty::str_len(None, Some(300))),
        ("model", Ty::str_len(None, Some(120))),
        ("apiKey", Ty::str_len(None, Some(400))),
        ("webSearch", Ty::Bool),
    ],
};
const B_SYSTEM_SETTINGS: Obj = Obj {
    required: &[],
    props: &[
        ("httpPort", Ty::int(Some(1), Some(65535))),
        ("httpsPort", Ty::int(Some(1), Some(65535))),
        ("httpsEnabled", Ty::Bool),
        ("apiConcurrency", Ty::int(Some(1), Some(8))),
        ("hostname", Ty::str_len(None, Some(10))),
        ("welcome", Ty::str_len(None, Some(100))),
        ("proxy", Ty::str_len(None, Some(200))),
        ("javFallback", Ty::Bool),
        ("llm", Ty::Obj(&LLM_PATCH)),
    ],
};
const LOG_LEVEL_VALUES: &[&str] = &["all", "warn", "error", "info"];
const Q_SYSTEM_LOGS: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), None)),
        ("lines", Ty::int(Some(1), Some(1000))),
        ("file", Ty::str_len(None, Some(64))),
        ("level", Ty::Enum(LOG_LEVEL_VALUES)),
    ],
};
const LOG_LEVEL_REPORT: &[&str] = &["error", "warn", "info"];
const B_SYSTEM_CLIENT_LOG: Obj = Obj {
    required: &["level", "message"],
    props: &[
        ("level", Ty::Enum(LOG_LEVEL_REPORT)),
        ("message", Ty::str_len(None, Some(2000))),
        ("route", Ty::str_len(None, Some(300))),
        ("detail", Ty::str_len(None, Some(4000))),
    ],
};
const B_SYSTEM_TLS_UPLOAD: Obj = Obj {
    required: &["cert", "key"],
    props: &[
        ("cert", Ty::str_len(Some(1), Some(200_000))),
        ("key", Ty::str_len(Some(1), Some(200_000))),
    ],
};
const UPDATE_MANIFEST_URLS: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(8),
    items: &Ty::str_len(None, Some(500)),
};
const B_UPDATE_CONFIG: Obj = Obj {
    required: &[],
    props: &[
        ("manifestUrls", UPDATE_MANIFEST_URLS),
        ("channel", Ty::str_len(None, Some(20))),
        ("autoCheck", Ty::Bool),
    ],
};
const UPDATE_CHECK_COMPONENT: &[&str] = &["server", "client_pc", "client_android"];
const UPDATE_CHECK_BUILD: &[&str] = &["phone", "tv", "photo"];
const UPDATE_CHECK_FORCE: &[&str] = &["1", "0"];
const Q_UPDATE_CHECK: Obj = Obj {
    required: &[],
    props: &[
        ("component", Ty::Enum(UPDATE_CHECK_COMPONENT)),
        ("current", Ty::str_len(None, Some(32))),
        ("currentCode", Ty::int(Some(0), None)),
        ("build", Ty::Enum(UPDATE_CHECK_BUILD)),
        ("force", Ty::Enum(UPDATE_CHECK_FORCE)),
    ],
};
const B_UPDATE_OFFLINE: Obj = Obj {
    required: &["name"],
    props: &[("name", Ty::str_len(None, Some(200)))],
};
const B_UPDATE_INSTALL: Obj = Obj {
    required: &[],
    props: &[
        ("force", Ty::Bool),
        ("mode", Ty::Pattern("^(auto|delta|full)$")),
    ],
};
const WEBHOOK_EVENTS_ITEMS: Ty = Ty::str_len(None, Some(64));
const B_WEBHOOK_CREATE: Obj = Obj {
    required: &["url", "events"],
    props: &[
        ("url", Ty::str_len(Some(8), Some(2048))),
        (
            "events",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(16),
                items: &WEBHOOK_EVENTS_ITEMS,
            },
        ),
        ("secret", Ty::str_len(Some(8), Some(128))),
    ],
};
const B_INTEGRATION_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const B_INTEGRATION_EMIT: Obj = Obj {
    required: &["event"],
    props: &[("event", Ty::str_len(Some(1), Some(64)))],
};
const Q_INTEGRATION_DELIVERIES: Obj = Obj {
    required: &[],
    props: &[("hookId", Ty::str_plain())],
};
const B_AI_ACCESS_INSTALL: Obj = Obj {
    required: &[],
    props: &[("token", Ty::str_plain()), ("baseUrl", Ty::str_plain())],
};
const B_AUTH_LOGIN: Obj = Obj {
    required: &["username", "password"],
    props: &[
        ("username", Ty::str_len(Some(1), Some(64))),
        ("password", Ty::str_len(Some(1), Some(256))),
        ("totp", Ty::str_len(Some(6), Some(6))),
    ],
};
const B_AUTH_DEVICE_CODE: Obj = Obj {
    required: &[],
    props: &[("deviceName", Ty::str_len(None, Some(64)))],
};
const Q_AUTH_DEVICE_STATUS: Obj = Obj {
    required: &["code"],
    props: &[("code", Ty::str_len(Some(6), Some(128)))],
};
const B_AUTH_DEVICE_APPROVE: Obj = Obj {
    required: &[],
    props: &[
        ("code", Ty::str_len(Some(6), Some(128))),
        ("userCode", Ty::str_len(Some(4), Some(12))),
    ],
};
const B_AUTH_DEVICE_CANCEL: Obj = Obj {
    required: &["code"],
    props: &[("code", Ty::str_len(Some(6), Some(128)))],
};
const B_AUTH_BOOTSTRAP: Obj = Obj {
    required: &["username", "password"],
    props: &[
        ("username", Ty::Pattern("^[a-zA-Z0-9_.-]{3,64}$")),
        ("password", Ty::str_len(Some(8), Some(256))),
    ],
};
const AUTH_SCOPES_ITEMS: Ty = Ty::str_len(None, Some(32));
const B_ACCOUNT_CREATE: Obj = Obj {
    required: &["username", "password"],
    props: &[
        ("username", Ty::str_len(Some(1), Some(64))),
        ("password", Ty::str_len(Some(1), Some(256))),
        (
            "scopes",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &AUTH_SCOPES_ITEMS,
            },
        ),
        ("phone", Ty::str_len(None, Some(32))),
        ("remark", Ty::str_len(None, Some(200))),
    ],
};
const B_ACCOUNT_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("username", Ty::str_len(Some(1), Some(64))),
        ("password", Ty::str_len(Some(1), Some(256))),
        (
            "scopes",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &AUTH_SCOPES_ITEMS,
            },
        ),
        ("phone", Ty::str_len(None, Some(32))),
        ("remark", Ty::str_len(None, Some(200))),
    ],
};
const Q_ACCOUNT_POLICY: Obj = Obj {
    required: &["uid"],
    props: &[("uid", Ty::str_len(Some(1), None))],
};
const B_ACCOUNT_DISABLE: Obj = Obj {
    required: &["id", "disabled"],
    props: &[("id", Ty::str_len(Some(1), None)), ("disabled", Ty::Bool)],
};
const B_ACCOUNT_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const Q_ACCOUNT_EVENTS: Obj = Obj {
    required: &[],
    props: &[
        ("uid", Ty::str_len(None, Some(64))),
        ("limit", Ty::str_len(None, Some(8))),
    ],
};
const TOKEN_SCOPES_ITEMS: Ty = Ty::str_len(None, Some(64));
const Q_ACCOUNT_TOKENS: Obj = Obj {
    required: &[],
    props: &[("uid", Ty::str_len(None, Some(64)))],
};
const B_TOKEN_CREATE: Obj = Obj {
    required: &["name", "scopes"],
    props: &[
        ("uid", Ty::str_len(None, Some(64))),
        ("name", Ty::str_len(Some(1), Some(64))),
        (
            "scopes",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(64),
                items: &TOKEN_SCOPES_ITEMS,
            },
        ),
        ("expiresInDays", Ty::int(Some(0), Some(3650))),
    ],
};
const B_TOKEN_REVOKE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("uid", Ty::str_len(None, Some(64))),
    ],
};
const B_ACCOUNT_TOTP_ENABLE: Obj = Obj {
    required: &["id", "code"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("code", Ty::str_len(Some(6), Some(6))),
    ],
};
const B_SECURITY_IP_RULE: Obj = Obj {
    required: &["rule"],
    props: &[("rule", Ty::str_len(Some(3), Some(64)))],
};
const B_SYSTEM_KILL: Obj = Obj {
    required: &["pid"],
    props: &[("pid", Ty::int(Some(1), None))],
};

// ==== sync 域（src/modules/sync/util.ts 内联 schema）====
const SYNC_MODE_VALUES: &[&str] = &["bidirectional", "download_only", "upload_only"];
const SYNC_POLICY_VALUES: &[&str] = &["overwrite", "skip", "rename"];
const SYNC_RESOLVE_VALUES: &[&str] = &["source", "target"];
const SYNC_UNIT_VALUES: &[&str] = &["KB", "MB", "GB"];
const SYNC_CONFLICT_VALUES: &[&str] = &["prefer_newer", "prefer_local", "prefer_remote", "manual"];
const SYNC_REPORT_STATUS_VALUES: &[&str] = &["done", "failed", "partial"];
const SYNC_TASK_STATUS_VALUES: &[&str] = &["idle", "running", "paused", "error"];
const SYNC_RULES_ARR: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(100),
    items: &Ty::str_len(None, Some(256)),
};
const SYNC_FILTER_CONFIG: Obj = Obj {
    required: &[],
    props: &[
        ("excludeSmallEnabled", Ty::Bool),
        ("excludeSmallSize", Ty::num(Some(0.0), Some(1048576.0))),
        ("excludeSmallUnit", Ty::Enum(SYNC_UNIT_VALUES)),
        ("excludeLargeEnabled", Ty::Bool),
        ("excludeLargeSize", Ty::num(Some(0.0), Some(1048576.0))),
        ("excludeLargeUnit", Ty::Enum(SYNC_UNIT_VALUES)),
        ("excludeHidden", Ty::Bool),
        ("excludeExtensionEnabled", Ty::Bool),
        (
            "excludeExtensions",
            Ty::Arr {
                min_items: None,
                max_items: Some(200),
                items: &Ty::str_len(None, Some(32)),
            },
        ),
    ],
};
const SYNC_VERSION_CONFIG: Obj = Obj {
    required: &[],
    props: &[
        ("enabled", Ty::Bool),
        ("keepCount", Ty::int(Some(1), Some(100))),
        ("keepDays", Ty::int(Some(0), Some(3650))),
        ("maxTotalMB", Ty::int(Some(0), Some(102400))),
    ],
};
const SYNC_TASK_CONFIG: Obj = Obj {
    required: &[],
    props: &[
        ("realtime", Ty::Bool),
        ("intervalMinutes", Ty::int(Some(0), Some(1440))),
        ("conflictStrategy", Ty::Enum(SYNC_CONFLICT_VALUES)),
        ("deleteExtra", Ty::Bool),
        ("versioning", Ty::Obj(&SYNC_VERSION_CONFIG)),
    ],
};
const B_SYNC_TASK_UPSERT: Obj = Obj {
    required: &["deviceId", "localDir", "remoteDir"],
    props: &[
        ("id", Ty::str_len(None, Some(64))),
        ("name", Ty::str_len(None, Some(32))),
        ("deviceId", Ty::str_len(Some(1), Some(128))),
        ("deviceName", Ty::str_len(None, Some(128))),
        ("mode", Ty::Enum(SYNC_MODE_VALUES)),
        ("localDir", Ty::str_len(Some(1), Some(1024))),
        ("remoteDir", Ty::str_len(Some(1), Some(1024))),
        ("include", SYNC_RULES_ARR),
        ("exclude", SYNC_RULES_ARR),
        ("includeRemote", SYNC_RULES_ARR),
        ("excludeRemote", SYNC_RULES_ARR),
        ("filterConfig", Ty::Obj(&SYNC_FILTER_CONFIG)),
        ("syncConfig", Ty::Obj(&SYNC_TASK_CONFIG)),
    ],
};
const SYNC_ENTRY_OBJ: Obj = Obj {
    required: &["path", "size", "mtimeMs"],
    props: &[
        ("path", Ty::str_len(Some(1), Some(1024))),
        ("size", Ty::int(Some(0), None)),
        ("mtimeMs", Ty::num(Some(0.0), None)),
    ],
};
const SYNC_ENTRY_ARR: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(500000),
    items: &Ty::Obj(&SYNC_ENTRY_OBJ),
};
const B_SYNC_PLAN: Obj = Obj {
    required: &["taskId", "local"],
    props: &[
        ("taskId", Ty::str_len(Some(1), None)),
        ("local", SYNC_ENTRY_ARR),
        ("baseline", SYNC_ENTRY_ARR),
    ],
};
const Q_SYNC_DIFF: Obj = Obj {
    required: &["source", "target"],
    props: &[("source", Ty::str_plain()), ("target", Ty::str_plain())],
};
const B_SYNC_RUN: Obj = Obj {
    required: &["source", "target"],
    props: &[
        ("source", Ty::str_len(Some(1), None)),
        ("target", Ty::str_len(Some(1), None)),
        ("policy", Ty::Enum(SYNC_POLICY_VALUES)),
    ],
};
const Q_SYNC_CONFLICTS: Obj = Obj {
    required: &[],
    props: &[("jobId", Ty::str_plain())],
};
const B_SYNC_RESOLVE: Obj = Obj {
    required: &["id", "action"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("action", Ty::Enum(SYNC_RESOLVE_VALUES)),
    ],
};
const B_SYNC_TASK_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const B_SYNC_PREVIEW: Obj = Obj {
    required: &["remoteDir"],
    props: &[
        ("remoteDir", Ty::str_len(Some(1), Some(1024))),
        ("include", SYNC_RULES_ARR),
        ("exclude", SYNC_RULES_ARR),
        ("filterConfig", Ty::Obj(&SYNC_FILTER_CONFIG)),
    ],
};
const SYNC_APPLIED_OBJ: Obj = Obj {
    required: &["path", "kind", "ok"],
    props: &[
        ("path", Ty::str_len(None, Some(1024))),
        ("kind", Ty::str_len(None, Some(32))),
        ("ok", Ty::Bool),
    ],
};
const B_SYNC_REPORT: Obj = Obj {
    required: &["taskId"],
    props: &[
        ("taskId", Ty::str_len(Some(1), None)),
        (
            "applied",
            Ty::Arr {
                min_items: None,
                max_items: Some(500000),
                items: &Ty::Obj(&SYNC_APPLIED_OBJ),
            },
        ),
        ("bytes", Ty::int(Some(0), None)),
        ("status", Ty::Enum(SYNC_REPORT_STATUS_VALUES)),
        ("error", Ty::str_len(None, Some(2000))),
    ],
};
const Q_SYNC_RUNS: Obj = Obj {
    required: &[],
    props: &[("taskId", Ty::str_plain()), ("limit", Ty::str_plain())],
};
const B_SYNC_DELETE_REMOTE: Obj = Obj {
    required: &["taskId", "paths"],
    props: &[
        ("taskId", Ty::str_len(Some(1), None)),
        (
            "paths",
            Ty::Arr {
                min_items: None,
                max_items: Some(10000),
                items: &Ty::str_len(Some(1), Some(1024)),
            },
        ),
    ],
};
const B_SYNC_MKDIR: Obj = Obj {
    required: &["taskId", "path"],
    props: &[
        ("taskId", Ty::str_len(Some(1), None)),
        ("path", Ty::str_len(Some(1), Some(1024))),
    ],
};
const B_SYNC_PROBE: Obj = Obj {
    required: &["remoteDir"],
    props: &[("remoteDir", Ty::str_len(Some(1), Some(1024)))],
};
const B_SYNC_STATUS: Obj = Obj {
    required: &["id", "status"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("status", Ty::Enum(SYNC_TASK_STATUS_VALUES)),
    ],
};
const B_SYNC_CLAIM_LEGACY: Obj = Obj {
    required: &["deviceId"],
    props: &[("deviceId", Ty::str_len(Some(1), Some(128)))],
};
const Q_SYNC_VERSIONS: Obj = Obj {
    required: &[],
    props: &[
        ("path", Ty::str_plain()),
        ("q", Ty::str_plain()),
        ("limit", Ty::str_plain()),
        ("cursor", Ty::str_plain()),
    ],
};
const B_SYNC_VERSION_RESTORE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("toPath", Ty::str_len(None, Some(1024))),
    ],
};
const B_SYNC_VERSION_DELETE: Obj = Obj {
    required: &["ids"],
    props: &[(
        "ids",
        Ty::Arr {
            min_items: None,
            max_items: Some(500),
            items: &Ty::str_len(Some(1), None),
        },
    )],
};
// ==== rss 域（src/modules/rss/index.ts 内联 schema）====
const RSS_ENTRY_ACTION_VALUES: &[&str] = &["confirm", "reject"];
const B_RSS_ADD_FEED: Obj = Obj {
    required: &[],
    props: &[
        ("url", Ty::str_len(None, Some(2048))),
        ("xml", Ty::str_len(None, Some(8388608))),
        ("title", Ty::str_len(None, Some(200))),
        ("savePath", Ty::str_len(None, Some(512))),
        ("immediate", Ty::Bool),
    ],
};
const B_RSS_REFRESH: Obj = Obj {
    required: &[],
    props: &[
        ("id", Ty::str_plain()),
        ("url", Ty::str_len(None, Some(2048))),
        ("xml", Ty::str_len(None, Some(8388608))),
    ],
};
const Q_RSS_ITEMS: Obj = Obj {
    required: &[],
    props: &[
        ("feedId", Ty::str_plain()),
        ("state", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(500))),
    ],
};
const B_RSS_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const B_RSS_ENTRY_ACTION: Obj = Obj {
    required: &["id", "action"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("action", Ty::Enum(RSS_ENTRY_ACTION_VALUES)),
    ],
};
const Q_RSS_DOWNLOADED: Obj = Obj {
    required: &[],
    props: &[
        ("keyword", Ty::str_plain()),
        ("feedId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), Some(1000000))),
    ],
};
const B_RSS_FEED_AUTO_DOWNLOAD: Obj = Obj {
    required: &["id", "enabled"],
    props: &[("id", Ty::str_len(Some(1), None)), ("enabled", Ty::Bool)],
};
const B_RSS_FEED_SETTINGS: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("autoDownload", Ty::Bool),
        ("immediate", Ty::Bool),
    ],
};
const B_RSS_RULE_UPSERT: Obj = Obj {
    required: &["feedId", "titleRegex"],
    props: &[
        ("id", Ty::str_plain()),
        ("feedId", Ty::str_len(Some(1), Some(64))),
        ("titleRegex", Ty::str_len(Some(1), Some(200))),
        ("enabled", Ty::Bool),
    ],
};
// ==== discover 域（src/modules/discover/*.ts 内联 schema）====
const B_DISCOVER_SCRAPE: Obj = Obj {
    required: &[],
    props: &[("libraryId", Ty::str_plain())],
};
const Q_DISCOVER_META: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(500))),
    ],
};
const B_DISCOVER_SETTINGS: Obj = Obj {
    required: &[],
    props: &[
        ("apiKey", Ty::str_len(None, Some(200))),
        ("baseUrl", Ty::str_len(None, Some(200))),
        ("language", Ty::str_len(None, Some(20))),
        ("imageBase", Ty::str_len(None, Some(200))),
        ("ratingProvider", Ty::str_len(None, Some(16))),
    ],
};
const Q_DISCOVER_CATALOG: Obj = Obj {
    required: &[],
    props: &[
        ("kind", Ty::str_plain()),
        ("media", Ty::str_plain()),
        ("page", Ty::int(Some(1), Some(50))),
        ("genre", Ty::str_len(None, Some(128))),
        ("year", Ty::int(Some(1900), Some(2100))),
        ("yearFrom", Ty::int(Some(1900), Some(2100))),
        ("yearTo", Ty::int(Some(1900), Some(2100))),
        ("language", Ty::str_len(None, Some(64))),
        ("sort", Ty::str_len(None, Some(40))),
        ("country", Ty::str_len(None, Some(8))),
        ("minVote", Ty::num(Some(0.0), Some(10.0))),
    ],
};
const Q_DISCOVER_SEARCH: Obj = Obj {
    required: &["q"],
    props: &[
        ("q", Ty::str_len(Some(1), Some(100))),
        ("media", Ty::str_plain()),
        ("page", Ty::int(Some(1), Some(50))),
    ],
};
const B_DISCOVER_FAVORITE: Obj = Obj {
    required: &["id", "mediaType", "favorite"],
    props: &[
        ("id", Ty::int(Some(1), None)),
        ("mediaType", Ty::str_len(None, Some(8))),
        ("favorite", Ty::Bool),
        ("state", Ty::str_plain()),
    ],
};
const Q_DISCOVER_FAVORITE_LIST: Obj = Obj {
    required: &[],
    props: &[("state", Ty::str_plain())],
};
const Q_DISCOVER_DETAIL: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::int(Some(1), None)), ("media", Ty::str_plain())],
};
const Q_DISCOVER_IMAGE: Obj = Obj {
    required: &["path"],
    props: &[
        ("path", Ty::str_len(Some(2), Some(200))),
        ("size", Ty::str_plain()),
    ],
};
const B_DISCOVER_DOUBAN_ENRICH: Obj = Obj {
    required: &["mediaIds"],
    props: &[
        (
            "mediaIds",
            Ty::Arr {
                min_items: None,
                max_items: Some(60),
                items: &Ty::int(None, None),
            },
        ),
        ("mediaType", Ty::str_len(None, Some(8))),
    ],
};
const B_DISCOVER_DOUBAN_CATALOG: Obj = Obj {
    required: &["code"],
    props: &[
        ("code", Ty::str_len(None, Some(32))),
        ("count", Ty::int(Some(1), Some(40))),
        ("fast", Ty::Bool),
    ],
};
const Q_DISCOVER_DOUBAN: Obj = Obj {
    required: &[],
    props: &[
        ("tag", Ty::str_len(None, Some(32))),
        ("limit", Ty::str_plain()),
    ],
};
const Q_DISCOVER_DOUBAN_RATING: Obj = Obj {
    required: &["title"],
    props: &[
        ("title", Ty::str_len(Some(1), Some(200))),
        ("year", Ty::str_len(None, Some(8))),
    ],
};
const B_DISCOVER_DOUBAN_TEST: Obj = Obj {
    required: &[],
    props: &[("cookie", Ty::str_len(None, Some(4096)))],
};
const B_DISCOVER_DOUBAN_COOKIE: Obj = Obj {
    required: &["cookie"],
    props: &[("cookie", Ty::str_len(None, Some(4096)))],
};
// ---- video 域（P3-T3a：合集 / 智能合集 / 筛选 / 搜索） ----
static VID_STR_1: Ty = Ty::Str {
    min: Some(1),
    max: None,
};
static VID_STR_MAX_500: Ty = Ty::Str {
    min: None,
    max: Some(500),
};

const B_VIDEO_COLLECTION_UPSERT: Obj = Obj {
    required: &["name"],
    props: &[
        (
            "id",
            Ty::Str {
                min: None,
                max: Some(64),
            },
        ),
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
        (
            "kind",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
        ("description", Ty::Nullable(&VID_STR_MAX_500)),
        ("coverItemId", Ty::Nullable(&VID_STR_1)),
        (
            "sortOrder",
            Ty::Int {
                min: Some(0),
                max: Some(99999),
            },
        ),
    ],
};
const Q_VIDEO_COLLECTION_ID: Obj = Obj {
    required: &["id"],
    props: &[(
        "id",
        Ty::Str {
            min: Some(1),
            max: None,
        },
    )],
};
const B_VIDEO_COLLECTION_ID: Obj = Obj {
    required: &["id"],
    props: &[(
        "id",
        Ty::Str {
            min: Some(1),
            max: None,
        },
    )],
};
const B_VIDEO_COLLECTION_MERGE: Obj = Obj {
    required: &["sourceId", "targetId"],
    props: &[
        (
            "sourceId",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "targetId",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
    ],
};
const B_VIDEO_COLLECTION_ITEMS: Obj = Obj {
    required: &["id", "itemIds"],
    props: &[
        (
            "id",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "itemIds",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &VID_STR_1,
            },
        ),
        ("action", Ty::Enum(&["add", "remove"])),
    ],
};
const Q_VIDEO_SMART_ALBUM_ITEMS: Obj = Obj {
    required: &["key"],
    props: &[
        (
            "key",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(200),
            },
        ),
    ],
};
const Q_VIDEO_FACETS: Obj = Obj {
    required: &[],
    props: &[(
        "libraryId",
        Ty::Str {
            min: None,
            max: None,
        },
    )],
};
const Q_VIDEO_SEARCH: Obj = Obj {
    required: &["q"],
    props: &[
        (
            "q",
            Ty::Str {
                min: Some(1),
                max: Some(100),
            },
        ),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(50),
            },
        ),
    ],
};

const VIDEO_SUBTITLE_PATCH: Obj = Obj {
    required: &[],
    props: &[
        ("preExtract", Ty::Bool),
        ("defaultLang", Ty::str_len(None, Some(20))),
        ("javUser", Ty::str_len(None, Some(100))),
        ("javPass", Ty::str_len(None, Some(200))),
        ("assrtToken", Ty::str_len(None, Some(200))),
        ("openSubtitlesKey", Ty::str_len(None, Some(200))),
        ("xunlei", Ty::Bool),
        ("dailyEnable", Ty::Bool),
        ("dailyHour", Ty::int(Some(0), Some(23))),
    ],
};

const VIDEO_TRANSCODE_PATCH: Obj = Obj {
    required: &[],
    props: &[
        ("hwaccel", Ty::str_len(None, None)),
        ("tempDir", Ty::str_len(None, Some(400))),
    ],
};

const VIDEO_TRICKPLAY_PATCH: Obj = Obj {
    required: &[],
    props: &[("enabled", Ty::Bool), ("hwaccel", Ty::Bool)],
};

const B_VIDEO_SETTINGS: Obj = Obj {
    required: &[],
    props: &[
        ("subtitle", Ty::Obj(&VIDEO_SUBTITLE_PATCH)),
        ("transcode", Ty::Obj(&VIDEO_TRANSCODE_PATCH)),
        ("trickplay", Ty::Obj(&VIDEO_TRICKPLAY_PATCH)),
    ],
};

const Q_VIDEO_IMAGE_FOLDER: Obj = Obj {
    required: &["libraryId"],
    props: &[
        ("libraryId", Ty::str_len(Some(1), None)),
        ("folderPath", Ty::str_len(None, Some(1024))),
    ],
};

const B_VIDEO_IMAGE_FOLDER_DELETE: Obj = Obj {
    required: &["libraryId", "path"],
    props: &[
        ("libraryId", Ty::str_len(None, None)),
        ("path", Ty::str_len(Some(1), None)),
    ],
};

const Q_VIDEO_BROWSE: Obj = Obj {
    required: &["libraryId"],
    props: &[
        ("libraryId", Ty::str_len(Some(1), None)),
        ("sourceId", Ty::str_len(None, Some(128))),
        ("path", Ty::str_len(None, Some(1024))),
    ],
};

const B_VIDEO_LIBRARY_REMOVE: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};

const B_VIDEO_SCAN_ENQUEUE: Obj = Obj {
    required: &[],
    props: &[("libraryId", Ty::str_len(Some(1), None))],
};

const Q_VIDEO_SCRAPE_PROGRESS: Obj = Obj {
    required: &[],
    props: &[(
        "days",
        Ty::Int {
            min: Some(1),
            max: Some(120),
        },
    )],
};

const B_VIDEO_DELETE_ITEMS: Obj = Obj {
    required: &["ids"],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &Ty::str_len(Some(1), None),
            },
        ),
        ("permanent", Ty::Bool),
    ],
};

const B_VIDEO_BROWSE_DELETE: Obj = Obj {
    required: &["libraryId", "path"],
    props: &[
        ("libraryId", Ty::str_len(Some(1), None)),
        ("sourceId", Ty::str_len(None, Some(128))),
        ("path", Ty::str_len(Some(1), Some(1024))),
        ("permanent", Ty::Bool),
    ],
};

const Q_VIDEO_ACTORS: Obj = Obj {
    required: &[],
    props: &[
        ("q", Ty::str_len(None, Some(80))),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(200),
            },
        ),
    ],
};

const B_VIDEO_TMDB_SETTINGS: Obj = Obj {
    required: &[],
    props: &[
        ("apiKey", Ty::str_len(None, Some(200))),
        ("language", Ty::str_len(None, Some(16))),
        ("writeSidecar", Ty::Bool),
        (
            "minScore",
            Ty::Num {
                min: Some(0.0),
                max: Some(20.0),
            },
        ),
    ],
};

const STR_MIN1: Ty = Ty::str_len(Some(1), None);
const TY_STR: Ty = Ty::str_len(None, None);
// TS 侧 ajv 会把 union(string min1, null) 里的空串强转为 null（Fastify 默认 coerce），
// 所以空串按合法放行；handler 再按 null 处理。
const ACTOR_COVER_ITEM_ID: Ty = Ty::Nullable(&TY_STR);

const B_VIDEO_ACTOR_FAVORITE: Obj = Obj {
    required: &["name", "favorite"],
    props: &[("name", STR_MIN1), ("favorite", Ty::Bool)],
};

const B_VIDEO_ACTOR_BLOCK: Obj = Obj {
    required: &["name", "blocked"],
    props: &[("name", STR_MIN1), ("blocked", Ty::Bool)],
};

const B_VIDEO_ACTOR_COVER: Obj = Obj {
    required: &["name", "itemId"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        ("itemId", ACTOR_COVER_ITEM_ID),
    ],
};

const Q_VIDEO_ACTOR_LIST: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", TY_STR),
        ("limit", TY_STR),
        ("resolution", TY_STR),
        ("jpTag", TY_STR),
        ("genre", TY_STR),
        ("sourceId", TY_STR),
        ("includeBlocked", TY_STR),
    ],
};

const Q_VIDEO_ACTOR_WORKS: Obj = Obj {
    required: &[],
    props: &[
        ("key", TY_STR),
        ("name", TY_STR),
        ("limit", TY_STR),
        ("libraryId", TY_STR),
        ("resolution", TY_STR),
        ("jpTag", TY_STR),
        ("genre", TY_STR),
        ("sourceId", TY_STR),
    ],
};

const B_VIDEO_AUTO_SUBTITLE: Obj = Obj {
    required: &["id", "enabled"],
    props: &[("id", STR_MIN1), ("enabled", Ty::Bool)],
};

const Q_VIDEO_DUPLICATES: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", TY_STR),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(500),
            },
        ),
        ("excludeActors", Ty::str_len(None, Some(2000))),
    ],
};

const CONN_VALUES: &[&str] = &["local", "smb"];

const S_VIDEO_SOURCE_INPUT: Obj = Obj {
    required: &[],
    props: &[
        ("connType", Ty::Enum(CONN_VALUES)),
        ("path", Ty::str_len(None, Some(1024))),
        ("host", Ty::str_len(None, Some(128))),
        ("share", Ty::str_len(None, Some(128))),
        ("subPath", Ty::str_len(None, Some(512))),
        ("username", Ty::str_len(None, Some(128))),
        ("password", Ty::str_len(None, Some(256))),
    ],
};

const B_VIDEO_LIBRARY_CREATE: Obj = Obj {
    required: &["name"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        ("path", Ty::str_len(Some(1), None)),
        ("connType", Ty::Enum(CONN_VALUES)),
        ("host", Ty::str_len(None, Some(128))),
        ("share", Ty::str_len(None, Some(128))),
        ("subPath", Ty::str_len(None, Some(512))),
        ("username", Ty::str_len(None, Some(128))),
        ("password", Ty::str_len(None, Some(256))),
        ("libType", TY_STR),
        (
            "sources",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(32),
                items: &Ty::Obj(&S_VIDEO_SOURCE_INPUT),
            },
        ),
    ],
};

const B_VIDEO_ID_BODY: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};

const B_VIDEO_SUBTITLE_TEST_SOURCES: Obj = Obj {
    required: &[],
    props: &[
        ("javUser", Ty::str_len(None, Some(100))),
        ("javPass", Ty::str_len(None, Some(200))),
        ("assrtToken", Ty::str_len(None, Some(200))),
        ("openSubtitlesKey", Ty::str_len(None, Some(200))),
    ],
};

const B_VIDEO_ACTOR_NAME: Obj = Obj {
    required: &["name"],
    props: &[("name", Ty::str_len(Some(1), Some(64)))],
};

const Q_VIDEO_ART: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("kind", Ty::Enum(&["poster", "fanart"])),
        ("size", Ty::int(Some(0), Some(2048))),
    ],
};

const B_VIDEO_TMDB_SEARCH: Obj = Obj {
    required: &["q"],
    props: &[
        ("q", Ty::str_len(Some(1), Some(200))),
        ("mediaType", Ty::Enum(&["movie", "tv"])),
        ("year", Ty::int(Some(1800), Some(2200))),
    ],
};

const B_VIDEO_TMDB_TEST: Obj = Obj {
    required: &[],
    props: &[("apiKey", Ty::str_len(None, Some(200)))],
};

const B_VIDEO_SCRAPE_BODY: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("mode", Ty::Enum(&["auto", "force"])),
        ("mediaType", Ty::Enum(&["movie", "tv"])),
        ("tmdbId", Ty::int(Some(1), None)),
        ("writeSidecar", Ty::Bool),
    ],
};

const B_VIDEO_SCRAPE_BATCH_BODY: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_len(None, None)),
        (
            "ids",
            Ty::Arr {
                min_items: None,
                max_items: Some(500),
                items: &Ty::str_len(Some(1), None),
            },
        ),
        ("scope", Ty::Enum(&["missing", "all"])),
        ("retryFailed", Ty::Bool),
        ("refreshNfo", Ty::Bool),
        ("mode", Ty::Enum(&["auto", "force"])),
        ("limit", Ty::int(Some(1), Some(5000))),
    ],
};

const B_VIDEO_JP_SOURCES_TEST_BODY: Obj = Obj {
    required: &[],
    props: &[("code", Ty::str_len(None, Some(40)))],
};

const B_VIDEO_SCAN_BODY: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_len(None, None)),
        ("limit", Ty::int(Some(1), Some(200000))),
        ("prune", Ty::Bool),
    ],
};

const B_VIDEO_JP_RANK: Obj = Obj {
    required: &[],
    props: &[("period", Ty::Enum(&["daily", "weekly", "monthly"]))],
};

const Q_VIDEO_ACTOR_AVATAR_QUERY: Obj = Obj {
    required: &[],
    props: &[("key", TY_STR), ("name", TY_STR)],
};

const B_VIDEO_SCRAPE_CLEANUP: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};

const B_VIDEO_MATCH_NFO: Obj = Obj {
    required: &["id", "match"],
    props: &[("id", Ty::str_len(Some(1), None)), ("match", Ty::Bool)],
};

const Q_VIDEO_SUBTITLE_QUERY: Obj = Obj {
    required: &["id", "name"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("name", Ty::str_len(Some(1), None)),
    ],
};

const B_VIDEO_SUBTITLE_FETCH_LIBRARY: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};

const Q_VIDEO_TRICKPLAY_QUERY: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None)), ("token", TY_STR)],
};

const Q_VIDEO_TRICKPLAY_SPRITE_QUERY: Obj = Obj {
    required: &["id", "n"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        (
            "n",
            Ty::Int {
                min: Some(0),
                max: Some(9999),
            },
        ),
        ("token", TY_STR),
    ],
};

const B_VIDEO_TRICKPLAY_RELOCATE: Obj = Obj {
    required: &["to"],
    props: &[("to", Ty::str_len(Some(1), Some(400)))],
};

const B_VIDEO_SOURCE_PROBE: Obj = Obj {
    required: &[],
    props: &[
        ("id", TY_STR),
        ("sourceId", TY_STR),
        ("host", Ty::str_len(None, Some(128))),
    ],
};

const B_VIDEO_ACTOR_REBUILD: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", TY_STR),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(200_000),
            },
        ),
    ],
};

const ACTOR_AVATAR_NAME: Ty = Ty::Nullable(&TY_STR);

const B_VIDEO_ACTOR_AVATARS: Obj = Obj {
    required: &["names"],
    props: &[
        (
            "names",
            Ty::Arr {
                min_items: None,
                max_items: Some(64),
                items: &ACTOR_AVATAR_NAME,
            },
        ),
        ("libraryId", TY_STR),
    ],
};

const B_VIDEO_LIBRARY_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", STR_MIN1),
        ("name", Ty::str_len(Some(1), Some(64))),
        ("libType", Ty::str_len(None, Some(16))),
        ("connType", Ty::Enum(CONN_VALUES)),
        ("path", Ty::str_len(Some(1), None)),
        ("host", Ty::str_len(None, Some(128))),
        ("share", Ty::str_len(None, Some(128))),
        ("subPath", Ty::str_len(None, Some(512))),
        ("username", Ty::str_len(None, Some(128))),
        ("password", Ty::str_len(None, Some(256))),
        (
            "sources",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(32),
                items: &Ty::Obj(&S_VIDEO_SOURCE_INPUT),
            },
        ),
    ],
};

const B_VIDEO_LIBRARY_FLAGS: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("showInHome", Ty::Bool),
        ("sortOrder", Ty::int(Some(0), Some(99999))),
        ("audioNormalize", Ty::Bool),
        ("scrapeEnabled", Ty::Bool),
        ("autoScrape", Ty::Bool),
        ("autoSubtitle", Ty::Bool),
    ],
};

const Q_VIDEO_HOME: Obj = Obj {
    required: &[],
    props: &[
        (
            "recommendLimit",
            Ty::Int {
                min: Some(1),
                max: Some(30),
            },
        ),
        (
            "recentPlayLimit",
            Ty::Int {
                min: Some(1),
                max: Some(50),
            },
        ),
        (
            "recentAddLimit",
            Ty::Int {
                min: Some(1),
                max: Some(50),
            },
        ),
    ],
};

const Q_VIDEO_LIST_COUNT: Obj = Obj {
    required: &[],
    props: &[
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "series",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "mediaType",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "folderPath",
            Ty::Str {
                min: None,
                max: Some(1024),
            },
        ),
        (
            "folderMode",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
        (
            "letter",
            Ty::Str {
                min: None,
                max: Some(2),
            },
        ),
    ],
};

const Q_VIDEO_LIST: Obj = Obj {
    required: &[],
    props: &[
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "mediaType",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "series",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "cursor",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(200),
            },
        ),
        (
            "sortBy",
            Ty::Str {
                min: None,
                max: Some(20),
            },
        ),
        (
            "sortOrder",
            Ty::Str {
                min: None,
                max: Some(8),
            },
        ),
        (
            "years",
            Ty::Str {
                min: None,
                max: Some(400),
            },
        ),
        (
            "genres",
            Ty::Str {
                min: None,
                max: Some(600),
            },
        ),
        (
            "regions",
            Ty::Str {
                min: None,
                max: Some(600),
            },
        ),
        (
            "actor",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "director",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "watched",
            Ty::Str {
                min: None,
                max: Some(8),
            },
        ),
        (
            "scraped",
            Ty::Str {
                min: None,
                max: Some(8),
            },
        ),
        (
            "flag",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
        (
            "folderPath",
            Ty::Str {
                min: None,
                max: Some(1024),
            },
        ),
        (
            "folderMode",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
        (
            "letter",
            Ty::Str {
                min: None,
                max: Some(2),
            },
        ),
        (
            "resolution",
            Ty::Str {
                min: None,
                max: Some(8),
            },
        ),
        (
            "jpTag",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
        (
            "sourceId",
            Ty::Str {
                min: None,
                max: Some(64),
            },
        ),
    ],
};
const Q_VIDEO_PROGRESS: Obj = Obj {
    required: &["id"],
    props: &[(
        "id",
        Ty::Str {
            min: Some(1),
            max: None,
        },
    )],
};
const B_VIDEO_PROGRESS: Obj = Obj {
    required: &["id", "percent"],
    props: &[
        (
            "id",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "position",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "percent",
            Ty::Int {
                min: Some(0),
                max: Some(100),
            },
        ),
        (
            "updatedAt",
            Ty::Int {
                min: Some(0),
                max: None,
            },
        ),
    ],
};
const Q_VIDEO_PROGRESS_LIST: Obj = Obj {
    required: &[],
    props: &[
        (
            "series",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        ("state", Ty::Enum(&["all", "finished", "unfinished"])),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(500),
            },
        ),
    ],
};
const B_VIDEO_PROGRESS_CLEAR: Obj = Obj {
    required: &[],
    props: &[
        ("onlyFinished", Ty::Bool),
        (
            "series",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
    ],
};
const Q_VIDEO_STATS: Obj = Obj {
    required: &[],
    props: &[(
        "libraryId",
        Ty::Str {
            min: None,
            max: None,
        },
    )],
};
const B_VIDEO_WATCH: Obj = Obj {
    required: &["ids", "watched"],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &VID_STR_1,
            },
        ),
        ("watched", Ty::Bool),
        ("expandSeries", Ty::Bool),
    ],
};
const B_VIDEO_FAVORITE: Obj = Obj {
    required: &["ids", "favorite"],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &VID_STR_1,
            },
        ),
        ("favorite", Ty::Bool),
    ],
};
const B_VIDEO_SERIES_FAVORITE: Obj = Obj {
    required: &["series", "favorite"],
    props: &[
        (
            "series",
            Ty::Str {
                min: Some(1),
                max: Some(300),
            },
        ),
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        ("favorite", Ty::Bool),
    ],
};

const Q_VIDEO_ID: Obj = Obj {
    required: &["id"],
    props: &[
        (
            "id",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "token",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
    ],
};
const Q_VIDEO_SERIES_ITEMS: Obj = Obj {
    required: &["name"],
    props: &[
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(2000),
            },
        ),
    ],
};
const Q_VIDEO_SERIES_LIST: Obj = Obj {
    required: &[],
    props: &[
        (
            "libraryId",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "cursor",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "limit",
            Ty::Int {
                min: Some(1),
                max: Some(200),
            },
        ),
        (
            "sortBy",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "sortOrder",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
        (
            "watched",
            Ty::Str {
                min: None,
                max: None,
            },
        ),
    ],
};

// ---- videoPlayer（PlayerSessionCreateBody / PlayerSessionQuery，对照 src/modules/videoPlayer/schemas.ts）----
const PLAYER_PRESET_VALUES: &[&str] = &[
    "original",
    "2160p_15m",
    "1440p_10m",
    "1440p_8m",
    "1440p_5m",
    "1440p_3m",
    "1080p_8m",
    "1080p_5m",
    "1080p_3m",
    "1080p_2m",
    "720p_3m",
    "720p_2m",
    "720p_1m",
    "480p_1m",
];
const PLAYER_CODEC_VALUES: &[&str] = &["h264", "h265", "av1"];
const B_PLAYER_SESSION_CREATE: Obj = Obj {
    required: &["id"],
    props: &[
        (
            "id",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        ("preset", Ty::Enum(PLAYER_PRESET_VALUES)),
        ("codec", Ty::Enum(PLAYER_CODEC_VALUES)),
        ("subtitle", Ty::str_plain()),
        ("audioNormalize", Ty::Bool),
        ("audioDownmix", Ty::Bool),
        ("audioIndex", Ty::int(Some(0), None)),
        ("toneMap", Ty::Bool),
        ("forceSdr", Ty::Bool),
        ("leadMinutes", Ty::int(None, Some(60))),
        ("startMs", Ty::int(Some(0), None)),
    ],
};
const Q_PLAYER_SESSION_GET: Obj = Obj {
    required: &["id"],
    props: &[
        (
            "id",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
        ("pos", Ty::num(Some(0.0), None)),
    ],
};

// ---------------------------------------------------------------- music（P3-T4b）
const MUSIC_SORT_LIST: &[&str] = &["title", "artist", "album", "created", "duration", "year"];
const MUSIC_ORDER: &[&str] = &["asc", "desc"];
const MUSIC_ALBUM_SORT: &[&str] = &["name", "tracks", "year"];
const MUSIC_ARTIST_SORT: &[&str] = &["name", "tracks"];
const MUSIC_TRACK_ID: Ty = Ty::Str {
    min: Some(1),
    max: None,
};
const MUSIC_TRACK_IDS_500: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(500),
    items: &MUSIC_TRACK_ID,
};
const MUSIC_TRACK_IDS_BOTH: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(500),
    items: &MUSIC_TRACK_ID,
};
const MUSIC_PATH_STR: Ty = Ty::Str {
    min: Some(1),
    max: Some(1024),
};
const MUSIC_COLLECTION_PATHS: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(200),
    items: &MUSIC_PATH_STR,
};

const B_MUSIC_LIBRARY_CREATE: Obj = Obj {
    required: &["name", "path"],
    props: &[
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
        (
            "path",
            Ty::Str {
                min: Some(1),
                max: None,
            },
        ),
    ],
};
const B_MUSIC_LIBRARY_REMOVE: Obj = Obj {
    required: &["id"],
    props: &[("id", MUSIC_TRACK_ID)],
};
const B_MUSIC_SCAN: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(20000))),
        ("prune", Ty::Bool),
    ],
};
const Q_MUSIC_LIST: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "artist",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "album",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "albumArtist",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        (
            "genre",
            Ty::Str {
                min: None,
                max: Some(100),
            },
        ),
        ("year", Ty::int(Some(0), Some(2200))),
        ("sort", Ty::Enum(MUSIC_SORT_LIST)),
        ("order", Ty::Enum(MUSIC_ORDER)),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_MUSIC_ALBUMS: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        ("sort", Ty::Enum(MUSIC_ALBUM_SORT)),
        ("limit", Ty::int(Some(1), Some(1000))),
    ],
};
const Q_MUSIC_ARTISTS: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        (
            "q",
            Ty::Str {
                min: None,
                max: Some(200),
            },
        ),
        ("sort", Ty::Enum(MUSIC_ARTIST_SORT)),
        ("limit", Ty::int(Some(1), Some(1000))),
    ],
};
const Q_MUSIC_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", MUSIC_TRACK_ID), ("token", Ty::str_plain())],
};
const Q_MUSIC_FOLDERS: Obj = Obj {
    required: &["libraryId"],
    props: &[
        ("libraryId", MUSIC_TRACK_ID),
        (
            "dir",
            Ty::Str {
                min: None,
                max: Some(1024),
            },
        ),
    ],
};
const Q_MUSIC_LYRICS: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", MUSIC_TRACK_ID),
        ("token", Ty::str_plain()),
        (
            "lang",
            Ty::Str {
                min: None,
                max: Some(20),
            },
        ),
    ],
};
const Q_MUSIC_STREAM_URL: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", MUSIC_TRACK_ID),
        ("token", Ty::str_plain()),
        (
            "format",
            Ty::Str {
                min: None,
                max: Some(16),
            },
        ),
    ],
};
const Q_MUSIC_PLAYLIST_ITEMS: Obj = Obj {
    required: &["playlistId"],
    props: &[
        ("playlistId", MUSIC_TRACK_ID),
        ("limit", Ty::int(Some(1), Some(500))),
    ],
};
const B_MUSIC_PLAYLIST_CREATE: Obj = Obj {
    required: &["name"],
    props: &[
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
        ("trackIds", MUSIC_TRACK_IDS_500),
    ],
};
const B_MUSIC_PLAYLIST_MEMBERS: Obj = Obj {
    required: &["playlistId", "trackIds"],
    props: &[
        ("playlistId", MUSIC_TRACK_ID),
        ("trackIds", MUSIC_TRACK_IDS_BOTH),
    ],
};
const B_MUSIC_PLAYLIST_RENAME: Obj = Obj {
    required: &["playlistId", "name"],
    props: &[
        ("playlistId", MUSIC_TRACK_ID),
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
    ],
};
const B_MUSIC_PLAYLIST_DELETE: Obj = Obj {
    required: &["playlistId"],
    props: &[("playlistId", MUSIC_TRACK_ID)],
};
const Q_MUSIC_AUTO_PLAYLIST: Obj = Obj {
    required: &["kind"],
    props: &[
        (
            "kind",
            Ty::Str {
                min: Some(1),
                max: Some(32),
            },
        ),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_MUSIC_COLLECTION_CREATE: Obj = Obj {
    required: &["name", "paths"],
    props: &[
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
        ("paths", MUSIC_COLLECTION_PATHS),
    ],
};
const B_MUSIC_COLLECTION_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", MUSIC_TRACK_ID),
        (
            "name",
            Ty::Str {
                min: Some(1),
                max: Some(64),
            },
        ),
        ("paths", MUSIC_COLLECTION_PATHS),
    ],
};
const Q_MUSIC_COLLECTION_ITEMS: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", MUSIC_TRACK_ID),
        ("limit", Ty::int(Some(1), Some(500))),
    ],
};
const B_MUSIC_FAVORITE: Obj = Obj {
    required: &["id", "favorite"],
    props: &[("id", MUSIC_TRACK_ID), ("favorite", Ty::Bool)],
};
const B_MUSIC_TRACK_REF: Obj = Obj {
    required: &["id"],
    props: &[("id", MUSIC_TRACK_ID)],
};
const Q_MUSIC_HISTORY: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(200)))],
};

// ==== pt 域（src/modules/pt/index.ts 内联 schema）====
const PT_LIMIT_RULE: Obj = Obj {
    required: &["id", "name", "downMB", "upMB", "preset"],
    props: &[
        ("id", Ty::str_plain()),
        ("name", Ty::str_plain()),
        ("downMB", Ty::num(None, None)),
        ("upMB", Ty::num(None, None)),
        ("preset", Ty::Bool),
    ],
};
const PT_DOWNLOAD_ACTION_ENUM: &[&str] = &["pause", "resume", "remove", "retry"];
const PT_TORRENT_ACTION_ENUM: &[&str] = &["pause", "resume", "remove", "verify"];
const PT_HASH_STR: Ty = Ty::Str {
    min: Some(1),
    max: Some(64),
};
const PT_HASH_LIST: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(200),
    items: &PT_HASH_STR,
};
const PT_SETTINGS_AUDIO_STR: Ty = Ty::Str {
    min: None,
    max: Some(16),
};
const PT_SETTINGS_AUDIO_LIST: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(20),
    items: &PT_SETTINGS_AUDIO_STR,
};
const PT_SETTINGS_KW_STR: Ty = Ty::Str {
    min: None,
    max: Some(64),
};
const PT_SETTINGS_KW_LIST: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(100),
    items: &PT_SETTINGS_KW_STR,
};
const PT_SETTINGS_SITE_STR: Ty = Ty::Str {
    min: None,
    max: Some(64),
};
const PT_SETTINGS_SITE_LIST: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(100),
    items: &PT_SETTINGS_SITE_STR,
};
const B_PT_SITE_UPSERT: Obj = Obj {
    required: &[],
    props: &[
        ("id", Ty::str_plain()),
        ("name", Ty::str_len(None, Some(64))),
        ("baseUrl", Ty::str_len(None, Some(256))),
        ("enabled", Ty::Bool),
        ("priority", Ty::int(Some(0), Some(9999))),
        ("timeoutMs", Ty::int(Some(1000), Some(60000))),
        ("cookie", Ty::str_len(None, Some(4096))),
        ("kind", Ty::str_len(None, Some(16))),
        ("apiKey", Ty::str_len(None, Some(256))),
        ("userAgent", Ty::str_len(None, Some(256))),
    ],
};
const B_PT_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const B_PT_SEARCH: Obj = Obj {
    required: &["title"],
    props: &[
        ("title", Ty::str_len(Some(1), None)),
        ("originalTitle", Ty::str_plain()),
        ("year", Ty::str_plain()),
        ("season", Ty::int(Some(0), Some(100))),
    ],
};
const B_PT_SUBSCRIPTION_UPSERT: Obj = Obj {
    required: &[],
    props: &[
        ("id", Ty::str_plain()),
        ("mediaId", Ty::int(Some(1), None)),
        ("mediaType", Ty::str_len(None, Some(8))),
        ("ruleId", Ty::str_len(None, Some(64))),
        ("libraryId", Ty::str_len(None, Some(64))),
        ("posterPath", Ty::str_len(None, Some(200))),
        ("mediaTitle", Ty::str_len(None, Some(200))),
        ("mediaYear", Ty::str_len(None, Some(8))),
        ("season", Ty::int(Some(0), Some(100))),
        ("quality", Ty::str_plain()),
        ("hdr", Ty::str_plain()),
        (
            "audioLangs",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        (
            "resolutionOrder",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        ("minSeeders", Ty::int(Some(0), None)),
        ("maxSizeBytes", Ty::int(Some(0), None)),
        (
            "excludedKeywords",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        ("enabled", Ty::Bool),
    ],
};
const B_PT_RULES_LIST: Obj = Obj {
    required: &[],
    props: &[],
};
const B_PT_RULE_ADD: Obj = Obj {
    required: &["name"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        ("enabled", Ty::Bool),
        ("priority", Ty::int(Some(0), Some(9999))),
        ("quality", Ty::str_len(None, Some(16))),
        ("hdr", Ty::str_len(None, Some(16))),
        (
            "resolutionOrder",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        (
            "audioLangs",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        ("minSeeders", Ty::int(Some(0), None)),
        ("maxSizeBytes", Ty::int(Some(0), None)),
        (
            "excludedKeywords",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
    ],
};
const B_PT_RULE_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("name", Ty::str_len(None, Some(64))),
        ("enabled", Ty::Bool),
        ("priority", Ty::int(Some(0), Some(9999))),
        ("quality", Ty::str_len(None, Some(16))),
        ("hdr", Ty::str_len(None, Some(16))),
        (
            "resolutionOrder",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        (
            "audioLangs",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
        ("minSeeders", Ty::int(Some(0), None)),
        ("maxSizeBytes", Ty::int(Some(0), None)),
        (
            "excludedKeywords",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &Ty::str_plain(),
            },
        ),
    ],
};
const B_PT_DOWNLOAD_ACTION: Obj = Obj {
    required: &["id", "action"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("action", Ty::Enum(PT_DOWNLOAD_ACTION_ENUM)),
    ],
};
const B_PT_TORRENT_ACTION: Obj = Obj {
    required: &["hashes", "action"],
    props: &[
        ("hashes", PT_HASH_LIST),
        ("action", Ty::Enum(PT_TORRENT_ACTION_ENUM)),
        ("deleteLocalData", Ty::Bool),
    ],
};
const B_PT_LIMIT_RULES_SET: Obj = Obj {
    required: &["items"],
    props: &[(
        "items",
        Ty::Arr {
            min_items: None,
            max_items: Some(20),
            items: &Ty::Obj(&PT_LIMIT_RULE),
        },
    )],
};
const B_PT_SPEED_LIMIT: Obj = Obj {
    required: &[],
    props: &[
        ("downMB", Ty::num(Some(0.0), Some(100000.0))),
        ("upMB", Ty::num(Some(0.0), Some(100000.0))),
    ],
};
const B_PT_DOWNLOAD_SETTINGS_SET: Obj = Obj {
    required: &[],
    props: &[
        ("movieLibraryId", Ty::str_len(None, Some(64))),
        ("tvLibraryId", Ty::str_len(None, Some(64))),
        ("siteIds", PT_SETTINGS_SITE_LIST),
        ("quality", Ty::str_len(None, Some(16))),
        ("hdr", Ty::str_len(None, Some(16))),
        ("audioLangs", PT_SETTINGS_AUDIO_LIST),
        ("maxSizeBytes", Ty::int(Some(0), None)),
        ("minSeeders", Ty::int(Some(0), Some(1000))),
        ("excludedKeywords", PT_SETTINGS_KW_LIST),
        ("scanIntervalMin", Ty::int(Some(5), Some(360))),
        ("autoDownload", Ty::Bool),
    ],
};
const B_PT_SETTINGS_SET: Obj = Obj {
    required: &["url"],
    props: &[
        ("url", Ty::str_len(None, Some(256))),
        ("username", Ty::str_len(None, Some(128))),
        ("password", Ty::str_len(None, Some(256))),
    ],
};
const B_PT_DOWNLOAD_PREVIEW: Obj = Obj {
    required: &[],
    props: &[
        ("keyword", Ty::str_len(None, Some(200))),
        ("title", Ty::str_len(None, Some(200))),
        ("originalTitle", Ty::str_len(None, Some(200))),
        ("year", Ty::str_len(None, Some(8))),
        ("season", Ty::int(Some(0), Some(100))),
        ("mediaId", Ty::int(Some(1), None)),
        ("mediaType", Ty::str_len(None, Some(8))),
    ],
};
const B_PT_DOWNLOAD_SUBMIT: Obj = Obj {
    required: &[],
    props: &[
        ("candidateId", Ty::int(Some(1), None)),
        ("rssEntryId", Ty::str_len(None, Some(200))),
        ("savePath", Ty::str_len(None, Some(500))),
        ("paused", Ty::Bool),
        ("season", Ty::int(Some(0), Some(100))),
    ],
};
const Q_PT_FAVORITES: Obj = Obj {
    required: &[],
    props: &[("state", Ty::str_len(None, Some(32)))],
};

// ---------------------------------------------------------------- blog / offline-download
const BL_STR1: Ty = Ty::Str {
    min: Some(1),
    max: None,
};

const O_BLOG_COUNTS: Obj = Obj {
    required: &[
        "domesticGeneral",
        "worldGeneral",
        "domesticTech",
        "worldTech",
        "domesticAi",
        "worldAi",
        "domesticFinance",
        "worldFinance",
    ],
    props: &[
        ("domesticGeneral", Ty::int(Some(0), Some(10))),
        ("worldGeneral", Ty::int(Some(0), Some(10))),
        ("domesticTech", Ty::int(Some(0), Some(10))),
        ("worldTech", Ty::int(Some(0), Some(10))),
        ("domesticAi", Ty::int(Some(0), Some(10))),
        ("worldAi", Ty::int(Some(0), Some(10))),
        ("domesticFinance", Ty::int(Some(0), Some(10))),
        ("worldFinance", Ty::int(Some(0), Some(10))),
    ],
};

const B_BLOG_SETTINGS: Obj = Obj {
    required: &[],
    props: &[
        ("voice", Ty::str_len(Some(1), Some(40))),
        ("speed", Ty::num(Some(0.5), Some(2.0))),
        ("counts", Ty::Obj(&O_BLOG_COUNTS)),
        ("planHour", Ty::int(Some(0), Some(23))),
        ("planMinute", Ty::int(Some(0), Some(59))),
        ("planEnabled", Ty::Bool),
        ("apiProvider", Ty::str_len(None, Some(40))),
        ("apiKey", Ty::str_len(None, Some(400))),
        ("apiBase", Ty::str_len(None, Some(300))),
        ("apiModel", Ty::str_len(None, Some(120))),
        ("llmEnabled", Ty::Bool),
        ("webSearch", Ty::Bool),
    ],
};
const B_BLOG_VOICE_UPLOAD: Obj = Obj {
    required: &["name", "data"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(40))),
        ("data", Ty::str_plain()),
    ],
};
const B_BLOG_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", BL_STR1)],
};
const Q_BLOG_ID: Obj = Obj {
    required: &["id"],
    props: &[("id", BL_STR1)],
};
const B_BLOG_PREVIEW: Obj = Obj {
    required: &[],
    props: &[("voice", Ty::str_len(None, Some(40)))],
};
const B_BLOG_GENERATE: Obj = Obj {
    required: &[],
    props: &[
        ("counts", Ty::Obj(&O_BLOG_COUNTS)),
        ("voice", Ty::str_len(None, Some(40))),
        ("speed", Ty::num(Some(0.5), Some(2.0))),
    ],
};
const B_BLOG_RESYNTH: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), Some(64)))],
};
const Q_BLOG_EPISODES: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), None)),
    ],
};
const Q_BLOG_VOICE: Obj = Obj {
    required: &["voice"],
    props: &[("voice", BL_STR1)],
};
const B_BLOG_LOCAL_SOURCE: Obj = Obj {
    required: &["path"],
    props: &[
        ("path", Ty::str_len(Some(1), Some(2000))),
        ("name", Ty::str_len(None, Some(120))),
    ],
};
const Q_BLOG_LOCAL_BROWSE: Obj = Obj {
    required: &["sourceId"],
    props: &[("sourceId", BL_STR1), ("path", Ty::str_plain())],
};
const Q_BLOG_LOCAL_PATH: Obj = Obj {
    required: &["path"],
    props: &[("path", BL_STR1), ("format", Ty::str_len(None, Some(16)))],
};
const TY_BLOG_PATH1: Ty = Ty::Str {
    min: Some(1),
    max: None,
};
const B_BLOG_LOCAL_DELETE: Obj = Obj {
    required: &["paths"],
    props: &[(
        "paths",
        Ty::Arr {
            min_items: Some(1),
            max_items: None,
            items: &TY_BLOG_PATH1,
        },
    )],
};
const B_BLOG_LOCAL_PROGRESS: Obj = Obj {
    required: &["path", "positionMs", "durationMs"],
    props: &[
        ("path", BL_STR1),
        ("positionMs", Ty::int(Some(0), None)),
        ("durationMs", Ty::int(Some(0), None)),
    ],
};
const B_BLOG_COLLECTION_CREATE: Obj = Obj {
    required: &["name"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(120))),
        ("description", Ty::str_len(None, Some(500))),
    ],
};
const B_BLOG_COLLECTION_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", BL_STR1),
        ("name", Ty::str_len(Some(1), Some(120))),
        ("description", Ty::str_len(None, Some(500))),
    ],
};
const B_BLOG_COLLECTION_ADD: Obj = Obj {
    required: &["id", "paths"],
    props: &[
        ("id", BL_STR1),
        (
            "paths",
            Ty::Arr {
                min_items: Some(1),
                max_items: None,
                items: &TY_BLOG_PATH1,
            },
        ),
    ],
};
const B_BLOG_COLLECTION_REMOVE_ITEM: Obj = Obj {
    required: &["id", "itemId"],
    props: &[("id", BL_STR1), ("itemId", BL_STR1)],
};
const B_BLOG_COLLECTION_REORDER: Obj = Obj {
    required: &["id", "itemIds"],
    props: &[
        ("id", BL_STR1),
        (
            "itemIds",
            Ty::Arr {
                min_items: None,
                max_items: None,
                items: &TY_BLOG_PATH1,
            },
        ),
    ],
};

const BL_OFFLINE_PRESETS: &[&str] = &[
    "original",
    "2160p_15m",
    "1440p_10m",
    "1440p_8m",
    "1440p_5m",
    "1440p_3m",
    "1080p_8m",
    "1080p_5m",
    "1080p_3m",
    "1080p_2m",
    "720p_3m",
    "720p_2m",
    "720p_1m",
    "480p_1m",
];
const BL_OFFLINE_CODECS: &[&str] = &["original", "h264", "h265", "av1"];
const BL_OFFLINE_QUALITY: &[&str] = &["saver", "standard", "high"];
const BL_OFFLINE_SUBTITLE: &[&str] = &["none", "embed", "external"];
const BL_OFFLINE_OPERATION: &[&str] = &["create", "replace"];

const B_OFF_QUOTE: Obj = Obj {
    required: &["itemId"],
    props: &[
        ("itemId", BL_STR1),
        ("preset", Ty::Enum(BL_OFFLINE_PRESETS)),
        ("codec", Ty::Enum(BL_OFFLINE_CODECS)),
        ("height", Ty::int(Some(0), Some(4320))),
        ("qualityMode", Ty::Enum(BL_OFFLINE_QUALITY)),
        ("videoKbps", Ty::int(Some(0), Some(200_000))),
        ("audioIndex", Ty::int(Some(0), None)),
        ("audioBitrateKbps", Ty::int(Some(32), Some(640))),
        ("subtitleMode", Ty::Enum(BL_OFFLINE_SUBTITLE)),
    ],
};
const B_OFF_CREATE: Obj = Obj {
    required: &["itemId", "preset"],
    props: &[
        ("itemId", BL_STR1),
        ("preset", Ty::Enum(BL_OFFLINE_PRESETS)),
        ("codec", Ty::Enum(BL_OFFLINE_CODECS)),
        ("height", Ty::int(Some(0), Some(4320))),
        ("qualityMode", Ty::Enum(BL_OFFLINE_QUALITY)),
        ("videoKbps", Ty::int(Some(0), Some(200_000))),
        ("audioIndex", Ty::int(Some(0), None)),
        ("audioBitrateKbps", Ty::int(Some(32), Some(640))),
        ("subtitleMode", Ty::Enum(BL_OFFLINE_SUBTITLE)),
        ("operation", Ty::Enum(BL_OFFLINE_OPERATION)),
        ("idempotencyKey", Ty::str_len(None, Some(1024))),
    ],
};
const Q_OFF_LIST: Obj = Obj {
    required: &[],
    props: &[
        ("itemId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(100))),
    ],
};
const B_OFF_CLEANUP: Obj = Obj {
    required: &[],
    props: &[
        ("olderThanDays", Ty::int(Some(0), Some(3650))),
        ("force", Ty::Bool),
    ],
};

// ---------------------------------------------------------------------------
// photo 域（P4-T1 核心）
// ---------------------------------------------------------------------------
const PHOTO_PLACE: Obj = Obj {
    required: &["latitude", "longitude"],
    props: &[
        ("latitude", Ty::num(Some(-90.0), Some(90.0))),
        ("longitude", Ty::num(Some(-180.0), Some(180.0))),
        ("radiusKm", Ty::num(Some(0.1), Some(500.0))),
    ],
};
const PHOTO_CONDITIONS: Obj = Obj {
    required: &[],
    props: &[
        ("scene", Ty::str_len(None, Some(64))),
        ("activity", Ty::str_len(None, Some(64))),
        ("faceClusterId", Ty::str_len(None, Some(64))),
        ("place", Ty::Obj(&PHOTO_PLACE)),
        ("from", Ty::int(Some(0), None)),
        ("to", Ty::int(Some(0), None)),
        ("favorite", Ty::Bool),
    ],
};
const PHOTO_ALBUM_RULE: Obj = Obj {
    required: &["kind"],
    props: &[
        ("kind", Ty::Enum(&["face", "scene", "activity", "date"])),
        ("value", Ty::str_len(None, Some(128))),
        ("from", Ty::int(None, None)),
        ("to", Ty::int(None, None)),
    ],
};
const PHOTO_ALBUM_RULES: Ty = Ty::Arr {
    min_items: None,
    max_items: Some(20),
    items: &Ty::Obj(&PHOTO_ALBUM_RULE),
};
const PHOTO_ID_MIN1: Ty = Ty::str_len(Some(1), None);
const PHOTO_IDS_MIN1_MAX500: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(500),
    items: &PHOTO_ID_MIN1,
};
const PHOTO_CLEANUP_APPLY_GROUP: Obj = Obj {
    required: &["keepId", "removeIds"],
    props: &[
        ("key", Ty::str_plain()),
        ("keepId", PHOTO_ID_MIN1),
        (
            "removeIds",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &PHOTO_ID_MIN1,
            },
        ),
    ],
};
const B_PHOTO_LIB_CREATE: Obj = Obj {
    required: &["name", "path"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        ("path", Ty::str_len(Some(1), None)),
    ],
};
const B_PHOTO_LIB_UPDATE: Obj = Obj {
    required: &["path"],
    props: &[("path", PHOTO_ID_MIN1)],
};
const B_PHOTO_LIB_REMOVE: Obj = Obj {
    required: &["id"],
    props: &[("id", PHOTO_ID_MIN1)],
};
const B_PHOTO_SCAN: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(60000))),
        ("prune", Ty::Bool),
        ("force", Ty::Bool),
    ],
};
const Q_PHOTO_FS_LIST: Obj = Obj {
    required: &[],
    props: &[("path", Ty::str_plain())],
};
const Q_PHOTO_TIMELINE: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("favorite", Ty::Bool),
        ("folder", Ty::str_plain()),
        ("order", Ty::Enum(&["asc", "desc"])),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_PHOTO_FAVORITE: Obj = Obj {
    required: &["ids", "favorite"],
    props: &[("ids", PHOTO_IDS_MIN1_MAX500), ("favorite", Ty::Bool)],
};
const Q_PHOTO_ITEM: Obj = Obj {
    required: &["id"],
    props: &[("id", PHOTO_ID_MIN1)],
};
const Q_PHOTO_SEARCH: Obj = Obj {
    required: &[],
    props: &[
        ("q", Ty::str_len(None, Some(200))),
        ("from", Ty::int(None, None)),
        ("to", Ty::int(None, None)),
        ("libraryId", Ty::str_plain()),
        ("folder", Ty::str_plain()),
        ("order", Ty::Enum(&["asc", "desc"])),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_HYBRID: Obj = Obj {
    required: &["q"],
    props: &[
        ("q", Ty::str_len(Some(1), Some(200))),
        ("offset", Ty::int(Some(0), None)),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_CALENDAR: Obj = Obj {
    required: &[],
    props: &[("year", Ty::int(Some(1970), Some(2200)))],
};
const Q_PHOTO_FOLDER: Obj = Obj {
    required: &[],
    props: &[("path", Ty::str_plain())],
};
const B_PHOTO_ALBUM_CREATE: Obj = Obj {
    required: &["name"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        (
            "itemIds",
            Ty::Arr {
                min_items: None,
                max_items: Some(500),
                items: &PHOTO_ID_MIN1,
            },
        ),
        ("coverItemId", Ty::Nullable(&PHOTO_ID_MIN1)),
        ("rules", PHOTO_ALBUM_RULES),
    ],
};
const B_PHOTO_ALBUM_UPDATE: Obj = Obj {
    required: &["albumId"],
    props: &[
        ("albumId", PHOTO_ID_MIN1),
        ("name", Ty::str_len(Some(1), Some(64))),
        (
            "description",
            Ty::Nullable(&Ty::Str {
                min: None,
                max: Some(500),
            }),
        ),
        ("coverItemId", Ty::Nullable(&PHOTO_ID_MIN1)),
        ("sortOrder", Ty::int(Some(0), Some(99999))),
        ("rules", PHOTO_ALBUM_RULES),
    ],
};
const B_PHOTO_ALBUM_MEMBERS: Obj = Obj {
    required: &["albumId", "itemIds"],
    props: &[
        ("albumId", PHOTO_ID_MIN1),
        ("itemIds", PHOTO_IDS_MIN1_MAX500),
    ],
};
const Q_PHOTO_ALBUM_ITEMS: Obj = Obj {
    required: &["albumId"],
    props: &[
        ("albumId", PHOTO_ID_MIN1),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_PHOTO_ALBUM_DELETE: Obj = Obj {
    required: &["albumId"],
    props: &[("albumId", PHOTO_ID_MIN1)],
};
const B_PHOTO_SMART_CREATE: Obj = Obj {
    required: &["name", "conditions"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(64))),
        ("conditions", Ty::Obj(&PHOTO_CONDITIONS)),
    ],
};
const B_PHOTO_SMART_UPDATE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", PHOTO_ID_MIN1),
        ("name", Ty::str_len(Some(1), Some(64))),
        ("conditions", Ty::Obj(&PHOTO_CONDITIONS)),
    ],
};
const B_PHOTO_SMART_DELETE: Obj = Obj {
    required: &["id"],
    props: &[("id", PHOTO_ID_MIN1)],
};
const Q_PHOTO_SMART_ITEMS: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", PHOTO_ID_MIN1),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_PHOTO_FILTER: Obj = Obj {
    required: &["conditions"],
    props: &[
        ("conditions", Ty::Obj(&PHOTO_CONDITIONS)),
        ("q", Ty::str_len(None, Some(100))),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("order", Ty::Enum(&["asc", "desc"])),
    ],
};
const B_PHOTO_DELETE: Obj = Obj {
    required: &["ids"],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &Ty::str_plain(),
            },
        ),
        ("toTrash", Ty::Bool),
    ],
};
const B_PHOTO_CLEANUP_PREVIEW: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(200))),
        ("similarity", Ty::num(Some(0.5), Some(0.999))),
        ("includeSimilar", Ty::Bool),
    ],
};
const B_PHOTO_CLEANUP_APPLY: Obj = Obj {
    required: &["kind", "groups"],
    props: &[
        ("kind", Ty::str_len(None, Some(32))),
        (
            "groups",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(200),
                items: &Ty::Obj(&PHOTO_CLEANUP_APPLY_GROUP),
            },
        ),
    ],
};
const B_PHOTO_CLEANUP_UNDO: Obj = Obj {
    required: &["batchId"],
    props: &[("batchId", PHOTO_ID_MIN1)],
};
const B_PHOTO_CLEANUP_MD5: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(5000)))],
};
const Q_PHOTO_TRASH: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(200))),
        ("cursor", Ty::str_plain()),
        ("batchId", Ty::str_plain()),
    ],
};
const B_PHOTO_TRASH_RESTORE: Obj = Obj {
    required: &[],
    props: &[("ids", PHOTO_IDS_MIN1_MAX500), ("batchId", PHOTO_ID_MIN1)],
};
const B_PHOTO_AI_ANALYZE: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("force", Ty::Bool),
        ("ocr", Ty::Bool),
        ("activity", Ty::Bool),
    ],
};
const B_PHOTO_AI_SCAN: Obj = Obj {
    required: &[],
    props: &[
        ("force", Ty::Bool),
        ("ocr", Ty::Bool),
        ("activity", Ty::Bool),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_PHOTO_AI_BATCH: Obj = Obj {
    required: &[],
    props: &[
        ("libraryId", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("force", Ty::Bool),
    ],
};
const Q_PHOTO_SEMANTIC: Obj = Obj {
    required: &["q"],
    props: &[("q", Ty::str_len(Some(1), Some(200)))],
};
const Q_PHOTO_ACTIVITY: Obj = Obj {
    required: &["label"],
    props: &[
        ("label", Ty::str_len(Some(1), None)),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_SCENE: Obj = Obj {
    required: &["label"],
    props: &[
        ("label", Ty::str_len(Some(1), None)),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_SCENE_TAG: Obj = Obj {
    required: &["label"],
    props: &[
        ("label", Ty::str_len(Some(1), None)),
        ("limit", Ty::int(Some(1), Some(500))),
        ("onlyConfident", Ty::Bool),
    ],
};
const Q_PHOTO_SCENE_TAGS_PHOTO: Obj = Obj {
    required: &["id"],
    props: &[("id", Ty::str_len(Some(1), None))],
};
const Q_PHOTO_SIMILAR: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", Ty::str_len(Some(1), None)),
        ("limit", Ty::int(Some(1), Some(100))),
        ("minScore", Ty::num(Some(0.0), Some(1.0))),
    ],
};

const B_PHOTO_SCAN_POLICY_SET: Obj = Obj {
    required: &[],
    props: &[
        ("autoWatch", Ty::Bool),
        ("verifyHours", Ty::int(Some(0), Some(168))),
        ("skipHidden", Ty::Bool),
    ],
};
const B_PHOTO_THUMBS_CACHE_SET: Obj = Obj {
    required: &[],
    props: &[
        ("dir", Ty::str_len(None, Some(512))),
        ("concurrency", Ty::int(Some(1), Some(16))),
        ("maxBytes", Ty::int(Some(0), None)),
    ],
};
const B_PHOTO_AI_CONFIG_SET: Obj = Obj {
    required: &[],
    props: &[
        ("faceEnabled", Ty::Bool),
        ("placeEnabled", Ty::Bool),
        ("activityEnabled", Ty::Bool),
        ("ocrEnabled", Ty::Bool),
        ("similarEnabled", Ty::Bool),
        ("petEnabled", Ty::Bool),
        ("faceMinShowCount", Ty::int(Some(0), Some(1000))),
        ("gpuPrefer", Ty::Bool),
        ("paused", Ty::Bool),
        ("matchSim", Ty::num(Some(0.3), Some(0.75))),
        ("minVotes", Ty::int(Some(1), Some(8))),
        ("threads", Ty::int(Some(1), Some(8))),
    ],
};
const B_PHOTO_AI_QUEUE_PAUSE: Obj = Obj {
    required: &["paused"],
    props: &[("paused", Ty::Bool)],
};
const B_PHOTO_AI_RESET: Obj = Obj {
    required: &["kind"],
    props: &[("kind", Ty::Enum(&["ocr", "place", "activity", "similar"]))],
};
const B_PHOTO_FACE_TUNING: Obj = Obj {
    required: &["matchSim", "minVotes", "threads"],
    props: &[
        ("matchSim", Ty::num(Some(0.3), Some(0.75))),
        ("minVotes", Ty::int(Some(1), Some(8))),
        ("threads", Ty::int(Some(1), Some(8))),
    ],
};
const B_PHOTO_FACE_RESCAN: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(2000)))],
};
const B_PHOTO_FACE_MERGE_SIMILAR: Obj = Obj {
    required: &[],
    props: &[("dryRun", Ty::Bool), ("rounds", Ty::int(Some(1), Some(5)))],
};

const BACKUP_CHECK_FILE: Obj = Obj {
    required: &["name", "size"],
    props: &[
        ("name", Ty::str_len(Some(1), Some(255))),
        ("size", Ty::int(Some(0), None)),
        (
            "md5",
            Ty::Nullable(&Ty::Str {
                min: None,
                max: Some(64),
            }),
        ),
    ],
};
const BACKUP_CHECK_FILE_TY: Ty = Ty::Obj(&BACKUP_CHECK_FILE);
const B_PHOTO_BACKUP_CHECK: Obj = Obj {
    required: &["files"],
    props: &[(
        "files",
        Ty::Arr {
            min_items: Some(1),
            max_items: Some(2000),
            items: &BACKUP_CHECK_FILE_TY,
        },
    )],
};
const BACKUP_CONTENT_ITEM: Obj = Obj {
    required: &["size"],
    props: &[
        ("size", Ty::int(Some(0), None)),
        (
            "md5",
            Ty::Nullable(&Ty::Str {
                min: None,
                max: Some(64),
            }),
        ),
    ],
};
const BACKUP_CONTENT_ITEM_TY: Ty = Ty::Obj(&BACKUP_CONTENT_ITEM);
const B_PHOTO_BACKUP_CHECK_CONTENT: Obj = Obj {
    required: &["items"],
    props: &[(
        "items",
        Ty::Arr {
            min_items: Some(1),
            max_items: Some(2000),
            items: &BACKUP_CONTENT_ITEM_TY,
        },
    )],
};
const B_PHOTO_BACKUP_COMMIT: Obj = Obj {
    required: &["total", "uploaded", "skipped", "bytes"],
    props: &[
        ("source", Ty::str_len(None, Some(64))),
        ("total", Ty::int(Some(0), None)),
        ("uploaded", Ty::int(Some(0), None)),
        ("skipped", Ty::int(Some(0), None)),
        ("bytes", Ty::int(Some(0), None)),
    ],
};

const Q_PHOTO_GEO_MISSING: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(200))),
        ("cursor", Ty::str_plain()),
    ],
};
const B_PHOTO_GEO_SET: Obj = Obj {
    required: &["ids", "latitude", "longitude"],
    props: &[
        ("ids", PHOTO_IDS_MIN1_MAX500),
        ("latitude", Ty::num(Some(-90.0), Some(90.0))),
        ("longitude", Ty::num(Some(-180.0), Some(180.0))),
    ],
};
const B_PHOTO_GEO_VISION_APPLY: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", PHOTO_ID_MIN1),
        ("latitude", Ty::num(None, None)),
        ("longitude", Ty::num(None, None)),
    ],
};
const B_PHOTO_GEO_VISION_REJECT: Obj = Obj {
    required: &["id"],
    props: &[("id", PHOTO_ID_MIN1)],
};
const Q_PHOTO_MAP_TILE: Obj = Obj {
    required: &["z", "x", "y"],
    props: &[
        ("z", Ty::int(Some(0), Some(19))),
        ("x", Ty::int(Some(0), None)),
        ("y", Ty::int(Some(0), None)),
        ("server", Ty::str_len(None, Some(64))),
    ],
};

const Q_PHOTO_MAP_BOUNDS: Obj = Obj {
    required: &["minLat", "minLng", "maxLat", "maxLng"],
    props: &[
        ("minLat", Ty::num(None, None)),
        ("minLng", Ty::num(None, None)),
        ("maxLat", Ty::num(None, None)),
        ("maxLng", Ty::num(None, None)),
        ("zoom", Ty::num(None, None)),
        ("limit", Ty::int(Some(1), Some(2000))),
        ("libraryId", Ty::str_plain()),
    ],
};
const Q_PHOTO_MAP_JOURNEY: Obj = Obj {
    required: &[],
    props: &[
        ("from", Ty::int(None, None)),
        ("to", Ty::int(None, None)),
        ("libraryId", Ty::str_plain()),
        ("gapHours", Ty::int(Some(1), Some(720))),
        ("maxPoints", Ty::int(Some(2), Some(5000))),
    ],
};
const Q_PHOTO_MAP_CELLS: Obj = Obj {
    required: &["keys", "precision"],
    props: &[
        ("keys", Ty::str_len(Some(1), None)),
        ("precision", Ty::int(Some(2), Some(7))),
        ("limit", Ty::int(Some(1), Some(500))),
        ("cursor", Ty::str_plain()),
    ],
};
const Q_PHOTO_MAP_PLACE: Obj = Obj {
    required: &["geohash"],
    props: &[
        ("geohash", Ty::str_len(Some(1), None)),
        ("lat", Ty::num(None, None)),
        ("lng", Ty::num(None, None)),
        ("locale", Ty::str_plain()),
    ],
};
const B_PHOTO_MAP_TILE_SERVER: Obj = Obj {
    required: &[],
    props: &[
        ("id", Ty::str_plain()),
        ("name", Ty::str_plain()),
        ("url", Ty::str_len(Some(1), None)),
        ("coordinate", Ty::str_plain()),
        ("maxLevel", Ty::int(Some(1), Some(22))),
    ],
};

const B_PHOTO_SEARCH_SUGGEST: Obj = Obj {
    required: &[],
    props: &[
        ("q", Ty::str_len(None, Some(128))),
        ("limit", Ty::str_plain()),
    ],
};
const Q_PHOTO_GROWTH_PERSON: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(50)))],
};
const Q_PHOTO_GROWTH_ITEMS: Obj = Obj {
    required: &["person"],
    props: &[
        ("person", Ty::str_len(Some(1), None)),
        ("order", Ty::str_plain()),
        ("granularity", Ty::str_plain()),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(100))),
    ],
};
const Q_PHOTO_GROWTH_STAGE_PHOTOS: Obj = Obj {
    required: &["stageId"],
    props: &[
        ("stageId", Ty::str_len(Some(1), None)),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_GROWTH_BATCH: Obj = Obj {
    required: &["stageIds"],
    props: &[
        ("stageIds", Ty::str_len(Some(1), Some(4000))),
        ("limit", Ty::int(Some(1), Some(12))),
    ],
};
const Q_PHOTO_GROWTH_CANDIDATES: Obj = Obj {
    required: &["stageId"],
    props: &[("stageId", Ty::str_len(Some(1), None))],
};
const B_PHOTO_GROWTH_REPIN: Obj = Obj {
    required: &["stageId", "assetId"],
    props: &[
        ("stageId", Ty::str_len(Some(1), None)),
        ("assetId", Ty::str_len(Some(1), None)),
    ],
};
const B_PHOTO_GROWTH_REBUILD: Obj = Obj {
    required: &["person"],
    props: &[
        ("person", Ty::str_len(Some(1), None)),
        ("granularity", Ty::str_plain()),
    ],
};
const B_PHOTO_MODEL_API_BODY: Obj = Obj {
    required: &[],
    props: &[
        ("baseUrl", Ty::str_len(None, Some(300))),
        ("model", Ty::str_len(None, Some(120))),
        ("apiKey", Ty::str_len(None, Some(400))),
        ("enabled", Ty::Bool),
    ],
};
const B_PHOTO_MODEL_API_TEST_BODY: Obj = Obj {
    required: &[],
    props: &[
        ("baseUrl", Ty::str_len(None, Some(300))),
        ("model", Ty::str_len(None, Some(120))),
        ("apiKey", Ty::str_len(None, Some(400))),
    ],
};
const B_PHOTO_ASK_BODY: Obj = Obj {
    required: &["question"],
    props: &[("question", Ty::str_len(Some(1), Some(400)))],
};
const B_PHOTO_SEARCH_HOT_BODY: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(20)))],
};
const Q_PHOTO_ON_THIS_DAY: Obj = Obj {
    required: &[],
    props: &[
        ("month", Ty::int(Some(1), Some(12))),
        ("day", Ty::int(Some(1), Some(31))),
        ("perYear", Ty::int(Some(1), Some(200))),
    ],
};
const Q_PHOTO_FACES_RELATIONS: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::str_plain()), ("offset", Ty::str_plain())],
};
const PHOTO_IDS_MIN1_MAX5000: Ty = Ty::Arr {
    min_items: Some(1),
    max_items: Some(5000),
    items: &PHOTO_ID_MIN1,
};
const B_PHOTO_TRASH_IDS: Obj = Obj {
    required: &["ids"],
    props: &[("ids", PHOTO_IDS_MIN1_MAX5000)],
};
const B_PHOTO_OPERATION_UNDO: Obj = Obj {
    required: &["id"],
    props: &[("id", PHOTO_ID_MIN1)],
};
const Q_PHOTO_OPERATION_RECENT: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::str_plain())],
};
const B_PHOTO_AI_RERUN: Obj = Obj {
    required: &["photoId"],
    props: &[
        ("photoId", PHOTO_ID_MIN1),
        ("face", Ty::Bool),
        ("place", Ty::Bool),
        ("ocr", Ty::Bool),
        ("activity", Ty::Bool),
    ],
};

// ---- P4-T4k: photo 人脸簇管理 15 路由 ----
const PHOTO_STR_MIN1: Ty = Ty::str_len(Some(1), None);
const Q_PHOTO_FACE_CLUSTERS: Obj = Obj {
    required: &[],
    props: &[
        ("minCount", Ty::int(Some(1), Some(1000))),
        ("limit", Ty::int(Some(1), Some(5000))),
        ("cursor", Ty::int(Some(0), None)),
        ("includeHidden", Ty::Bool),
        ("namedOnly", Ty::Bool),
    ],
};
const Q_PHOTO_FACES: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", PHOTO_STR_MIN1),
        ("limit", Ty::int(Some(1), Some(5000))),
        ("cursor", Ty::int(Some(0), None)),
        ("togetherWith", PHOTO_STR_MIN1),
    ],
};
const Q_PHOTO_FACE_IMAGE: Obj = Obj {
    required: &["id"],
    props: &[
        ("id", PHOTO_STR_MIN1),
        ("size", Ty::int(Some(48), Some(512))),
    ],
};
const B_PHOTO_FACE_BACKFILL: Obj = Obj {
    required: &[],
    props: &[
        ("limit", Ty::int(Some(1), Some(5000))),
        (
            "photoIds",
            Ty::Arr {
                min_items: None,
                max_items: Some(2000),
                items: &PHOTO_STR_MIN1,
            },
        ),
    ],
};
const B_PHOTO_FACE_DISSOLVE: Obj = Obj {
    required: &["clusterId"],
    props: &[("clusterId", PHOTO_STR_MIN1)],
};
const B_PHOTO_FACE_HIDE: Obj = Obj {
    required: &["ids"],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(200),
                items: &PHOTO_STR_MIN1,
            },
        ),
        ("hidden", Ty::Bool),
    ],
};
const B_PHOTO_FACE_SWEEP: Obj = Obj {
    required: &[],
    props: &[
        ("fragmentMax", Ty::int(Some(0), Some(20))),
        ("limit", Ty::int(Some(0), None)),
        ("onlyNamed", Ty::Bool),
        ("dryRun", Ty::Bool),
    ],
};
const B_PHOTO_FACE_NAME: Obj = Obj {
    required: &["clusterId", "name"],
    props: &[
        ("clusterId", PHOTO_STR_MIN1),
        ("name", Ty::str_len(None, Some(64))),
    ],
};
const B_PHOTO_FACE_MERGE: Obj = Obj {
    required: &["fromId", "toId"],
    props: &[("fromId", PHOTO_STR_MIN1), ("toId", PHOTO_STR_MIN1)],
};
const PHOTO_NULLABLE_STR_MIN1: Ty = Ty::Nullable(&PHOTO_STR_MIN1);
const B_PHOTO_FACE_MOVE: Obj = Obj {
    required: &["faceId"],
    props: &[
        ("faceId", PHOTO_STR_MIN1),
        ("toClusterId", PHOTO_NULLABLE_STR_MIN1),
    ],
};
const B_PHOTO_FACE_BATCH_MOVE: Obj = Obj {
    required: &["faceIds"],
    props: &[
        (
            "faceIds",
            Ty::Arr {
                min_items: Some(1),
                max_items: Some(500),
                items: &PHOTO_STR_MIN1,
            },
        ),
        ("toClusterId", PHOTO_NULLABLE_STR_MIN1),
    ],
};
const B_PHOTO_FACE_BATCH_REMOVE: Obj = Obj {
    required: &["faceIds"],
    props: &[(
        "faceIds",
        Ty::Arr {
            min_items: Some(1),
            max_items: Some(500),
            items: &PHOTO_STR_MIN1,
        },
    )],
};
const B_PHOTO_FACE_COVER: Obj = Obj {
    required: &["clusterId", "photoId"],
    props: &[("clusterId", PHOTO_STR_MIN1), ("photoId", PHOTO_STR_MIN1)],
};
const B_PHOTO_FACE_MERGE_CANDIDATES: Obj = Obj {
    required: &[],
    props: &[
        ("minSim", Ty::num(Some(0.3), Some(0.99))),
        ("minEvidence", Ty::int(Some(1), Some(50))),
        ("limit", Ty::int(Some(1), Some(200))),
    ],
};
const B_PHOTO_FACE_MERGE_UNDO: Obj = Obj {
    required: &[],
    props: &[
        (
            "ids",
            Ty::Arr {
                min_items: None,
                max_items: Some(100),
                items: &PHOTO_STR_MIN1,
            },
        ),
        ("limit", Ty::int(Some(1), Some(100))),
    ],
};

// ---- P4-T4l: photo 旅程回放 14 路由 ----
const Q_PHOTO_JOURNEY_TRIPS: Obj = Obj {
    required: &[],
    props: &[
        ("from", Ty::int(None, None)),
        ("to", Ty::int(None, None)),
        ("libraryId", Ty::str_plain()),
        ("minStops", Ty::int(Some(1), Some(50))),
        ("crossCity", Ty::Bool),
        ("sort", Ty::str_plain()),
        ("includeHidden", Ty::Bool),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(100))),
    ],
};
const Q_PHOTO_JOURNEY_FRAMES: Obj = Obj {
    required: &[],
    props: &[
        ("from", Ty::int(None, None)),
        ("to", Ty::int(None, None)),
        ("libraryId", Ty::str_plain()),
        ("cursor", Ty::str_plain()),
        ("limit", Ty::int(Some(1), Some(200))),
        ("stopId", Ty::str_plain()),
    ],
};
const B_PHOTO_JOURNEY_RENAME: Obj = Obj {
    required: &["title"],
    props: &[("title", Ty::str_len(Some(1), Some(60)))],
};
const B_PHOTO_JOURNEY_HIDE: Obj = Obj {
    required: &["hidden"],
    props: &[("hidden", Ty::Bool)],
};
const B_PHOTO_JOURNEY_MERGE: Obj = Obj {
    required: &["tripIds"],
    props: &[
        (
            "tripIds",
            Ty::Arr {
                min_items: Some(2),
                max_items: Some(8),
                items: &Ty::str_plain(),
            },
        ),
        ("title", Ty::str_len(None, Some(60))),
        ("force", Ty::Bool),
    ],
};
const B_PHOTO_JOURNEY_SPLIT: Obj = Obj {
    required: &["at"],
    props: &[("at", Ty::int(None, None))],
};
const B_PHOTO_JOURNEY_STOP_RENAME: Obj = Obj {
    required: &["name"],
    props: &[("name", Ty::str_len(Some(1), Some(40)))],
};
const B_PHOTO_JOURNEY_HOME: Obj = Obj {
    required: &["province", "city"],
    props: &[
        ("province", Ty::str_len(Some(1), Some(40))),
        ("city", Ty::str_len(Some(1), Some(40))),
        ("block", Ty::Bool),
    ],
};

// ---- P4-T4m: photo 记忆 10 路由 ----
const Q_PHOTO_DAY_FRAMES: Obj = Obj {
    required: &[],
    props: &[
        ("days", Ty::int(Some(1), Some(365))),
        ("locale", Ty::str_plain()),
    ],
};
const Q_PHOTO_CHAPTER: Obj = Obj {
    required: &[],
    props: &[
        ("year", Ty::int(Some(1900), Some(2200))),
        ("locale", Ty::str_plain()),
        ("limitDays", Ty::int(Some(1), Some(366))),
    ],
};
const Q_PHOTO_TICKETS: Obj = Obj {
    required: &[],
    props: &[("limit", Ty::int(Some(1), Some(500)))],
};
const Q_PHOTO_YEAR_REPORT: Obj = Obj {
    required: &[],
    props: &[
        ("year", Ty::int(Some(1900), Some(2200))),
        ("locale", Ty::str_plain()),
    ],
};
const Q_PHOTO_MEMORIES: Obj = Obj {
    required: &[],
    props: &[
        ("days", Ty::int(Some(1), Some(3650))),
        ("minPhotos", Ty::int(Some(1), Some(100))),
        ("limit", Ty::int(Some(1), Some(100))),
        ("offset", Ty::int(Some(0), None)),
    ],
};
const B_PHOTO_MEMORY_SAVE: Obj = Obj {
    required: &["date"],
    props: &[
        ("date", Ty::str_len(Some(8), Some(10))),
        ("note", Ty::str_len(None, Some(500))),
    ],
};
const B_PHOTO_MEMORY_TARGET: Obj = Obj {
    required: &["date"],
    props: &[("date", Ty::str_len(Some(8), Some(10)))],
};

fn spec_of(schema_id: &str) -> Option<Spec> {
    let (query, body): (Option<&'static Obj>, Option<&'static Obj>) = match schema_id {
        "music.library_create" => (None, Some(&B_MUSIC_LIBRARY_CREATE)),
        "music.library_remove" => (None, Some(&B_MUSIC_LIBRARY_REMOVE)),
        "music.scan" => (None, Some(&B_MUSIC_SCAN)),
        "music.list_query" => (Some(&Q_MUSIC_LIST), None),
        "music.albums_query" => (Some(&Q_MUSIC_ALBUMS), None),
        "music.artists_query" => (Some(&Q_MUSIC_ARTISTS), None),
        "music.id_query" => (Some(&Q_MUSIC_ID), None),
        "music.folders_query" => (Some(&Q_MUSIC_FOLDERS), None),
        "music.lyrics_query" => (Some(&Q_MUSIC_LYRICS), None),
        "music.stream_url_query" => (Some(&Q_MUSIC_STREAM_URL), None),
        "music.stream_query" => (Some(&Q_MUSIC_STREAM_URL), None),
        "music.playlist_items_query" => (Some(&Q_MUSIC_PLAYLIST_ITEMS), None),
        "music.playlist_create" => (None, Some(&B_MUSIC_PLAYLIST_CREATE)),
        "music.playlist_members" => (None, Some(&B_MUSIC_PLAYLIST_MEMBERS)),
        "music.playlist_rename" => (None, Some(&B_MUSIC_PLAYLIST_RENAME)),
        "music.playlist_delete" => (None, Some(&B_MUSIC_PLAYLIST_DELETE)),
        "music.auto_playlist_query" => (Some(&Q_MUSIC_AUTO_PLAYLIST), None),
        "music.collection_create" => (None, Some(&B_MUSIC_COLLECTION_CREATE)),
        "music.collection_update" => (None, Some(&B_MUSIC_COLLECTION_UPDATE)),
        "music.collection_items_query" => (Some(&Q_MUSIC_COLLECTION_ITEMS), None),
        "music.favorite" => (None, Some(&B_MUSIC_FAVORITE)),
        "music.track_ref" => (None, Some(&B_MUSIC_TRACK_REF)),
        "music.history_query" => (Some(&Q_MUSIC_HISTORY), None),
        "video.collection_upsert" => (None, Some(&B_VIDEO_COLLECTION_UPSERT)),
        "video.collection_id_body" => (None, Some(&B_VIDEO_COLLECTION_ID)),
        "video.collection_id_query" => (Some(&Q_VIDEO_COLLECTION_ID), None),
        "video.collection_merge" => (None, Some(&B_VIDEO_COLLECTION_MERGE)),
        "video.collection_items" => (None, Some(&B_VIDEO_COLLECTION_ITEMS)),
        "video.smart_album_items" => (Some(&Q_VIDEO_SMART_ALBUM_ITEMS), None),
        "video.facets" => (Some(&Q_VIDEO_FACETS), None),
        "video.search" => (Some(&Q_VIDEO_SEARCH), None),
        "video.list_query" => (Some(&Q_VIDEO_LIST), None),
        "video.list_count_query" => (Some(&Q_VIDEO_LIST_COUNT), None),
        "video.home_query" => (Some(&Q_VIDEO_HOME), None),
        "video.settings_body" => (None, Some(&B_VIDEO_SETTINGS)),
        "video.library_flags_body" => (None, Some(&B_VIDEO_LIBRARY_FLAGS)),
        "video.image_folder_query" => (Some(&Q_VIDEO_IMAGE_FOLDER), None),
        "video.image_folder_delete_body" => (None, Some(&B_VIDEO_IMAGE_FOLDER_DELETE)),
        "video.browse_query" => (Some(&Q_VIDEO_BROWSE), None),
        "video.library_remove_body" => (None, Some(&B_VIDEO_LIBRARY_REMOVE)),
        "video.scan_enqueue_body" => (None, Some(&B_VIDEO_SCAN_ENQUEUE)),
        "video.scrape_progress_query" => (Some(&Q_VIDEO_SCRAPE_PROGRESS), None),
        "video.delete_items_body" => (None, Some(&B_VIDEO_DELETE_ITEMS)),
        "video.browse_delete_body" => (None, Some(&B_VIDEO_BROWSE_DELETE)),
        "video.actors_query" => (Some(&Q_VIDEO_ACTORS), None),
        "video.tmdb_settings_body" => (None, Some(&B_VIDEO_TMDB_SETTINGS)),
        "video.actor_favorite_body" => (None, Some(&B_VIDEO_ACTOR_FAVORITE)),
        "video.actor_block_body" => (None, Some(&B_VIDEO_ACTOR_BLOCK)),
        "video.actor_cover_body" => (None, Some(&B_VIDEO_ACTOR_COVER)),
        "video.actor_list_query" => (Some(&Q_VIDEO_ACTOR_LIST), None),
        "video.actor_works_query" => (Some(&Q_VIDEO_ACTOR_WORKS), None),
        "video.auto_subtitle_body" => (None, Some(&B_VIDEO_AUTO_SUBTITLE)),
        "video.duplicates_query" => (Some(&Q_VIDEO_DUPLICATES), None),
        "video.library_create_body" => (None, Some(&B_VIDEO_LIBRARY_CREATE)),
        "video.library_update_body" => (None, Some(&B_VIDEO_LIBRARY_UPDATE)),
        "video.actor_rebuild_body" => (None, Some(&B_VIDEO_ACTOR_REBUILD)),
        "video.actor_avatars_body" => (None, Some(&B_VIDEO_ACTOR_AVATARS)),
        "video.source_probe_body" => (None, Some(&B_VIDEO_SOURCE_PROBE)),
        "video.trickplay_query" => (Some(&Q_VIDEO_TRICKPLAY_QUERY), None),
        "video.trickplay_sprite_query" => (Some(&Q_VIDEO_TRICKPLAY_SPRITE_QUERY), None),
        "video.trickplay_relocate_body" => (None, Some(&B_VIDEO_TRICKPLAY_RELOCATE)),
        "video.subtitle_query" => (Some(&Q_VIDEO_SUBTITLE_QUERY), None),
        "video.subtitle_fetch_library_body" => (None, Some(&B_VIDEO_SUBTITLE_FETCH_LIBRARY)),
        "video.actor_avatar_query" => (Some(&Q_VIDEO_ACTOR_AVATAR_QUERY), None),
        "video.scrape_cleanup_body" => (None, Some(&B_VIDEO_SCRAPE_CLEANUP)),
        "video.match_nfo_body" => (None, Some(&B_VIDEO_MATCH_NFO)),
        "video.jp_rank_body" => (None, Some(&B_VIDEO_JP_RANK)),
        "video.tmdb_search_body" => (None, Some(&B_VIDEO_TMDB_SEARCH)),
        "video.tmdb_test_body" => (None, Some(&B_VIDEO_TMDB_TEST)),
        "video.scrape_body" => (None, Some(&B_VIDEO_SCRAPE_BODY)),
        "video.scrape_batch_body" => (None, Some(&B_VIDEO_SCRAPE_BATCH_BODY)),
        "video.jp_sources_test_body" => (None, Some(&B_VIDEO_JP_SOURCES_TEST_BODY)),
        "video.scan_body" => (None, Some(&B_VIDEO_SCAN_BODY)),
        "video.art_query" => (Some(&Q_VIDEO_ART), None),
        "video.actor_name_body" => (None, Some(&B_VIDEO_ACTOR_NAME)),
        "video.subtitle_test_sources_body" => (None, Some(&B_VIDEO_SUBTITLE_TEST_SOURCES)),
        "video.id_body" => (None, Some(&B_VIDEO_ID_BODY)),
        "video.progress_query" => (Some(&Q_VIDEO_PROGRESS), None),
        "video.progress_body" => (None, Some(&B_VIDEO_PROGRESS)),
        "video.progress_list_query" => (Some(&Q_VIDEO_PROGRESS_LIST), None),
        "video.progress_clear_body" => (None, Some(&B_VIDEO_PROGRESS_CLEAR)),
        "video.stats_query" => (Some(&Q_VIDEO_STATS), None),
        "video.watch_body" => (None, Some(&B_VIDEO_WATCH)),
        "video.favorite_body" => (None, Some(&B_VIDEO_FAVORITE)),
        "video.series_favorite_body" => (None, Some(&B_VIDEO_SERIES_FAVORITE)),
        "video.id_query" => (Some(&Q_VIDEO_ID), None),
        "video.series_items_query" => (Some(&Q_VIDEO_SERIES_ITEMS), None),
        "video.series_list_query" => (Some(&Q_VIDEO_SERIES_LIST), None),
        "player.session_create" => (None, Some(&B_PLAYER_SESSION_CREATE)),
        "player.session_get" => (Some(&Q_PLAYER_SESSION_GET), None),
        "files.list" => (Some(&Q_LIST), None),
        "files.check" => (None, Some(&B_CHECK)),
        "files.merge" => (None, Some(&B_MERGE)),
        "files.download" => (Some(&Q_DOWNLOAD), None),
        "files.thumb" => (Some(&Q_THUMB), None),
        "files.search" => (Some(&Q_SEARCH), None),
        "files.mkdir" => (None, Some(&B_OP_PATH)),
        "files.rename" => (None, Some(&B_RENAME)),
        "files.move" => (None, Some(&B_MOVE)),
        "files.delete" => (None, Some(&B_DELETE)),
        "files.trash_restore" => (None, Some(&B_TRASH_RESTORE)),
        "files.trash_empty" => (None, Some(&B_TRASH_EMPTY)),
        "files.oplogs" => (Some(&Q_OPLOGS), None),
        "transfer.sessions" => (Some(&Q_TRANSFER_SESSIONS), None),
        "transfer.begin" => (None, Some(&B_TRANSFER_BEGIN)),
        "transfer.id" => (None, Some(&B_TRANSFER_ID)),
        "transfer.prune" => (None, Some(&B_TRANSFER_PRUNE)),
        "transfer.retention" => (None, Some(&B_TRANSFER_RETENTION)),
        "system.processes" => (Some(&Q_SYSTEM_PROCESSES), None),
        "system.exec" => (None, Some(&B_SYSTEM_EXEC)),
        "system.kill" => (None, Some(&B_SYSTEM_KILL)),
        "system.settings" => (None, Some(&B_SYSTEM_SETTINGS)),
        "system.logs" => (Some(&Q_SYSTEM_LOGS), None),
        "system.client_log" => (None, Some(&B_SYSTEM_CLIENT_LOG)),
        "system.tls_upload" => (None, Some(&B_SYSTEM_TLS_UPLOAD)),
        "system.update_config" => (None, Some(&B_UPDATE_CONFIG)),
        "system.update_offline" => (None, Some(&B_UPDATE_OFFLINE)),
        "system.update_check" => (Some(&Q_UPDATE_CHECK), None),
        "system.update_install" => (None, Some(&B_UPDATE_INSTALL)),
        "integration.webhook_create" => (None, Some(&B_WEBHOOK_CREATE)),
        "integration.id" => (None, Some(&B_INTEGRATION_ID)),
        "integration.emit" => (None, Some(&B_INTEGRATION_EMIT)),
        "integration.deliveries" => (Some(&Q_INTEGRATION_DELIVERIES), None),
        "ai_access.install" => (None, Some(&B_AI_ACCESS_INSTALL)),
        "auth.login" => (None, Some(&B_AUTH_LOGIN)),
        "auth.device_code" => (None, Some(&B_AUTH_DEVICE_CODE)),
        "auth.device_status" => (Some(&Q_AUTH_DEVICE_STATUS), None),
        "auth.device_approve" => (None, Some(&B_AUTH_DEVICE_APPROVE)),
        "auth.device_cancel" => (None, Some(&B_AUTH_DEVICE_CANCEL)),
        "auth.bootstrap" => (None, Some(&B_AUTH_BOOTSTRAP)),
        "account.create" => (None, Some(&B_ACCOUNT_CREATE)),
        "account.update" => (None, Some(&B_ACCOUNT_UPDATE)),
        "account.policy_get" => (Some(&Q_ACCOUNT_POLICY), None),
        "account.disable" => (None, Some(&B_ACCOUNT_DISABLE)),
        "account.id" => (None, Some(&B_ACCOUNT_ID)),
        "account.events" => (Some(&Q_ACCOUNT_EVENTS), None),
        "account.tokens_list" => (Some(&Q_ACCOUNT_TOKENS), None),
        "account.tokens_create" => (None, Some(&B_TOKEN_CREATE)),
        "account.tokens_revoke" => (None, Some(&B_TOKEN_REVOKE)),
        "account.totp_enable" => (None, Some(&B_ACCOUNT_TOTP_ENABLE)),
        "security.ip_rule" => (None, Some(&B_SECURITY_IP_RULE)),
        "sync.diff" => (Some(&Q_SYNC_DIFF), None),
        "sync.run" => (None, Some(&B_SYNC_RUN)),
        "sync.conflicts_query" => (Some(&Q_SYNC_CONFLICTS), None),
        "sync.resolve" => (None, Some(&B_SYNC_RESOLVE)),
        "sync.task_upsert" => (None, Some(&B_SYNC_TASK_UPSERT)),
        "sync.task_id" => (None, Some(&B_SYNC_TASK_ID)),
        "sync.plan" => (None, Some(&B_SYNC_PLAN)),
        "sync.preview" => (None, Some(&B_SYNC_PREVIEW)),
        "sync.report" => (None, Some(&B_SYNC_REPORT)),
        "sync.runs_query" => (Some(&Q_SYNC_RUNS), None),
        "sync.delete_remote" => (None, Some(&B_SYNC_DELETE_REMOTE)),
        "sync.mkdir" => (None, Some(&B_SYNC_MKDIR)),
        "sync.probe" => (None, Some(&B_SYNC_PROBE)),
        "sync.status" => (None, Some(&B_SYNC_STATUS)),
        "sync.claim_legacy" => (None, Some(&B_SYNC_CLAIM_LEGACY)),
        "sync.versions_query" => (Some(&Q_SYNC_VERSIONS), None),
        "sync.version_restore" => (None, Some(&B_SYNC_VERSION_RESTORE)),
        "sync.version_delete" => (None, Some(&B_SYNC_VERSION_DELETE)),
        "rss.add_feed" => (None, Some(&B_RSS_ADD_FEED)),
        "rss.refresh" => (None, Some(&B_RSS_REFRESH)),
        "rss.items_query" => (Some(&Q_RSS_ITEMS), None),
        "rss.id" => (None, Some(&B_RSS_ID)),
        "rss.entry_action" => (None, Some(&B_RSS_ENTRY_ACTION)),
        "rss.downloaded_query" => (Some(&Q_RSS_DOWNLOADED), None),
        "rss.feed_auto_download" => (None, Some(&B_RSS_FEED_AUTO_DOWNLOAD)),
        "rss.feed_settings" => (None, Some(&B_RSS_FEED_SETTINGS)),
        "rss.rule_upsert" => (None, Some(&B_RSS_RULE_UPSERT)),
        "discover.scrape" => (None, Some(&B_DISCOVER_SCRAPE)),
        "discover.meta_query" => (Some(&Q_DISCOVER_META), None),
        "discover.settings_body" => (None, Some(&B_DISCOVER_SETTINGS)),
        "discover.catalog_query" => (Some(&Q_DISCOVER_CATALOG), None),
        "discover.search_query" => (Some(&Q_DISCOVER_SEARCH), None),
        "discover.favorite_body" => (None, Some(&B_DISCOVER_FAVORITE)),
        "discover.favorite_list_query" => (Some(&Q_DISCOVER_FAVORITE_LIST), None),
        "discover.detail_query" => (Some(&Q_DISCOVER_DETAIL), None),
        "discover.image_query" => (Some(&Q_DISCOVER_IMAGE), None),
        "discover.douban_enrich" => (None, Some(&B_DISCOVER_DOUBAN_ENRICH)),
        "discover.douban_catalog" => (None, Some(&B_DISCOVER_DOUBAN_CATALOG)),
        "discover.douban_query" => (Some(&Q_DISCOVER_DOUBAN), None),
        "discover.douban_rating_query" => (Some(&Q_DISCOVER_DOUBAN_RATING), None),
        "discover.douban_test" => (None, Some(&B_DISCOVER_DOUBAN_TEST)),
        "discover.douban_cookie" => (None, Some(&B_DISCOVER_DOUBAN_COOKIE)),
        "pt.site_upsert" => (None, Some(&B_PT_SITE_UPSERT)),
        "pt.site_delete" => (None, Some(&B_PT_ID)),
        "pt.search" => (None, Some(&B_PT_SEARCH)),
        "pt.subscription_upsert" => (None, Some(&B_PT_SUBSCRIPTION_UPSERT)),
        "pt.subscription_delete" => (None, Some(&B_PT_ID)),
        "pt.subscription_run" => (None, Some(&B_PT_ID)),
        "pt.rules_list" => (None, Some(&B_PT_RULES_LIST)),
        "pt.rule_add" => (None, Some(&B_PT_RULE_ADD)),
        "pt.rule_update" => (None, Some(&B_PT_RULE_UPDATE)),
        "pt.rule_delete" => (None, Some(&B_PT_ID)),
        "pt.download_action" => (None, Some(&B_PT_DOWNLOAD_ACTION)),
        "pt.torrent_action" => (None, Some(&B_PT_TORRENT_ACTION)),
        "pt.limit_rules_set" => (None, Some(&B_PT_LIMIT_RULES_SET)),
        "pt.speed_limit" => (None, Some(&B_PT_SPEED_LIMIT)),
        "pt.download_settings_set" => (None, Some(&B_PT_DOWNLOAD_SETTINGS_SET)),
        "pt.settings_set" => (None, Some(&B_PT_SETTINGS_SET)),
        "pt.download_preview" => (None, Some(&B_PT_DOWNLOAD_PREVIEW)),
        "pt.download_submit" => (None, Some(&B_PT_DOWNLOAD_SUBMIT)),
        "pt.favorites_query" => (Some(&Q_PT_FAVORITES), None),
        "blog.settings_post" => (None, Some(&B_BLOG_SETTINGS)),
        "blog.voice_upload" => (None, Some(&B_BLOG_VOICE_UPLOAD)),
        "blog.voice_remove" => (None, Some(&B_BLOG_ID)),
        "blog.remove" => (None, Some(&B_BLOG_ID)),
        "blog.preview" => (None, Some(&B_BLOG_PREVIEW)),
        "blog.preview_audio" => (Some(&Q_BLOG_VOICE), None),
        "blog.generate" => (None, Some(&B_BLOG_GENERATE)),
        "blog.resynth" => (None, Some(&B_BLOG_RESYNTH)),
        "blog.status" => (Some(&Q_BLOG_ID), None),
        "blog.episodes" => (Some(&Q_BLOG_EPISODES), None),
        "blog.script" => (Some(&Q_BLOG_ID), None),
        "blog.audio_url" => (Some(&Q_BLOG_ID), None),
        "blog.audio" => (Some(&Q_BLOG_ID), None),
        "blog.local_source_add" => (None, Some(&B_BLOG_LOCAL_SOURCE)),
        "blog.local_browse" => (Some(&Q_BLOG_LOCAL_BROWSE), None),
        "blog.local_progress" => (None, Some(&B_BLOG_LOCAL_PROGRESS)),
        "blog.local_audio_url" => (Some(&Q_BLOG_LOCAL_PATH), None),
        "blog.local_audio" => (Some(&Q_BLOG_LOCAL_PATH), None),
        "blog.local_cover" => (Some(&Q_BLOG_LOCAL_PATH), None),
        "blog.local_delete" => (None, Some(&B_BLOG_LOCAL_DELETE)),
        "blog.collection_create" => (None, Some(&B_BLOG_COLLECTION_CREATE)),
        "blog.collection_update" => (None, Some(&B_BLOG_COLLECTION_UPDATE)),
        "blog.collection_items" => (Some(&Q_BLOG_ID), None),
        "blog.collection_add" => (None, Some(&B_BLOG_COLLECTION_ADD)),
        "blog.collection_remove_item" => (None, Some(&B_BLOG_COLLECTION_REMOVE_ITEM)),
        "blog.collection_reorder" => (None, Some(&B_BLOG_COLLECTION_REORDER)),
        "blog.id_body" => (None, Some(&B_BLOG_ID)),
        "blog.local_ok" => (None, Some(&B_BLOG_ID)),
        "offline.quote" => (None, Some(&B_OFF_QUOTE)),
        "offline.job_create" => (None, Some(&B_OFF_CREATE)),
        "offline.job_list" => (Some(&Q_OFF_LIST), None),
        "offline.cleanup" => (None, Some(&B_OFF_CLEANUP)),
        "offline.ok" => (None, None),
        "offline.storage" => (None, None),
        "offline.job_get" => (None, None),
        "offline.release" => (None, None),
        "offline.artifact" => (None, None),
        "offline.artifact_download" => (None, None),
        "blog.tts_model" | "blog.mt_model" | "blog.settings_get" | "blog.voices"
        | "blog.warmup" | "blog.news" | "blog.local_sources" | "blog.collections" => (None, None),
        "photo.library_create" => (None, Some(&B_PHOTO_LIB_CREATE)),
        "photo.library_update" => (None, Some(&B_PHOTO_LIB_UPDATE)),
        "photo.library_remove" => (None, Some(&B_PHOTO_LIB_REMOVE)),
        "photo.library_list" => (None, None),
        "photo.scan" => (None, Some(&B_PHOTO_SCAN)),
        "photo.fs_roots" => (None, None),
        "photo.fs_list" => (Some(&Q_PHOTO_FS_LIST), None),
        "photo.timeline" => (Some(&Q_PHOTO_TIMELINE), None),
        "photo.favorite" => (None, Some(&B_PHOTO_FAVORITE)),
        "photo.item" => (Some(&Q_PHOTO_ITEM), None),
        "photo.exif" => (Some(&Q_PHOTO_ITEM), None),
        "photo.search" => (Some(&Q_PHOTO_SEARCH), None),
        "photo.hybrid" => (Some(&Q_PHOTO_HYBRID), None),
        "photo.stats" => (None, None),
        "photo.calendar" => (Some(&Q_PHOTO_CALENDAR), None),
        "photo.year_covers" => (None, None),
        "photo.folders" => (Some(&Q_PHOTO_FOLDER), None),
        "photo.folder_roots" => (None, None),
        "photo.models" => (None, None),
        "photo.album_create" => (None, Some(&B_PHOTO_ALBUM_CREATE)),
        "photo.album_list" => (None, None),
        "photo.album_update" => (None, Some(&B_PHOTO_ALBUM_UPDATE)),
        "photo.album_reapply" => (None, Some(&B_PHOTO_ALBUM_DELETE)),
        "photo.album_items" => (Some(&Q_PHOTO_ALBUM_ITEMS), None),
        "photo.album_add" | "photo.album_remove" => (None, Some(&B_PHOTO_ALBUM_MEMBERS)),
        "photo.album_delete" => (None, Some(&B_PHOTO_ALBUM_DELETE)),
        "photo.smart_list" => (None, None),
        "photo.smart_create" => (None, Some(&B_PHOTO_SMART_CREATE)),
        "photo.smart_update" => (None, Some(&B_PHOTO_SMART_UPDATE)),
        "photo.smart_delete" => (None, Some(&B_PHOTO_SMART_DELETE)),
        "photo.smart_items" => (Some(&Q_PHOTO_SMART_ITEMS), None),
        "photo.filter" => (None, Some(&B_PHOTO_FILTER)),
        "photo.delete" => (None, Some(&B_PHOTO_DELETE)),
        "photo.cleanup_preview" => (None, Some(&B_PHOTO_CLEANUP_PREVIEW)),
        "photo.cleanup_apply" => (None, Some(&B_PHOTO_CLEANUP_APPLY)),
        "photo.cleanup_undo" => (None, Some(&B_PHOTO_CLEANUP_UNDO)),
        "photo.cleanup_batches" => (None, None),
        "photo.cleanup_md5" => (None, Some(&B_PHOTO_CLEANUP_MD5)),
        "photo.trash" => (Some(&Q_PHOTO_TRASH), None),
        "photo.trash_batches" => (None, None),
        "photo.trash_restore" => (None, Some(&B_PHOTO_TRASH_RESTORE)),
        "photo.trash_empty" | "photo.phash_status" | "photo.phash_scan" => (None, None),
        "photo.ai_analyze" => (None, Some(&B_PHOTO_AI_ANALYZE)),
        "photo.ai_scan" => (None, Some(&B_PHOTO_AI_SCAN)),
        "photo.ai_batch" => (None, Some(&B_PHOTO_AI_BATCH)),
        "photo.activity_query" => (Some(&Q_PHOTO_ACTIVITY), None),
        "photo.activities_summary" | "photo.scenes_summary" | "photo.scene_tags_summary" => {
            (None, None)
        }
        "photo.scene_tag_query" => (Some(&Q_PHOTO_SCENE_TAG), None),
        "photo.scene_tags_photo" => (Some(&Q_PHOTO_SCENE_TAGS_PHOTO), None),
        "photo.scene_query" => (Some(&Q_PHOTO_SCENE), None),
        "photo.similar_query" => (Some(&Q_PHOTO_SIMILAR), None),
        "photo.semantic" => (Some(&Q_PHOTO_SEMANTIC), None),
        "photo.scan_policy" | "photo.thumbs_cache" | "photo.thumbs_cache_clear" => (None, None),
        "photo.scan_policy_set" => (None, Some(&B_PHOTO_SCAN_POLICY_SET)),
        "photo.thumbs_cache_set" => (None, Some(&B_PHOTO_THUMBS_CACHE_SET)),
        "photo.ai_config" | "photo.face_reset" | "photo.face_purge" => (None, None),
        "photo.ai_config_set" => (None, Some(&B_PHOTO_AI_CONFIG_SET)),
        "photo.ai_queue_pause" => (None, Some(&B_PHOTO_AI_QUEUE_PAUSE)),
        "photo.ai_reset" => (None, Some(&B_PHOTO_AI_RESET)),
        "photo.face_tuning" => (None, Some(&B_PHOTO_FACE_TUNING)),
        "photo.face_rescan" => (None, Some(&B_PHOTO_FACE_RESCAN)),
        "photo.face_merge_similar" => (None, Some(&B_PHOTO_FACE_MERGE_SIMILAR)),
        "photo.backup_check" => (None, Some(&B_PHOTO_BACKUP_CHECK)),
        "photo.backup_check_content" => (None, Some(&B_PHOTO_BACKUP_CHECK_CONTENT)),
        "photo.backup_commit" => (None, Some(&B_PHOTO_BACKUP_COMMIT)),
        "photo.backup_status" => (None, None),
        "photo.geo_missing" => (Some(&Q_PHOTO_GEO_MISSING), None),
        "photo.geo_set" => (None, Some(&B_PHOTO_GEO_SET)),
        "photo.geo_vision_apply" => (None, Some(&B_PHOTO_GEO_VISION_APPLY)),
        "photo.geo_vision_reject" => (None, Some(&B_PHOTO_GEO_VISION_REJECT)),
        "photo.map_tile" => (Some(&Q_PHOTO_MAP_TILE), None),
        "photo.map_bounds" => (Some(&Q_PHOTO_MAP_BOUNDS), None),
        "photo.map_journey" => (Some(&Q_PHOTO_MAP_JOURNEY), None),
        "photo.map_cells" => (Some(&Q_PHOTO_MAP_CELLS), None),
        "photo.map_place" => (Some(&Q_PHOTO_MAP_PLACE), None),
        "photo.map_tile_server" => (None, Some(&B_PHOTO_MAP_TILE_SERVER)),
        "photo.search_suggest" => (None, Some(&B_PHOTO_SEARCH_SUGGEST)),
        "photo.faces_relations" => (Some(&Q_PHOTO_FACES_RELATIONS), None),
        "photo.trash_ids" => (None, Some(&B_PHOTO_TRASH_IDS)),
        "photo.operation_undo" => (None, Some(&B_PHOTO_OPERATION_UNDO)),
        "photo.operation_recent" => (Some(&Q_PHOTO_OPERATION_RECENT), None),
        "photo.ai_rerun" => (None, Some(&B_PHOTO_AI_RERUN)),
        "photo.on_this_day_query" => (Some(&Q_PHOTO_ON_THIS_DAY), None),
        "photo.model_api_body" => (None, Some(&B_PHOTO_MODEL_API_BODY)),
        "photo.growth_person_query" => (Some(&Q_PHOTO_GROWTH_PERSON), None),
        "photo.growth_items_query" => (Some(&Q_PHOTO_GROWTH_ITEMS), None),
        "photo.growth_stage_photos_query" => (Some(&Q_PHOTO_GROWTH_STAGE_PHOTOS), None),
        "photo.growth_batch_query" => (Some(&Q_PHOTO_GROWTH_BATCH), None),
        "photo.growth_candidates_query" => (Some(&Q_PHOTO_GROWTH_CANDIDATES), None),
        "photo.growth_repin_body" => (None, Some(&B_PHOTO_GROWTH_REPIN)),
        "photo.growth_rebuild_body" => (None, Some(&B_PHOTO_GROWTH_REBUILD)),
        "photo.model_api_test_body" => (None, Some(&B_PHOTO_MODEL_API_TEST_BODY)),
        "photo.ask_body" => (None, Some(&B_PHOTO_ASK_BODY)),
        "photo.search_hot_body" => (None, Some(&B_PHOTO_SEARCH_HOT_BODY)),
        // P4-T4k: 人脸簇管理
        "photo.face_clusters" => (Some(&Q_PHOTO_FACE_CLUSTERS), None),
        "photo.faces" => (Some(&Q_PHOTO_FACES), None),
        "photo.face_image" => (Some(&Q_PHOTO_FACE_IMAGE), None),
        "photo.face_backfill" => (None, Some(&B_PHOTO_FACE_BACKFILL)),
        "photo.face_dissolve" => (None, Some(&B_PHOTO_FACE_DISSOLVE)),
        "photo.face_hide" => (None, Some(&B_PHOTO_FACE_HIDE)),
        "photo.face_sweep" => (None, Some(&B_PHOTO_FACE_SWEEP)),
        "photo.face_name" => (None, Some(&B_PHOTO_FACE_NAME)),
        "photo.face_merge" => (None, Some(&B_PHOTO_FACE_MERGE)),
        "photo.face_move" => (None, Some(&B_PHOTO_FACE_MOVE)),
        "photo.face_batch_move" => (None, Some(&B_PHOTO_FACE_BATCH_MOVE)),
        "photo.face_batch_remove" => (None, Some(&B_PHOTO_FACE_BATCH_REMOVE)),
        "photo.face_cover" => (None, Some(&B_PHOTO_FACE_COVER)),
        "photo.face_merge_candidates" => (None, Some(&B_PHOTO_FACE_MERGE_CANDIDATES)),
        "photo.face_merge_undo" => (None, Some(&B_PHOTO_FACE_MERGE_UNDO)),
        // P4-T4l: 旅程回放
        "photo.journey_trips_query" => (Some(&Q_PHOTO_JOURNEY_TRIPS), None),
        "photo.journey_frames_query" => (Some(&Q_PHOTO_JOURNEY_FRAMES), None),
        "photo.journey_rename_body" => (None, Some(&B_PHOTO_JOURNEY_RENAME)),
        "photo.journey_hide_body" => (None, Some(&B_PHOTO_JOURNEY_HIDE)),
        "photo.journey_merge_body" => (None, Some(&B_PHOTO_JOURNEY_MERGE)),
        "photo.journey_split_body" => (None, Some(&B_PHOTO_JOURNEY_SPLIT)),
        "photo.journey_stop_rename_body" => (None, Some(&B_PHOTO_JOURNEY_STOP_RENAME)),
        "photo.journey_home_body" => (None, Some(&B_PHOTO_JOURNEY_HOME)),
        // P4-T4m: 记忆
        "photo.day_frames_query" => (Some(&Q_PHOTO_DAY_FRAMES), None),
        "photo.chapter_query" => (Some(&Q_PHOTO_CHAPTER), None),
        "photo.tickets_query" => (Some(&Q_PHOTO_TICKETS), None),
        "photo.year_report_query" => (Some(&Q_PHOTO_YEAR_REPORT), None),
        "photo.memories_query" => (Some(&Q_PHOTO_MEMORIES), None),
        "photo.memory_save_body" => (None, Some(&B_PHOTO_MEMORY_SAVE)),
        "photo.memory_target_body" => (None, Some(&B_PHOTO_MEMORY_TARGET)),
        _ => return None,
    };
    Some(Spec { query, body })
}

/// 对一条路由执行 schema 校验（querystring → body），返回**强制转换后的 body**。
/// `None` 的 schema id 或未知 id → 原样返回（不校验）。
pub fn validate_route(
    schema_id: &str,
    query: &Map<String, Value>,
    body: &BodyValue,
) -> Result<BodyValue, ApiError> {
    let Some(spec) = spec_of(schema_id) else {
        return Ok(body.clone());
    };
    if let Some(qs) = spec.query {
        let qval = Value::Object(query.clone());
        check_obj("querystring", Some(&qval), qs).map_err(validation_error)?;
    }
    if let Some(bs) = spec.body {
        let raw: Option<&Value> = match body {
            BodyValue::Json(v) => Some(v),
            _ => None,
        };
        let coerced = check_obj("body", raw, bs).map_err(validation_error)?;
        return Ok(BodyValue::Json(coerced));
    }
    Ok(body.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pairs: &[(&str, &str)]) -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert((*k).to_string(), Value::String((*v).to_string()));
        }
        m
    }

    #[test]
    fn required_and_min_length_messages() {
        let e = validate_route("files.mkdir", &Map::new(), &BodyValue::None).unwrap_err();
        assert_eq!(e.message, "body must be object");
        let e = validate_route(
            "files.mkdir",
            &Map::new(),
            &BodyValue::Json(json!({"path": ""})),
        )
        .unwrap_err();
        assert_eq!(e.message, "body/path must NOT have fewer than 1 characters");
        assert_eq!(e.error, "FST_ERR_VALIDATION");
        let e =
            validate_route("files.mkdir", &Map::new(), &BodyValue::Json(json!({}))).unwrap_err();
        assert_eq!(e.message, "body must have required property 'path'");
        let e = validate_route(
            "files.delete",
            &Map::new(),
            &BodyValue::Json(json!({"paths": []})),
        )
        .unwrap_err();
        assert_eq!(e.message, "body/paths must NOT have fewer than 1 items");
    }

    #[test]
    fn coercion_and_numeric_bounds() {
        // 数字 → 字符串（Fastify ajv coerceTypes）
        let out = validate_route(
            "files.mkdir",
            &Map::new(),
            &BodyValue::Json(json!({"path": 123})),
        )
        .unwrap();
        match out {
            BodyValue::Json(v) => assert_eq!(v["path"], "123"),
            _ => panic!(),
        }
        // 字符串 → 整数
        let out = validate_route(
            "files.check",
            &Map::new(),
            &BodyValue::Json(json!({"path": "a", "size": "11"})),
        )
        .unwrap();
        match out {
            BodyValue::Json(v) => assert_eq!(v["size"], 11),
            _ => panic!(),
        }
        let e = validate_route(
            "files.check",
            &Map::new(),
            &BodyValue::Json(json!({"path": "a", "size": -1})),
        )
        .unwrap_err();
        assert_eq!(e.message, "body/size must be >= 0");
    }

    #[test]
    fn querystring_validation_and_union_message() {
        let e = validate_route("files.search", &Map::new(), &BodyValue::None).unwrap_err();
        assert_eq!(e.message, "querystring must have required property 'q'");
        let e = validate_route("files.list", &q(&[("limit", "0")]), &BodyValue::None).unwrap_err();
        assert_eq!(e.message, "querystring/limit must be >= 1");
        let e =
            validate_route("files.list", &q(&[("limit", "abc")]), &BodyValue::None).unwrap_err();
        assert_eq!(e.message, "querystring/limit must be integer");
        let e = validate_route("files.oplogs", &q(&[("status", "nope")]), &BodyValue::None)
            .unwrap_err();
        assert_eq!(
            e.message,
            "querystring/status must be equal to constant, querystring/status must be equal to constant, querystring/status must match a schema in anyOf"
        );
        assert!(validate_route("files.oplogs", &q(&[("status", "ok")]), &BodyValue::None).is_ok());
        let long = "a".repeat(201);
        let e = validate_route("files.search", &q(&[("q", &long)]), &BodyValue::None).unwrap_err();
        assert_eq!(
            e.message,
            "querystring/q must NOT have more than 200 characters"
        );
    }
}
