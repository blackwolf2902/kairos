use kairos_core::{Phase, TaskId, format_duration};

use clap::{Parser, Subcommand};
use kairos_proto::{Request, Response, send};

#[derive(Parser)]
#[command(name = "kairos", about = "Tasks + pomodoro")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Add a task
    Add {
        title: String,
        /// Due: 30, 2h, 1d, 18:30, tomorrow [18:30], 2026-12-31 [18:30]
        #[arg(long)]
        due: Option<String>,
        /// Send a reminder this many minutes before due (needs --due)
        #[arg(long, requires = "due")]
        remind: Option<u32>,
        /// Planned effort in minutes
        #[arg(long)]
        estimate: Option<u32>,
    },
    /// Start tracking time on a task (switches from the current one)
    Track {
        /// Task id, or the start of it as shown by `list`
        id: String,
    },
    /// Stop tracking time
    Untrack,
    /// Set (or change) a task's estimate in minutes
    Estimate {
        /// Task id, or the start of it as shown by `list`
        id: String,
        mins: u32,
    },
    /// List tasks (open only unless --all)
    List {
        #[arg(short, long)]
        all: bool,
    },
    /// Mark a task done
    Done {
        /// Task id, or the start of it as shown by `list`
        id: String,
    },
    /// Start a focus session
    Start,
    /// Stop the timer
    Stop,
    /// Show the timer
    Status,
}

/// The first 8 characters of an id: enough to tell tasks apart on one screen.
fn short(id: TaskId) -> String {
    id.to_string()[..8].to_owned()
}

/// Find the one task whose id starts with `prefix`.
fn resolve(prefix: &str) -> Result<TaskId, Box<dyn std::error::Error>> {
    let prefix = prefix.trim().to_lowercase();
    let Response::Tasks(tasks) = send(&Request::ListTasks { all: true })? else {
        return Err("unexpected reply from the daemon".into());
    };
    let hits: Vec<_> = tasks
        .iter()
        .filter(|t| !prefix.is_empty() && t.id.to_string().starts_with(&prefix))
        .collect();
    match hits.as_slice() {
        [t] => Ok(t.id),
        [] => Err(format!("no task matches '{prefix}'").into()),
        many => Err(format!(
            "'{prefix}' matches {} tasks; type more characters",
            many.len()
        )
        .into()),
    }
}

fn print(resp: Response) {
    match resp {
        Response::Ack => println!("ok"),
        Response::Task(t) => println!("added {}  {}", short(t.id), t.title),
        Response::Tasks(v) => {
            for t in v {
                let time = match (t.spent_secs, t.estimate_mins) {
                    (0, None) => String::new(),
                    (s, None) => format!("  ({})", format_duration(s)),
                    (s, Some(e)) => format!("  ({} / {e}m)", format_duration(s)),
                };
                println!("{}  [{}] {}{time}", short(t.id), t.status.as_str(), t.title);
            }
        }
        Response::Timer {
            phase,
            remaining,
            tracking,
        } => {
            match (phase, remaining) {
                (Phase::Idle, _) => println!("Idle"),
                (Phase::Focus { .. } | Phase::Break { .. }, Some(r)) => {
                    println!("{:02}:{:02}", r / 60, r % 60)
                }
                _ => println!("00:00"),
            }
            if let Some(id) = tracking {
                println!("tracking {}", short(id));
            }
        }
        Response::Failed(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(1);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let req = match Cli::parse().cmd {
        Cmd::Add {
            title,
            due,
            remind,
            estimate,
        } => {
            let due_at = match due {
                Some(s) => Some(
                    kairos_core::parse_due_now(&s)
                        .ok_or_else(|| format!("can't understand due date '{s}'"))?,
                ),
                None => None,
            };
            Request::AddTask {
                title,
                due_at,
                remind_before_mins: remind,
                estimate_mins: estimate,
            }
        }
        Cmd::Track { id } => Request::Track {
            id: Some(resolve(&id)?),
        },
        Cmd::Untrack => Request::Track { id: None },
        Cmd::Estimate { id, mins } => Request::SetEstimate {
            id: resolve(&id)?,
            mins: Some(mins),
        },
        Cmd::List { all } => Request::ListTasks { all },
        Cmd::Done { id } => Request::DoneTask { id: resolve(&id)? },
        Cmd::Start => Request::StartTimer,
        Cmd::Stop => Request::StopTimer,
        Cmd::Status => Request::TimerStatus,
    };
    print(send(&req)?);
    Ok(())
}
