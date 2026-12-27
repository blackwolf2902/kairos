use kairos_core::{Phase, Task};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn socket_path() -> PathBuf {
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR not set"))
        .join("kairos.sock")
}

/// One blocking request/response round trip to the daemon (shared by CLI and TUI).
pub fn send(req: &Request) -> Result<Response, Box<dyn std::error::Error>> {
    use std::io::{BufRead, BufReader, Write};
    let path = socket_path();
    let mut stream = std::os::unix::net::UnixStream::connect(&path).map_err(|e| {
        format!(
            "cannot reach the daemon at {} ({e}). Is it running?",
            path.display()
        )
    })?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply)?;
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
    ListTasks { all: bool },
    DoneTask { id: i64 },
    SetEstimate { id: i64, mins: Option<u32> },
    /// Start tracking time on a task (replaces the current one); `None` stops tracking.
    Track { id: Option<i64> },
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
        tracking: Option<i64>,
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
}
