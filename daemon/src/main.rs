mod handler;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use handler::{State, handle};
use kairos_core::{Db, Event, Pomodoro};
use kairos_proto::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

type Shared = Arc<Mutex<State>>;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Desktop notification on its own thread: `show()` blocks on D-Bus and must
/// not stall the async runtime. Failures (no notification daemon) are logged only.
fn notify(summary: &str, body: &str) {
    let (summary, body) = (summary.to_owned(), body.to_owned());
    std::thread::spawn(move || {
        if let Err(e) = notify_rust::Notification::new()
            .summary(&summary)
            .body(&body)
            .show()
        {
            eprintln!("notify failed: {e}");
        }
    });
}

fn db_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").expect("HOME not set")).join(".local/share")
        });
    base.join("kairos/kairos.db")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = db_path();
    std::fs::create_dir_all(path.parent().unwrap())?;
    let state: Shared = Arc::new(Mutex::new(State::new(
        Db::open(&path)?,
        Pomodoro::new(25, 5),
    )));

    let sock = kairos_proto::socket_path();
    let _ = std::fs::remove_file(&sock); //deletes a leftover socket file to avoid binding failures
    let listener = UnixListener::bind(&sock)?;
    println!("kairos daemon listening on -> {}", sock.display());

    let ticker_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            // Hold the lock only while touching state, never while notifying.
            let (event, reminders) = {
                let mut st = ticker_state.lock().unwrap();
                let t = now();
                let event = st.pomo.tick(t);
                st.flush(t); // save tracked time up to now
                if event == Some(Event::FocusEnded) {
                    st.tracking = None; // break time isn't work time
                }
                let reminders = st.db.due_reminders(t).unwrap_or_default();
                for task in &reminders {
                    let _ = st.db.mark_reminded(task.id);
                }
                (event, reminders)
            };
            if let Some(e) = event {
                let body = match e {
                    Event::FocusEnded => "Focus done, take a break",
                    Event::BreakEnded => "Break over, back to work",
                };
                notify("Kairos", body);
            }
            for task in reminders {
                notify("Task due soon", &task.title);
            }
        }
    });

    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(e) = serve(stream, state).await {
                eprintln!("Connection Error: {e}");
            }
        });
    }
}

async fn serve(stream: UnixStream, state: Shared) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();

    while let Some(line) = lines.next_line().await? {
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                let mut st = state.lock().unwrap();
                handle(&mut st, req, now())
            }
            Err(e) => Response::Failed(format!("bad request: {e}")),
        };
        let mut out = serde_json::to_string(&response).unwrap();
        out.push('\n');
        write_half.write_all(out.as_bytes()).await?;
    }
    Ok(())
}
