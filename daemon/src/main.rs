mod handler;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use handler::{State, handle};
use kairos_core::{Db, Event, Pomodoro};
use kairos_proto::{MAX_LINE_BYTES, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info, warn};

type Shared = Arc<Mutex<State>>;
type BoxError = Box<dyn std::error::Error>;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// A panic in one handler must not make every later request fail: the data
/// behind the lock is still consistent (all writes are single SQL statements).
fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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
            warn!("desktop notification failed: {e}");
        }
    });
}

fn db_path() -> Result<PathBuf, BoxError> {
    let base = match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or("neither XDG_DATA_HOME nor HOME is set")?)
                .join(".local/share")
        }
    };
    Ok(base.join("kairos/kairos.db"))
}

/// Bind the socket, refusing to start if another daemon already owns it, and
/// restrict it to the current user.
async fn bind(sock: &PathBuf) -> Result<UnixListener, BoxError> {
    if sock.exists() {
        if UnixStream::connect(sock).await.is_ok() {
            return Err(format!("a daemon is already running on {}", sock.display()).into());
        }
        std::fs::remove_file(sock)?; // stale file from a crashed run
    }
    let listener = UnixListener::bind(sock)?;
    std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kairos_daemon=info".into()),
        )
        .init();

    let path = db_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let state: Shared = Arc::new(Mutex::new(State::new(
        Db::open(&path)?,
        Pomodoro::new(25, 5),
    )));
    info!("database: {}", path.display());

    let sock = kairos_proto::socket_path()?;
    let listener = bind(&sock).await?;
    info!("listening on {}", sock.display());

    let ticker_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            // Hold the lock only while touching state, never while notifying.
            let (event, reminders) = {
                let mut st = lock(&ticker_state);
                let t = now();
                let event = st.pomo.tick(t);
                st.flush(t); // save tracked time up to now
                if event == Some(Event::FocusEnded) {
                    st.tracking = None; // break time isn't work time
                }
                let reminders = st.db.due_reminders(t).unwrap_or_else(|e| {
                    error!("reading reminders failed: {e}");
                    Vec::new()
                });
                // only notify for tasks we managed to mark, or we'd repeat every second
                let reminders: Vec<_> = reminders
                    .into_iter()
                    .filter(|task| match st.db.mark_reminded(task.id) {
                        Ok(()) => true,
                        Err(e) => {
                            error!("marking reminder sent failed: {e}");
                            false
                        }
                    })
                    .collect();
                (event, reminders)
            };
            if let Some(e) = event {
                let body = match e {
                    Event::FocusEnded => "Focus session finished. Take a break.",
                    Event::BreakEnded => "Break over. Back to work.",
                };
                notify("Kairos", body);
            }
            for task in reminders {
                notify("Task due soon", &task.title);
            }
        }
    });

    let mut sigterm = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(conn) => conn,
                    Err(e) => {
                        error!("accept failed: {e}");
                        continue;
                    }
                };
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    if let Err(e) = serve(stream, state).await {
                        warn!("connection error: {e}");
                    }
                });
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = sigterm.recv() => break,
        }
    }

    // Graceful shutdown: don't lose the seconds since the last tick, free the socket.
    info!("shutting down");
    lock(&state).flush(now());
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

async fn serve(stream: UnixStream, state: Shared) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        // `take` caps one request so a peer that never sends a newline can't fill memory
        let n = (&mut reader)
            .take(MAX_LINE_BYTES)
            .read_line(&mut line)
            .await?;
        if n == 0 {
            return Ok(()); // client hung up
        }
        let too_long = !line.ends_with('\n') && n as u64 >= MAX_LINE_BYTES;
        let response = if too_long {
            Response::Failed("request too large".into())
        } else {
            match serde_json::from_str::<Request>(&line) {
                Ok(req) => handle(&mut lock(&state), req, now()),
                Err(e) => Response::Failed(format!("bad request: {e}")),
            }
        };
        let mut out = serde_json::to_string(&response)?;
        out.push('\n');
        write_half.write_all(out.as_bytes()).await?;
        if too_long {
            return Ok(());
        }
    }
}
