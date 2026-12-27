use kairos_core::{Db, Pomodoro, TaskId};
use kairos_proto::{Request, Response};

pub struct State {
    pub db: Db,
    pub pomo: Pomodoro,
    /// Task being time-tracked and the timestamp up to which its time is already saved.
    pub tracking: Option<(TaskId, i64)>,
}

impl State {
    pub fn new(db: Db, pomo: Pomodoro) -> Self {
        Self {
            db,
            pomo,
            tracking: None,
        }
    }

    /// Save the time elapsed on the tracked task since the last flush. Called every
    /// second by the daemon and before anything that reads or changes tracking, so
    /// the stored total is never more than a second behind.
    pub fn flush(&mut self, now: i64) {
        if let Some((id, since)) = self.tracking {
            let elapsed = (now - since).max(0);
            // a task that no longer exists can't be tracked: drop it
            self.tracking = self.db.add_spent(id, elapsed).ok().map(|()| (id, now));
        }
    }
}

pub fn handle(state: &mut State, req: Request, now: i64) -> Response {
    match req {
        Request::AddTask {
            title,
            due_at,
            remind_before_mins,
            estimate_mins,
        } => match state
            .db
            .add(&title, due_at, remind_before_mins, estimate_mins)
        {
            Ok(t) => Response::Task(t),
            Err(e) => Response::Failed(e.to_string()),
        },
        Request::ListTasks { all } => {
            state.flush(now);
            match state.db.list(all) {
                Ok(v) => Response::Tasks(v),
                Err(e) => Response::Failed(e.to_string()),
            }
        }
        Request::DoneTask { id } => {
            state.flush(now);
            if state.tracking.is_some_and(|(t, _)| t == id) {
                state.tracking = None;
            }
            match state.db.done(id) {
                Ok(()) => Response::Ack,
                Err(e) => Response::Failed(e.to_string()),
            }
        }
        Request::SetEstimate { id, mins } => match state.db.set_estimate(id, mins) {
            Ok(()) => Response::Ack,
            Err(e) => Response::Failed(e.to_string()),
        },
        Request::Track { id } => {
            state.flush(now); // close out the previous task first
            match id {
                None => {
                    state.tracking = None;
                    Response::Ack
                }
                // add_spent(id, 0) doubles as an "exists?" check
                Some(id) => match state.db.add_spent(id, 0) {
                    Ok(()) => {
                        state.tracking = Some((id, now));
                        Response::Ack
                    }
                    Err(e) => Response::Failed(e.to_string()),
                },
            }
        }
        Request::StartTimer => {
            state.pomo.start(now);
            timer(state, now)
        }
        Request::StopTimer => {
            state.pomo.stop();
            Response::Ack
        }
        Request::TimerStatus => timer(state, now),
    }
}

fn timer(state: &State, now: i64) -> Response {
    Response::Timer {
        phase: state.pomo.phase(),
        remaining: state.pomo.remaining(now),
        tracking: state.tracking.map(|(id, _)| id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_core::Phase;

    fn state() -> State {
        State::new(Db::open_in_memory().unwrap(), Pomodoro::new(25, 5))
    }

    fn add(s: &mut State, title: &str) -> TaskId {
        let req = Request::AddTask {
            title: title.into(),
            due_at: None,
            remind_before_mins: None,
            estimate_mins: None,
        };
        match handle(s, req, 0) {
            Response::Task(t) => t.id,
            other => panic!("expected Task, got {other:?}"),
        }
    }

    fn spent(s: &mut State, now: i64) -> Vec<i64> {
        match handle(s, Request::ListTasks { all: true }, now) {
            Response::Tasks(v) => v.iter().map(|t| t.spent_secs).collect(),
            other => panic!("expected Tasks, got {other:?}"),
        }
    }

    #[test]
    fn add_then_list() {
        let mut s = state();
        let id = add(&mut s, "a");
        let listed = handle(&mut s, Request::ListTasks { all: false }, 0);
        match listed {
            Response::Tasks(v) => assert_eq!((v.len(), v[0].id), (1, id)),
            other => panic!("expected Tasks, got {other:?}"),
        }
    }

    #[test]
    fn done_unknown_id_fails() {
        let mut s = state();
        let r = handle(
            &mut s,
            Request::DoneTask {
                id: TaskId::new_v4(),
            },
            0,
        );
        assert!(matches!(r, Response::Failed(_)));
    }

    #[test]
    fn invalid_task_is_rejected_with_a_message() {
        let mut s = state();
        let req = Request::AddTask {
            title: "  ".into(),
            due_at: None,
            remind_before_mins: None,
            estimate_mins: None,
        };
        assert!(matches!(handle(&mut s, req, 0), Response::Failed(m) if m.contains("title")));
    }

    #[test]
    fn start_timer_reports_focus() {
        let mut s = state();
        let r = handle(&mut s, Request::StartTimer, 1000);
        assert_eq!(
            r,
            Response::Timer {
                phase: Phase::Focus { ends_at: 2500 },
                remaining: Some(1500),
                tracking: None,
            }
        );
    }

    #[test]
    fn tracking_accumulates_time() {
        let mut s = state();
        let id = add(&mut s, "a");
        handle(&mut s, Request::Track { id: Some(id) }, 100);
        assert_eq!(spent(&mut s, 160), vec![60]); // listing flushes up to "now"
        assert_eq!(spent(&mut s, 160), vec![60]); // and never counts the same time twice
        handle(&mut s, Request::Track { id: None }, 200);
        assert_eq!(spent(&mut s, 999), vec![100]); // stopped: nothing more accrues
    }

    #[test]
    fn switching_task_splits_time() {
        let mut s = state();
        let (a, b) = (add(&mut s, "a"), add(&mut s, "b"));
        handle(&mut s, Request::Track { id: Some(a) }, 0);
        handle(&mut s, Request::Track { id: Some(b) }, 30);
        assert_eq!(spent(&mut s, 50), vec![30, 20]);
        let r = handle(&mut s, Request::TimerStatus, 50);
        assert!(matches!(r, Response::Timer { tracking: Some(t), .. } if t == b));
    }

    #[test]
    fn done_stops_tracking_and_unknown_task_is_rejected() {
        let mut s = state();
        let id = add(&mut s, "a");
        assert!(matches!(
            handle(
                &mut s,
                Request::Track {
                    id: Some(TaskId::new_v4())
                },
                0
            ),
            Response::Failed(_)
        ));
        handle(&mut s, Request::Track { id: Some(id) }, 0);
        handle(&mut s, Request::DoneTask { id }, 40);
        assert_eq!(s.tracking, None);
        assert_eq!(spent(&mut s, 500), vec![40]);
    }
}
