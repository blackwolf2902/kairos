mod db;
mod due;
mod pomodoro;

pub use chrono;
pub use db::{Db, MAX_ESTIMATE_MINS, MAX_REMIND_MINS, MAX_TITLE_CHARS, Status, Task};
pub use due::{
    end_of_today, format_due, format_duration, local_ts, minutes_before, parse_due, parse_due_now,
    remind_at,
};
pub use pomodoro::{Event, Phase, Pomodoro};
pub use uuid::Uuid;

/// Identifies a task, stable across devices.
pub type TaskId = Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("task {0} not found")]
    NotFound(Uuid),
    #[error("{0}")]
    Invalid(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
