use std::time::Duration;

use gpui_kit::assets::IconName; // full Lucide catalog (1800+ icons)
use gpui_kit::component::date_picker::{DatePicker, DatePickerState, DateTime};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::time_field::TimePrecision;
use gpui_kit::component::{Icon, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::*;
use kairos_core::{
    Phase, Status, Task, TaskId, end_of_today, format_due, format_duration, local_ts,
    minutes_before, remind_at,
};
use kairos_proto::{Request, Response, send};

// Catppuccin Mocha
const BASE: u32 = 0x1e1e2e;
const MANTLE: u32 = 0x181825;
const CRUST: u32 = 0x11111b;
const SURFACE0: u32 = 0x313244;
const SURFACE1: u32 = 0x45475a;
const OVERLAY0: u32 = 0x6c7086;
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT0: u32 = 0xa6adc8;
const RED: u32 = 0xf38ba8;
const PEACH: u32 = 0xfab387;
const YELLOW: u32 = 0xf9e2af;
const GREEN: u32 = 0xa6e3a1;
const BLUE: u32 = 0x89b4fa;
const MAUVE: u32 = 0xcba6f7;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn mmss(secs: i64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// A color with transparency, for chip backgrounds.
fn tint(hex: u32, alpha: f32) -> Hsla {
    let mut h: Hsla = rgb(hex).into();
    h.a = alpha;
    h
}

fn status_color(s: Status) -> u32 {
    match s {
        Status::Todo => BLUE,
        Status::InProgress => YELLOW,
        Status::Blocked => RED,
        Status::Skipped => OVERLAY0,
        Status::Done => GREEN,
    }
}

/// Paint the Catppuccin Mocha palette over gpui-component's dark theme.
fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let c = |hex: u32| -> Hsla { rgb(hex).into() };
    Theme::update(cx, |t| {
        let k = &mut t.colors;
        k.background = c(BASE);
        k.foreground = c(TEXT);
        k.border = c(SURFACE1);
        k.input = c(SURFACE1);
        k.muted = c(SURFACE0);
        k.muted_foreground = c(SUBTEXT0);
        k.accent = c(SURFACE0);
        k.accent_foreground = c(TEXT);
        k.list = c(BASE);
        k.list_active = c(SURFACE0);
        k.secondary = c(SURFACE0);
        k.primary = c(MAUVE);
        k.primary_foreground = c(MANTLE);
        k.title_bar = c(MANTLE);
        k.sidebar = c(MANTLE);
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Inbox,
    Today,
    Upcoming,
    Completed,
}

impl View {
    const ALL: [View; 4] = [View::Inbox, View::Today, View::Upcoming, View::Completed];

    fn name(self) -> &'static str {
        match self {
            View::Inbox => "Inbox",
            View::Today => "Today",
            View::Upcoming => "Upcoming",
            View::Completed => "Completed",
        }
    }

    fn icon(self) -> IconName {
        match self {
            View::Inbox => IconName::Inbox,
            View::Today => IconName::Sun,
            View::Upcoming => IconName::Calendar,
            View::Completed => IconName::CircleCheck,
        }
    }

    fn matches(self, t: &Task, eod: i64) -> bool {
        let done = t.status == Status::Done;
        match self {
            View::Completed => done,
            _ if done => false,
            View::Inbox => true,
            View::Today => t.due_at.is_some_and(|d| d < eod),
            View::Upcoming => t.due_at.is_some_and(|d| d >= eod),
        }
    }
}

struct KairosApp {
    tasks: Vec<Task>, // every task, done included; views filter client-side
    timer: Option<(Phase, Option<i64>)>, // None = daemon unreachable
    tracking: Option<TaskId>, // task being time-tracked
    view: View,
    msg: String,
    title: Entity<InputState>,
    estimate: Entity<InputState>,
    due: Entity<DatePickerState>,
    remind: Entity<DatePickerState>,
}

/// Date + time (to the minute) picker state, shown like "28 Dec 2026, 14:30".
fn picker(window: &mut Window, cx: &mut Context<KairosApp>) -> Entity<DatePickerState> {
    cx.new(|cx| {
        DatePickerState::new(window, cx)
            .time_precision(TimePrecision::Minute)
            .date_format("%d %b %Y, %H:%M")
    })
}

/// Picker value -> unix timestamp (local time).
fn picked_ts(state: &Entity<DatePickerState>, cx: &App) -> Option<i64> {
    let dt = state.read(cx).date_time().start()?;
    local_ts(
        i32::from(dt.year()),
        dt.month() as u32,
        dt.day() as u32,
        dt.hour() as u32,
        dt.minute() as u32,
    )
}

impl KairosApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add a task…  press Enter"));
        let due = picker(window, cx);
        let remind = picker(window, cx);
        let estimate = cx.new(|cx| InputState::new(window, cx).placeholder("Estimate (min)"));

        // Enter in the title or estimate field adds the task.
        for input in [&title, &estimate] {
            cx.subscribe_in(input, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.add_task(window, cx);
                }
            })
            .detach();
        }

        // Poll the daemon twice a second (same approach as the TUI).
        cx.spawn(async move |this, cx| {
            loop {
                let _ = this.update(cx, |this, cx| {
                    this.refresh();
                    cx.notify();
                });
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
        })
        .detach();

        Self {
            tasks: vec![],
            timer: None,
            tracking: None,
            view: View::Inbox,
            msg: String::new(),
            title,
            estimate,
            due,
            remind,
        }
    }

    fn refresh(&mut self) {
        match (
            send(&Request::ListTasks { all: true }),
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
                self.timer = Some((phase, remaining));
                self.tracking = tracking;
            }
            (Err(e), _) | (_, Err(e)) => {
                self.timer = None;
                self.msg = e.to_string();
            }
            _ => self.msg = "unexpected reply from daemon".into(),
        }
    }

    fn act(&mut self, req: Request) {
        match send(&req) {
            Ok(Response::Failed(m)) => self.msg = m,
            Err(e) => self.msg = e.to_string(),
            Ok(_) => self.msg.clear(),
        }
        self.refresh();
    }

    fn add_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_owned();
        let due = picked_ts(&self.due, cx);
        let remind = picked_ts(&self.remind, cx);
        let est_text = self.estimate.read(cx).value().trim().to_owned();
        let estimate = if est_text.is_empty() {
            Ok(None)
        } else {
            est_text.parse::<u32>().map(Some)
        };

        // the reminder is picked as a time, stored as "minutes before due"
        let before = match (due, remind) {
            (_, None) => Ok(None),
            (None, Some(_)) => Err("pick a due date before setting a reminder"),
            (Some(d), Some(r)) => minutes_before(d, r)
                .map(Some)
                .ok_or("the reminder must be before the due time"),
        };

        match (title.is_empty(), before, estimate) {
            (true, _, _) => self.msg = "title can't be empty".into(),
            (_, Err(e), _) => self.msg = e.into(),
            (_, _, Err(_)) => self.msg = "estimate must be a whole number of minutes".into(),
            (false, Ok(remind_before_mins), Ok(estimate_mins)) => {
                self.act(Request::AddTask {
                    title,
                    due_at: due,
                    remind_before_mins,
                    estimate_mins,
                });
                for input in [&self.title, &self.estimate] {
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                for p in [&self.due, &self.remind] {
                    p.update(cx, |s, cx| {
                        s.set_date_time(DateTime::Single(None), window, cx)
                    });
                }
            }
        }
        cx.notify();
    }

    fn count(&self, view: View) -> usize {
        let eod = end_of_today();
        self.tasks.iter().filter(|t| view.matches(t, eod)).count()
    }

    // ---- sidebar -------------------------------------------------------

    fn nav_item(&self, view: View, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let active = self.view == view;
        div()
            .id(view.name())
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .when(active, |d| d.bg(rgb(SURFACE0)))
            .hover(|d| d.bg(rgb(SURFACE0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.view = view;
                cx.notify();
            }))
            .child(Icon::new(view.icon()).small().text_color(rgb(if active {
                MAUVE
            } else {
                OVERLAY0
            })))
            .child(
                div()
                    .flex_1()
                    .text_color(rgb(if active { TEXT } else { SUBTEXT0 }))
                    .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(view.name()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(OVERLAY0))
                    .child(self.count(view).to_string()),
            )
    }

    fn pill(
        id: impl Into<ElementId>,
        icon: Option<IconName>,
        label: &'static str,
        hex: u32,
        filled: bool,
    ) -> Stateful<Div> {
        let fg = if filled { MANTLE } else { hex };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .when(filled, |d| d.bg(rgb(hex)).text_color(rgb(MANTLE)))
            .when(!filled, |d| {
                d.border_1().border_color(rgb(hex)).text_color(rgb(hex))
            })
            .hover(|d| d.opacity(0.85))
            .when_some(icon, |d, i| {
                d.child(Icon::new(i).small().text_color(rgb(fg)))
            })
            .child(label)
    }

    fn timer_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (label, time, color) = match self.timer {
            None => ("daemon offline", "--:--".to_owned(), RED),
            Some((Phase::Idle, _)) => ("Pomodoro", "25:00".to_owned(), OVERLAY0),
            Some((p, rem)) => {
                let focus = matches!(p, Phase::Focus { .. });
                (
                    if focus { "Focus" } else { "Break" },
                    mmss(rem.unwrap_or(0)),
                    if focus { PEACH } else { GREEN },
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(rgb(CRUST))
            .border_1()
            .border_color(rgb(SURFACE0))
            .child(div().text_xs().text_color(rgb(SUBTEXT0)).child(label))
            .child(
                div()
                    .text_3xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(color))
                    .child(time),
            )
            .when_some(
                self.tracking
                    .and_then(|id| self.tasks.iter().find(|t| t.id == id)),
                |d, task| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(GREEN))
                            .child(Icon::new(IconName::Play).small().text_color(rgb(GREEN)))
                            .child(format!(
                                "{} · {}",
                                task.title,
                                format_duration(task.spent_secs)
                            )),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Self::pill("start", Some(IconName::Play), "Start", MAUVE, true).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.act(Request::StartTimer);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        Self::pill("stop", Some(IconName::Square), "Stop", SUBTEXT0, false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.act(Request::StopTimer);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let items: Vec<_> = View::ALL.iter().map(|v| self.nav_item(*v, cx)).collect();
        div()
            .w(px(240.))
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .p_3()
            .bg(rgb(MANTLE))
            .border_r_1()
            .border_color(rgb(SURFACE0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .mb_2()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(MAUVE))
                            .child("Kairos"),
                    )
                    .children(items),
            )
            .child(self.timer_card(cx))
    }

    // ---- main ----------------------------------------------------------

    fn chip(icon: IconName, text: String, hex: u32) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_0p5()
            .rounded_full()
            .text_xs()
            .bg(tint(hex, 0.15))
            .text_color(rgb(hex))
            .child(Icon::new(icon).xsmall().text_color(rgb(hex)))
            .child(text)
    }

    fn task_row(&self, task: &Task, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = task.id;
        let done = task.status == Status::Done;

        let mut chips = div().flex().items_center().gap_2();
        if task.status != Status::Todo && !done {
            let icon = match task.status {
                Status::InProgress => IconName::Loader,
                Status::Blocked => IconName::Ban,
                Status::Skipped => IconName::SkipForward,
                _ => IconName::CircleDot,
            };
            chips = chips.child(Self::chip(
                icon,
                task.status.as_str().replace('_', " "),
                status_color(task.status),
            ));
        }
        if task.spent_secs > 0 || task.estimate_mins.is_some() {
            // green while under the estimate, peach near it, red once over
            let (text, hex) = match task.estimate_mins {
                None => (format_duration(task.spent_secs), SUBTEXT0),
                Some(e) => {
                    let used = task.spent_secs as f64 / (f64::from(e.max(1)) * 60.0);
                    let hex = if used > 1.0 {
                        RED
                    } else if used > 0.8 {
                        PEACH
                    } else {
                        GREEN
                    };
                    (format!("{} / {e}m", format_duration(task.spent_secs)), hex)
                }
            };
            chips = chips.child(Self::chip(IconName::Timer, text, hex));
        }
        if let Some(d) = task.due_at {
            // show the actual date/time; color alone signals urgency
            let mins = (d - now()).div_euclid(60);
            let hex = match mins {
                _ if done => OVERLAY0,
                m if m < 0 => RED,
                m if m < 60 => PEACH,
                _ => BLUE,
            };
            chips = chips.child(Self::chip(IconName::CalendarClock, format_due(d), hex));
            if let Some(r) = task.remind_before_mins {
                let icon = if task.reminded {
                    IconName::BellRing
                } else {
                    IconName::Bell
                };
                chips = chips.child(Self::chip(icon, format_due(remind_at(d, r)), MAUVE));
            }
        }

        // circular checkbox: click to complete
        let check = div()
            .id(SharedString::from(format!("check-{id}")))
            .size(px(20.))
            .flex_none()
            .rounded_full()
            .border_2()
            .border_color(rgb(if done { GREEN } else { OVERLAY0 }))
            .when(done, |d| d.bg(rgb(GREEN)))
            .when(!done, |d| {
                d.cursor_pointer()
                    .hover(|d| d.border_color(rgb(GREEN)).bg(tint(GREEN, 0.2)))
            })
            .when(!done, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.act(Request::DoneTask { id });
                    cx.notify();
                }))
            });

        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_3()
            .rounded_lg()
            .border_b_1()
            .border_color(rgb(SURFACE0))
            .hover(|d| d.bg(tint(SURFACE0, 0.6)))
            .child(check)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_color(rgb(if done { OVERLAY0 } else { TEXT }))
                            .when(done, |d| d.line_through())
                            .child(task.title.clone()),
                    )
                    .child(chips),
            )
            .when(!done, |d| {
                let tracked = self.tracking == Some(id);
                d.child(
                    Self::pill(
                        SharedString::from(format!("track-{id}")),
                        Some(if tracked {
                            IconName::Pause
                        } else {
                            IconName::Play
                        }),
                        if tracked { "Tracking" } else { "Track" },
                        GREEN,
                        tracked,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = if this.tracking == Some(id) {
                            None
                        } else {
                            Some(id)
                        };
                        this.act(Request::Track { id: next });
                        cx.notify();
                    })),
                )
            })
    }

    fn quick_add(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(rgb(MANTLE))
            .border_1()
            .border_color(rgb(SURFACE1))
            .child(Input::new(&self.title))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().child(
                            DatePicker::new(&self.due)
                                .placeholder("Due date & time")
                                .cleanable(true),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            DatePicker::new(&self.remind)
                                .placeholder("Remind at (date & time)")
                                .cleanable(true),
                        ),
                    )
                    .child(div().w(px(130.)).child(Input::new(&self.estimate)))
                    .child(
                        Self::pill("add", Some(IconName::Plus), "Add task", MAUVE, true)
                            .on_click(cx.listener(|this, _, window, cx| this.add_task(window, cx))),
                    ),
            )
    }
}

