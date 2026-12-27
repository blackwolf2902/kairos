mod db;
mod due;
mod pomodoro;

// use core::error;
// use std::error;

pub use db::{Db, Status, Task};
pub use chrono;
pub use due::{
    end_of_today, format_due, format_duration, local_ts, minutes_before, parse_due, parse_due_now,
    remind_at,
};
pub use pomodoro::{Event, Phase, Pomodoro};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("DataBase Error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Task {0} not Found")]
    NotFound(i64),
}

pub type Result<T> = std::result::Result<T, Error>;
