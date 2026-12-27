use std::path::PathBuf;
use std::time::Duration;

use kairos_core::{Phase, Task, TaskId};
use serde::{Deserialize, Serialize};

/// A request line longer than this is rejected by the daemon (and a reply longer
/// than this by clients), so a misbehaving peer can't exhaust memory.
pub const MAX_LINE_BYTES: u64 = 1024 * 1024;

const IO_TIMEOUT: Duration = Duration::from_secs(5);

type BoxError = Box<dyn std::error::Error>;

/// `$XDG_RUNTIME_DIR/kairos.sock`: that directory is private to the user (mode 0700).
pub fn socket_path() -> Result<PathBuf, BoxError> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set; log in through a normal user session")?;
    Ok(PathBuf::from(dir).join("kairos.sock"))
}

/// One blocking request/response round trip to the daemon (shared by CLI and TUI).
pub fn send(req: &Request) -> Result<Response, BoxError> {
    use std::io::{BufRead, BufReader, Read, Write};
    let path = socket_path()?;
    let mut stream = std::os::unix::net::UnixStream::connect(&path).map_err(|e| {
        format!(
            "cannot reach the daemon at {} ({e}). Is it running?",
            path.display()
        )
    })?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let mut reply = String::new();
    BufReader::new((&stream).take(MAX_LINE_BYTES)).read_line(&mut reply)?;
    if reply.is_empty() {
        return Err("the daemon closed the connection without replying".into());
    }
    Ok(serde_json::from_str(&reply)?)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    AddTask {
        title: String,
        due_at: Option<i64>,
        remind_before_mins: Option<u32>,
        estimate_mins: Option<u32>,
    },
    ListTasks {
        all: bool,
    },
    DoneTask {
        id: TaskId,
    },
    SetEstimate {
        id: TaskId,
        mins: Option<u32>,
    },
    /// Start tracking time on a task (replaces the current one); `None` stops tracking.
    Track {
        id: Option<TaskId>,
    },
    StartTimer,
    StopTimer,
    TimerStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Ack,
    Task(Task),
    Tasks(Vec<Task>),
    Timer {
        phase: Phase,
        remaining: Option<i64>,
        /// Task currently being time-tracked, if any.
        tracking: Option<TaskId>,
    },
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips() {
        let r = Request::AddTask {
            title: "x".into(),
            due_at: Some(5),
            remind_before_mins: None,
            estimate_mins: Some(30),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            json,
            r#"{"AddTask":{"title":"x","due_at":5,"remind_before_mins":null,"estimate_mins":30}}"#
        );
        let back: Request = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn ids_travel_as_strings() {
        let id: TaskId = "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap();
        let json = serde_json::to_string(&Request::DoneTask { id }).unwrap();
        assert_eq!(
            json,
            r#"{"DoneTask":{"id":"67e55044-10b1-426f-9247-bb680e5fe0c8"}}"#
        );
        assert!(serde_json::from_str::<Request>(r#"{"DoneTask":{"id":7}}"#).is_err());
    }
}
