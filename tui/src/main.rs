use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kairos_core::chrono::{DateTime, Datelike, Local, Months, NaiveDate, NaiveDateTime, Timelike};
use kairos_core::{
    Phase, Status, Task, TaskId, format_due, format_duration, local_ts, minutes_before, remind_at,
};
use kairos_proto::{Request, Response, send};
use ratatui::{
    DefaultTerminal,
    crossterm::event::{self, Event, KeyCode, KeyEventKind},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph},
};

// Catppuccin Mocha
const BASE: Color = Color::Rgb(0x1e, 0x1e, 0x2e);
const MANTLE: Color = Color::Rgb(0x18, 0x18, 0x25);
const SURFACE0: Color = Color::Rgb(0x31, 0x32, 0x44);
const OVERLAY0: Color = Color::Rgb(0x6c, 0x70, 0x86);
const TEXT: Color = Color::Rgb(0xcd, 0xd6, 0xf4);
const SUBTEXT0: Color = Color::Rgb(0xa6, 0xad, 0xc8);
const RED: Color = Color::Rgb(0xf3, 0x8b, 0xa8);
const PEACH: Color = Color::Rgb(0xfa, 0xb3, 0x87);
const YELLOW: Color = Color::Rgb(0xf9, 0xe2, 0xaf);
const GREEN: Color = Color::Rgb(0xa6, 0xe3, 0xa1);
const BLUE: Color = Color::Rgb(0x89, 0xb4, 0xfa);
const MAUVE: Color = Color::Rgb(0xcb, 0xa6, 0xf7);

/// Default lead time offered when picking a reminder.
const DEFAULT_LEAD_MINS: i64 = 30;

/// Text being typed: the title (first step of adding a task) or, after the
/// pickers, the estimate in minutes (`estimate == true`).
#[derive(Default)]
struct Draft {
    buf: String,
    estimate: bool,
}

/// A task being built across the add steps.
struct Pending {
    title: String,
    due: Option<i64>,
    remind_before_mins: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Due,
    Remind,
}

/// Date/time picker popup. `field`: 0 year, 1 month, 2 day, 3 hour, 4 minute.
struct Picker {
    target: Target,
    dt: NaiveDateTime,
    field: usize,
}

#[derive(Default)]
struct App {
    tasks: Vec<Task>,
    list: ListState,
    phase: Option<(Phase, Option<i64>)>, // None = daemon unreachable
    tracking: Option<TaskId>,            // task being time-tracked
    input: Option<Draft>,                // Some = typing the title or estimate
    pending: Option<Pending>,            // task under construction
    picker: Option<Picker>,
    msg: String,
    quit: bool,
}

