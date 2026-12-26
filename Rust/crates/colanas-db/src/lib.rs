//! colanas-db：SQLite 访问层。
//!
//! - `Db::open` 建写连接（7 条 pragma）+ 读池（`query_only=ON`）+ 单写者 OS 线程
//! - `Db::read` / `Db::write` 是全部业务访问入口（读池 pop/push；写者 actor 串行 + 事务）
//! - `migrator` 管 `_migrations`：新库跑 v143 基线快照，老库只读现有记录
//! - `schema` 内嵌 `Rust/parity/schema_v143.sql` 与 `migrations_v143.txt`（由 `tool/parity/freeze.js` 冻结）

pub mod db;
pub mod error;
pub mod migrator;
pub mod schema;

pub use db::{Db, IntegrityResult};
pub use error::DbError;
