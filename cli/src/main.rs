use kairos_core::{Phase, format_duration};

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
    Track { id: i64 },
    /// Stop tracking time
    Untrack,
    /// Set (or change) a task's estimate in minutes
    Estimate { id: i64, mins: u32 },
    /// List tasks (open only unless --all)
    List {
        #[arg(short, long)]
        all: bool,
    },
    /// Mark a task done
    Done { id: i64 },
    /// Start a focus session
    Start,
    /// Stop the timer
    Stop,
    /// Show the timer
    Status,
}

fn print(resp: Response) {
    match resp {
        Response::Ack => println!("ok"),
        Response::Task(t) => println!("added #{}: {}", t.id, t.title),
        Response::Tasks(v) => {
            for t in v {
                let time = match (t.spent_secs, t.estimate_mins) {
                    (0, None) => String::new(),
                    (s, None) => format!("  ({})", format_duration(s)),
                    (s, Some(e)) => format!("  ({} / {e}m)", format_duration(s)),
                };
                println!("#{} [{}] {}{time}", t.id, t.status.as_str(), t.title);
            }
        }
        Response::Timer { phase, remaining, tracking } => {
            match (phase, remaining) {
                (Phase::Idle, _) => println!("Idle"),
                (Phase::Focus { .. } | Phase::Break { .. }, Some(r)) => println!("{:02}:{:02}", r / 60, r % 60),
                _ => println!("00:00"),
            }
            if let Some(id) = tracking {
                println!("tracking #{id}");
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
        Cmd::Track { id } => Request::Track { id: Some(id) },
        Cmd::Untrack => Request::Track { id: None },
        Cmd::Estimate { id, mins } => Request::SetEstimate { id, mins: Some(mins) },
        Cmd::List { all } => Request::ListTasks { all },
        Cmd::Done { id } => Request::DoneTask { id },
        Cmd::Start => Request::StartTimer,
        Cmd::Stop => Request::StopTimer,
        Cmd::Status => Request::TimerStatus,
    };
    print(send(&req)?);
    Ok(())
}
