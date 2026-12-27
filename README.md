# Kairos

A local-first task manager with a built-in Pomodoro timer and per-task time tracking.
One background daemon owns the data; a CLI, a terminal UI and a desktop GUI are thin clients.

Inspired by [Super Productivity](https://github.com/super-productivity/super-productivity) (MIT),
re-implemented natively in Rust.

## Features
- Tasks with status, due date & time, reminders (desktop notifications) and estimates
- Time tracking per task: spent vs estimate, one tracked task at a time
- Pomodoro timer (25/5) that can run on a task
- Date/time pickers in the TUI and GUI; natural input (`30`, `2h`, `tomorrow 18:30`, `2026-12-31`) in the CLI
- Three clients over the same protocol: CLI, TUI ([ratatui](https://ratatui.rs)), GUI ([GPUI](https://gpui.rs) + gpui-component)
- Catppuccin Mocha theme

## Architecture
```
core    models, SQLite storage (rusqlite), pomodoro state machine, date helpers
proto   Request/Response messages (serde JSON) and the socket client
daemon  owns the DB and timers, sends notifications, listens on $XDG_RUNTIME_DIR/kairos.sock
cli     one-shot commands            tui   live terminal UI            gui   desktop app
```
Clients never touch the database; they send JSON lines to the daemon over a Unix socket.
Data lives in `$XDG_DATA_HOME/kairos/kairos.db` (default `~/.local/share/kairos/kairos.db`).

## Build and run
Requires Rust 1.95+ (the GUI's dependencies need it) and a Linux desktop with a notification daemon.
The GUI needs Wayland or X11 plus Vulkan.

```sh
cargo run -p kairos-daemon        # start first, keep it running
cargo run -p kairos-tui           # or: cargo run -p kairos-gui
cargo run -p kairos-cli -- add "Write report" --due "tomorrow 18:30" --remind 30 --estimate 90
```

### CLI
```
kairos add <title> [--due <when>] [--remind <mins before>] [--estimate <mins>]
kairos list [--all]      kairos done <id>
kairos track <id>        kairos untrack        kairos estimate <id> <mins>
kairos start | stop | status
```

### TUI keys
`j/k` move, `a` add (title, due picker, reminder picker, estimate), `d` done,
`t` track/untrack, `s` focus on selected task, `x` stop timer, `q` quit.
In the pickers: `←/→` field, `↑/↓` change, `Enter` confirm, `n` skip, `Esc` cancel.

## Tests
```sh
cargo test
```

## Contributing
`main` is the default branch and is protected. Work like this:
1. `git switch main && git pull` before starting anything new.
2. Create a feature branch, commit, and push it.
3. Open a pull request into `main`. CI runs `Test` (rustfmt, clippy, tests) and `Build` (every crate).
4. A PR can be merged only when both checks pass. Never push to `main` directly.

## Status
Early development; the protocol and database schema may change.