impl Render for KairosApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let eod = end_of_today();
        let view = self.view;
        let visible: Vec<Task> = self
            .tasks
            .iter()
            .filter(|t| view.matches(t, eod))
            .cloned()
            .collect();
        let empty = visible.is_empty();
        let rows: Vec<_> = visible.iter().map(|t| self.task_row(t, cx)).collect();
        let sidebar = self.sidebar(cx);
        let quick_add = self.quick_add(cx);

        div()
            .size_full()
            .flex()
            .bg(rgb(BASE))
            .text_color(rgb(TEXT))
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_8()
                    .py_6()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_3()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(view.name()),
                            )
                            .child(
                                div()
                                    .text_color(rgb(OVERLAY0))
                                    .child(format!("{} tasks", rows.len())),
                            ),
                    )
                    .child(quick_add)
                    .child(
                        div()
                            .id("tasks")
                            .flex_1()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .children(rows)
                            .when(empty, |d| {
                                d.items_center()
                                    .justify_center()
                                    .text_color(rgb(OVERLAY0))
                                    .child("Nothing here — enjoy the quiet.")
                            }),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .text_sm()
                            .text_color(rgb(RED))
                            .child(self.msg.clone()),
                    ),
            )
    }
}

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        apply_theme(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| KairosApp::new(window, cx))
        })
        .detach();
        cx.activate(true);
    });
}