fn status_color(s: Status) -> Color {
    match s {
        Status::Todo => BLUE,
        Status::InProgress => YELLOW,
        Status::Blocked => RED,
        Status::Skipped => OVERLAY0,
        Status::Done => GREEN,
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn mmss(secs: i64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn from_ts(ts: i64) -> NaiveDateTime {
    DateTime::from_timestamp(ts, 0)
        .unwrap()
        .with_timezone(&Local)
        .naive_local()
}

fn to_ts(dt: NaiveDateTime) -> Option<i64> {
    local_ts(dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute())
}

/// Move one field of the picker up (`dir` = 1) or down (-1). Months clamp the day
/// (31 Jan + 1 month = 28 Feb); minutes move in steps of 5.
fn bump(dt: NaiveDateTime, field: usize, dir: i32) -> NaiveDateTime {
    use kairos_core::chrono::Duration as D;
    let months = |n: u32| {
        let m = Months::new(n);
        if dir > 0 {
            dt.checked_add_months(m)
        } else {
            dt.checked_sub_months(m)
        }
    };
    let d = i64::from(dir);
    match field {
        0 => months(12),
        1 => months(1),
        2 => dt.checked_add_signed(D::days(d)),
        3 => dt.checked_add_signed(D::hours(d)),
        _ => dt.checked_add_signed(D::minutes(5 * d)),
    }
    .unwrap_or(dt)
}

/// First full hour from now: a sensible starting point for "due".
fn next_hour() -> NaiveDateTime {
    from_ts(now())
        .with_minute(0)
        .and_then(|d| d.with_second(0))
        .unwrap()
        + kairos_core::chrono::Duration::hours(1)
}

impl App {
    /// Pull fresh state from the daemon. The daemon stays the source of truth;
    /// the TUI only keeps a copy to draw.
    fn refresh(&mut self) {
        match (
            send(&Request::ListTasks { all: false }),
            send(&Request::TimerStatus),
        ) {
            (
                Ok(Response::Tasks(t)),
                Ok(Response::Timer {
                    phase,
                    remaining,
                    tracking,
                }),
            ) => {
                self.tasks = t;
                self.phase = Some((phase, remaining));
                self.tracking = tracking;
                let last = self.tasks.len().checked_sub(1);
                // keep the selection valid after tasks disappear (e.g. marked done)
                let sel = self
                    .list
                    .selected()
                    .map(|i| Some(i.min(last?)))
                    .unwrap_or(None);
                self.list.select(sel.or(last.map(|_| 0)));
            }
            (Err(e), _) | (_, Err(e)) => {
                self.phase = None;
                self.msg = e.to_string();
            }
            _ => self.msg = "unexpected reply from daemon".into(),
        }
    }

    /// Fire a request and show a failure in the footer; the next refresh shows the result.
    fn act(&mut self, req: Request) {
        match send(&req) {
            Ok(Response::Failed(m)) => self.msg = m,
            Err(e) => self.msg = e.to_string(),
            Ok(_) => self.msg.clear(),
        }
    }

    fn selected_id(&self) -> Option<TaskId> {
        self.list
            .selected()
            .and_then(|i| self.tasks.get(i))
            .map(|t| t.id)
    }

    /// Pickers are done: remember the reminder and ask for the estimate.
    fn finish(&mut self, remind_before_mins: Option<u32>) {
        self.picker = None;
        if let Some(p) = &mut self.pending {
            p.remind_before_mins = remind_before_mins;
            self.input = Some(Draft {
                estimate: true,
                ..Default::default()
            });
        }
    }

    /// Enter on the estimate: blank = none, otherwise whole minutes. Sends the task.
    fn submit_estimate(&mut self) {
        let Some(draft) = &self.input else { return };
        let text = draft.buf.trim();
        let estimate_mins = match text.parse::<u32>() {
            Ok(m) => Some(m),
            Err(_) if text.is_empty() => None,
            Err(_) => {
                self.msg = "enter a whole number of minutes".into();
                return;
            }
        };
        self.msg.clear();
        self.input = None;
        if let Some(p) = self.pending.take() {
            self.act(Request::AddTask {
                title: p.title,
                due_at: p.due,
                remind_before_mins: p.remind_before_mins,
                estimate_mins,
            });
        }
    }

    /// Enter on the title: remember it and open the due picker.
    fn submit_title(&mut self) {
        let Some(draft) = &mut self.input else { return };
        let title = draft.buf.trim().to_owned();
        if title.is_empty() {
            self.msg = "title can't be empty".into();
            return;
        }
        self.msg.clear();
        self.input = None;
        self.pending = Some(Pending {
            title,
            due: None,
            remind_before_mins: None,
        });
        self.picker = Some(Picker {
            target: Target::Due,
            dt: next_hour(),
            field: 2,
        });
    }

    /// Enter on a picker: Due -> open Remind; Remind -> validate and finish.
    fn confirm_picker(&mut self) {
        let Some(p) = &self.picker else { return };
        let (target, dt) = (p.target, p.dt);
        let Some(ts) = to_ts(dt) else {
            self.msg = "that time doesn't exist (daylight saving gap)".into();
            return;
        };
        self.msg.clear();
        match target {
            Target::Due => {
                if let Some(pending) = &mut self.pending {
                    pending.due = Some(ts);
                }
                self.picker = Some(Picker {
                    target: Target::Remind,
                    dt: from_ts(ts - DEFAULT_LEAD_MINS * 60),
                    field: 3,
                });
            }
            Target::Remind => {
                let due = self.pending.as_ref().and_then(|p| p.due).unwrap_or(ts);
                match minutes_before(due, ts) {
                    Some(m) => self.finish(Some(m)),
                    None => self.msg = "the reminder must be before the due time".into(),
                }
            }
        }
    }

    fn on_picker_key(&mut self, code: KeyCode) {
        let Some(p) = &mut self.picker else { return };
        match code {
            KeyCode::Esc => {
                self.picker = None;
                self.pending = None;
                self.msg.clear();
            }
            KeyCode::Left | KeyCode::Char('h') => p.field = p.field.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => p.field = (p.field + 1).min(4),
            KeyCode::Up | KeyCode::Char('k') => p.dt = bump(p.dt, p.field, 1),
            KeyCode::Down | KeyCode::Char('j') => p.dt = bump(p.dt, p.field, -1),
            KeyCode::Enter => self.confirm_picker(),
            // skip this step: no due date at all, or a due date without reminder
            KeyCode::Char('n') => self.finish(None),
            _ => {}
        }
    }

    fn on_key(&mut self, code: KeyCode) {
        if self.picker.is_some() {
            return self.on_picker_key(code);
        }
        if let Some(draft) = &mut self.input {
            match code {
                KeyCode::Esc => {
                    self.input = None;
                    self.pending = None; // cancel the whole add
                    self.msg.clear();
                }
                KeyCode::Backspace => {
                    draft.buf.pop();
                }
                KeyCode::Char(c) => draft.buf.push(c),
                KeyCode::Enter if draft.estimate => self.submit_estimate(),
                KeyCode::Enter => self.submit_title(),
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down => self.list.select_next(),
            KeyCode::Char('k') | KeyCode::Up => self.list.select_previous(),
            KeyCode::Char('a') => self.input = Some(Draft::default()),
            KeyCode::Char('d') => {
                if let Some(id) = self.selected_id() {
                    self.act(Request::DoneTask { id });
                }
            }
            // start a focus session on the selected task: track it and run the timer
            KeyCode::Char('s') => {
                if let Some(id) = self.selected_id() {
                    self.act(Request::Track { id: Some(id) });
                }
                self.act(Request::StartTimer);
            }
            // toggle time tracking on the selected task
            KeyCode::Char('t') => {
                if let Some(id) = self.selected_id() {
                    let next = if self.tracking == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                    self.act(Request::Track { id: next });
                }
            }
            KeyCode::Char('x') => self.act(Request::StopTimer),
            _ => {}
        }
    }

    fn draw(&mut self, f: &mut ratatui::Frame) {
        let [timer, tasks, footer] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .areas(f.area());

        // paint the whole screen with the theme background first
        f.render_widget(Block::new().style(Style::new().bg(BASE).fg(TEXT)), f.area());
        let border = |title: &'static str, color: Color| {
            Block::bordered()
                .border_style(Style::new().fg(color))
                .title(format!(" {title} "))
                .title_style(Style::new().fg(color).add_modifier(Modifier::BOLD))
        };

        let (label, color) = match self.phase {
            None => ("daemon offline".to_owned(), RED),
            Some((Phase::Idle, _)) => ("idle".to_owned(), OVERLAY0),
            Some((p, rem)) => {
                let focus = matches!(p, Phase::Focus { .. });
                (
                    format!(
                        "{} {}",
                        if focus { "focus" } else { "break" },
                        mmss(rem.unwrap_or(0))
                    ),
                    if focus { PEACH } else { GREEN },
                )
            }
        };
        let mut timer_line = vec![Span::styled(
            label,
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        )];
        if let Some(task) = self
            .tracking
            .and_then(|id| self.tasks.iter().find(|t| t.id == id))
        {
            timer_line.push(Span::styled(
                format!(
                    "    Tracking: {}  {}",
                    task.title,
                    format_duration(task.spent_secs)
                ),
                Style::new().fg(GREEN),
            ));
        }
        f.render_widget(
            Paragraph::new(Line::from(timer_line)).block(border("timer", MAUVE)),
            timer,
        );

        let t = now();
        let items = self.tasks.iter().map(|task| {
            let tracked = self.tracking == Some(task.id);
            let mut spans = vec![
                Span::styled(if tracked { "● " } else { "  " }, Style::new().fg(GREEN)),
                Span::styled(
                    format!("[{}] ", task.status.as_str()),
                    Style::new().fg(status_color(task.status)),
                ),
                Span::raw(task.title.clone()),
            ];
            if task.spent_secs > 0 || task.estimate_mins.is_some() {
                // green while under the estimate, peach near it, red once over
                let (text, c) = match task.estimate_mins {
                    None => (format_duration(task.spent_secs), SUBTEXT0),
                    Some(e) => {
                        let used = task.spent_secs as f64 / (f64::from(e.max(1)) * 60.0);
                        let c = if used > 1.0 {
                            RED
                        } else if used > 0.8 {
                            PEACH
                        } else {
                            GREEN
                        };
                        (format!("{} / {e}m", format_duration(task.spent_secs)), c)
                    }
                };
                spans.push(Span::styled(format!("  {text}"), Style::new().fg(c)));
            }
            if let Some(d) = task.due_at {
                // show the real date/time; color alone signals urgency
                let c = match (d - t).div_euclid(60) {
                    m if m < 0 => RED,
                    m if m < 60 => PEACH,
                    _ => SUBTEXT0,
                };
                spans.push(Span::styled(
                    format!("  due {}", format_due(d)),
                    Style::new().fg(c),
                ));
                if let Some(r) = task.remind_before_mins {
                    let verb = if task.reminded { "reminded" } else { "remind" };
                    spans.push(Span::styled(
                        format!("  {verb} {}", format_due(remind_at(d, r))),
                        Style::new().fg(MAUVE),
                    ));
                }
            }
            ListItem::new(Line::from(spans))
        });
        f.render_stateful_widget(
            List::new(items)
                .block(border("tasks", BLUE))
                .highlight_style(Style::new().bg(SURFACE0).add_modifier(Modifier::BOLD))
                .highlight_symbol("▌ "),
            tasks,
            &mut self.list,
        );

        let line = match &self.input {
            Some(d) => Line::from(vec![
                Span::styled(
                    if d.estimate {
                        "estimate in minutes (enter = none): "
                    } else {
                        "title: "
                    },
                    Style::new().fg(MAUVE),
                ),
                Span::raw(format!("{}▏", d.buf)),
                if self.msg.is_empty() {
                    Span::styled(
                        if d.estimate {
                            "  (enter add task, esc cancel)"
                        } else {
                            "  (enter next, esc cancel)"
                        },
                        Style::new().fg(OVERLAY0),
                    )
                } else {
                    Span::styled(format!("  {}", self.msg), Style::new().fg(RED))
                },
            ]),
            None if !self.msg.is_empty() => Line::styled(self.msg.clone(), Style::new().fg(RED)),
            None => Line::from(
                [
                    ("j/k", "move"),
                    ("a", "add"),
                    ("d", "done"),
                    ("t", "track"),
                    ("s", "focus"),
                    ("x", "stop"),
                    ("q", "quit"),
                ]
                .into_iter()
                .flat_map(|(k, v)| {
                    [
                        Span::styled(k, Style::new().fg(MAUVE).add_modifier(Modifier::BOLD)),
                        Span::styled(format!(" {v}  "), Style::new().fg(SUBTEXT0)),
                    ]
                })
                .collect::<Vec<_>>(),
            ),
        };
        f.render_widget(Paragraph::new(line), footer);

        if let Some(p) = &self.picker {
            draw_picker(f, p, &self.msg);
        }
    }
}

/// Centered month calendar + time row. The active field is highlighted.
fn draw_picker(f: &mut ratatui::Frame, p: &Picker, msg: &str) {
    let area = f.area();
    let (w, h) = (36.min(area.width), 15.min(area.height));
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    let title = match p.target {
        Target::Due => " Due date & time ",
        Target::Remind => " Remind at ",
    };
    let block = Block::bordered()
        .border_style(Style::new().fg(MAUVE))
        .title(title)
        .title_style(Style::new().fg(MAUVE).add_modifier(Modifier::BOLD))
        .style(Style::new().bg(MANTLE).fg(TEXT));
    let inner = block.inner(rect);
    f.render_widget(Clear, rect);
    f.render_widget(block, rect);

    let dt = p.dt;
    let first = NaiveDate::from_ymd_opt(dt.year(), dt.month(), 1).unwrap();
    let days = (first + Months::new(1) - first).num_days() as u32;
    let offset = first.weekday().num_days_from_monday();
    let today = from_ts(now()).date();
    // all calendar lines share one left margin so columns line up under the weekday header
    let pad = " ".repeat(usize::from(inner.width.saturating_sub(20) / 2));

    let mut lines = vec![
        Line::styled(
            first.format("%B %Y").to_string(),
            Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
        )
        .centered(),
        Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled("Mo Tu We Th Fr Sa Su", Style::new().fg(OVERLAY0)),
        ]),
    ];
    let mut cells: Vec<Span> = (0..offset).map(|_| Span::raw("   ")).collect();
    for day in 1..=days {
        let date = first.with_day(day).unwrap();
        let style = if day == dt.day() {
            Style::new()
                .bg(MAUVE)
                .fg(MANTLE)
                .add_modifier(Modifier::BOLD)
        } else if date == today {
            Style::new().fg(PEACH).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::new().fg(TEXT)
        };
        cells.push(Span::styled(format!("{day:>2}"), style));
        cells.push(Span::raw(" "));
    }
    // 7 days per row, 3 columns each (blank = 1 span, day = number + gap): wrap by width
    let mut row: Vec<Span> = vec![Span::raw(pad.clone())];
    let mut col = 0;
    for span in cells {
        let width = span.content.chars().count();
        row.push(span);
        col += width;
        if col >= 21 {
            lines.push(Line::from(std::mem::replace(
                &mut row,
                vec![Span::raw(pad.clone())],
            )));
            col = 0;
        }
    }
    if col > 0 {
        lines.push(Line::from(row));
    }
    while lines.len() < 9 {
        lines.push(Line::raw(""));
    }

    // YYYY-MM-DD  HH:MM with the active field highlighted
    let field = |i: usize, text: String| {
        let style = if p.field == i {
            Style::new()
                .bg(MAUVE)
                .fg(MANTLE)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(TEXT)
        };
        Span::styled(text, style)
    };
    lines.push(
        Line::from(vec![
            field(0, format!("{:04}", dt.year())),
            Span::raw("-"),
            field(1, format!("{:02}", dt.month())),
            Span::raw("-"),
            field(2, format!("{:02}", dt.day())),
            Span::raw("   "),
            field(3, format!("{:02}", dt.hour())),
            Span::raw(":"),
            field(4, format!("{:02}", dt.minute())),
        ])
        .centered(),
    );
    lines.push(if msg.is_empty() {
        Line::styled("←→ field  ↑↓ change  enter ok", Style::new().fg(OVERLAY0)).centered()
    } else {
        Line::styled(msg.to_owned(), Style::new().fg(RED)).centered()
    });
    lines.push(
        Line::styled(
            match p.target {
                Target::Due => "n no due date  esc cancel",
                Target::Remind => "n no reminder  esc cancel",
            },
            Style::new().fg(OVERLAY0),
        )
        .centered(),
    );
    f.render_widget(Paragraph::new(lines), inner);
}

fn run(terminal: &mut DefaultTerminal) -> std::io::Result<()> {
    let mut app = App::default();
    while !app.quit {
        app.refresh();
        terminal.draw(|f| app.draw(f))?;
        // Wait up to 500ms for a key; on timeout the loop re-polls the daemon,
        // which is what makes the countdown tick.
        if event::poll(Duration::from_millis(500))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            app.on_key(k.code);
        }
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    ratatui::run(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    #[test]
    fn rejects_empty_title() {
        let mut app = App {
            input: Some(Draft::default()),
            ..Default::default()
        };
        app.submit_title();
        assert!(app.input.is_some() && app.picker.is_none());
        app.input.as_mut().unwrap().buf = "  t ".into();
        app.submit_title();
        assert_eq!(app.pending.as_ref().unwrap().title, "t");
        assert!(matches!(app.picker.as_ref().unwrap().target, Target::Due));
    }

    #[test]
    fn finishing_pickers_asks_for_estimate() {
        let mut app = App {
            pending: Some(Pending {
                title: "t".into(),
                due: None,
                remind_before_mins: None,
            }),
            picker: Some(Picker {
                target: Target::Due,
                dt: dt(2026, 12, 28, 10, 0),
                field: 2,
            }),
            ..Default::default()
        };
        app.on_key(KeyCode::Char('n')); // no due date
        assert!(app.picker.is_none());
        assert!(app.input.as_ref().unwrap().estimate);
        app.input.as_mut().unwrap().buf = "abc".into();
        app.submit_estimate(); // not a number: stays on the prompt
        assert!(app.input.is_some() && app.msg.contains("whole number"));
    }

    #[test]
    fn bump_clamps_months_and_steps_minutes() {
        assert_eq!(bump(dt(2026, 1, 31, 9, 0), 1, 1), dt(2026, 2, 28, 9, 0));
        assert_eq!(bump(dt(2026, 12, 31, 9, 0), 2, 1), dt(2027, 1, 1, 9, 0));
        assert_eq!(bump(dt(2026, 1, 1, 9, 0), 4, 1), dt(2026, 1, 1, 9, 5));
        assert_eq!(bump(dt(2026, 1, 1, 0, 0), 3, -1), dt(2025, 12, 31, 23, 0));
    }

    #[test]
    fn reminder_after_due_is_rejected() {
        let mut app = App {
            pending: Some(Pending {
                title: "t".into(),
                due: Some(to_ts(dt(2026, 12, 28, 10, 0)).unwrap()),
                remind_before_mins: None,
            }),
            picker: Some(Picker {
                target: Target::Remind,
                dt: dt(2026, 12, 28, 11, 0),
                field: 3,
            }),
            ..Default::default()
        };
        app.confirm_picker();
        assert!(app.picker.is_some()); // stays open
        assert!(app.msg.contains("before the due time"));
    }

    #[test]
    fn picker_renders_calendar_and_time() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        let p = Picker {
            target: Target::Due,
            dt: dt(2026, 12, 28, 14, 30),
            field: 2,
        };
        term.draw(|f| draw_picker(f, &p, "")).unwrap();
        let screen: Vec<String> = term
            .backend()
            .buffer()
            .content()
            .chunks(60)
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
            .collect();
        let text = screen.join("\n");
        println!("{text}");
        assert!(text.contains("December 2026"));
        assert!(text.contains("2026-12-28   14:30"));
        // 1 Dec 2026 is a Tuesday -> first row starts under "Tu"
        let header = screen.iter().find(|l| l.contains("Mo Tu")).unwrap();
        let first = screen.iter().find(|l| l.contains(" 1  2  3")).unwrap();
        // "1" sits right under "Tu": same column as the T of "Tu" + 1
        assert_eq!(
            first.find('1').unwrap(),
            header.find("Tu").unwrap() + 1,
            "{text}"
        );
    }

    #[test]
    fn formats_countdown() {
        assert_eq!(mmss(0), "00:00");
        assert_eq!(mmss(1500), "25:00");
        assert_eq!(mmss(61), "01:01");
    }
}
