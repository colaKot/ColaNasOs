use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("database closed")]
    Closed,
    #[error("blocking task failed: {0}")]
    Join(String),
    #[error("migration error: {0}")]
    Migration(String),
}

pub type DbResult<T> = Result<T, DbError>;
