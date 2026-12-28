//! colanas-core：内核基础件（错误码 / config / system-settings / i18n / secret-box / auth /
//! events / cache-stats / queue / access-policy / live-auth / module trait / KernelHandle）。
//!
//! 每一项都对照 `kernel/*.ts` 与 `src/modules/auth/*.ts` 逐语义移植；约定见计划书 §5.8 / §5.10。

pub mod access_policy;
pub mod auth;
pub mod cache_stats;
pub mod config;
pub mod dev_instance;
pub mod error;
pub mod events;
pub mod i18n;
pub mod json_util;
pub mod kernel;
pub mod library_watch_registry;
pub mod live_auth;
pub mod module;
pub mod poll;
pub mod queue;
pub mod secret;
pub mod system_settings;
pub mod transfer_store;
pub mod watch;
pub mod watchdog;

pub use error::{ApiError, ErrorCode};
pub use kernel::KernelHandle;
