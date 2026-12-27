#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    Idle,
    Focus { ends_at: i64 },
    Break { ends_at: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    FocusEnded,
    BreakEnded,
}

pub struct Pomodoro {
    phase: Phase,
    focus_secs: i64,
    break_secs: i64,
}

impl Pomodoro {
    pub fn new(focus_mins: i64, break_mins: i64) -> Self {
        Self {
            phase: Phase::Idle,
            focus_secs: focus_mins * 60,
            break_secs: break_mins * 60,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn start(&mut self, now: i64) {
        if self.phase == Phase::Idle {
            self.phase = Phase::Focus {
                ends_at: now + self.focus_secs,
            };
        }
    }

    pub fn stop(&mut self) {
        self.phase = Phase::Idle;
    }

    pub fn remaining(&self, now: i64) -> Option<i64> {
        match self.phase {
            Phase::Idle => None,
            Phase::Focus { ends_at } | Phase::Break { ends_at } => Some((ends_at - now).max(0)),
        }
    }

    pub fn tick(&mut self, now: i64) -> Option<Event> {
        match self.phase {
            Phase::Focus { ends_at } if now >= ends_at => {
                self.phase = Phase::Break {
                    ends_at: now + self.break_secs,
                };
                Some(Event::FocusEnded)
            }
            Phase::Break { ends_at } if now >= ends_at => {
                self.phase = Phase::Idle;
                Some(Event::BreakEnded)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_enters_focus() {
        let mut p = Pomodoro::new(25, 5);
        assert_eq!(p.phase(), Phase::Idle);
        p.start(1000);
        assert_eq!(
            p.phase(),
            Phase::Focus {
                ends_at: 1000 + 25 * 60
            }
        );
    }

    #[test]
    fn remaining_counts_down() {
        let mut p = Pomodoro::new(25, 5);
        assert_eq!(p.remaining(0), None);
        p.start(1000);
        assert_eq!(p.remaining(1000), Some(1500));
        assert_eq!(p.remaining(1060), Some(1440));
        assert_eq!(p.remaining(9999), Some(0));
    }

    #[test]
    fn tick_before_end_does_nothing() {
        let mut p = Pomodoro::new(25, 5);
        p.start(1000);
        assert_eq!(p.tick(1001), None);
        assert_eq!(p.phase(), Phase::Focus { ends_at: 2500 });
    }

    #[test]
    fn full_cycle() {
        let mut p = Pomodoro::new(25, 5);
        p.start(0);
        assert_eq!(p.tick(1500), Some(Event::FocusEnded));
        assert_eq!(
            p.phase(),
            Phase::Break {
                ends_at: 1500 + 300
            }
        );
        assert_eq!(p.tick(1800), Some(Event::BreakEnded));
        assert_eq!(p.phase(), Phase::Idle);
    }

    #[test]
    fn stop_resets_to_idle() {
        let mut p = Pomodoro::new(25, 5);
        p.start(0);
        p.stop();
        assert_eq!(p.phase(), Phase::Idle);
    }
}
