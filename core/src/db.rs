use std::path::Path;

use rusqlite::Connection;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Copy, serde::Serialize, serde::Deserialize)]
pub enum Status {
    Todo,
    InProgress,
    Blocked,
    Skipped,
    Done,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Todo => "todo",
            Status::InProgress => "in_progress",
            Status::Blocked => "blocked",
            Status::Skipped => "skipped",
            Status::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Status> {
        match s {
            "todo" => Some(Status::Todo),
            "in_progress" => Some(Status::InProgress),
            "blocked" => Some(Status::Blocked),
            "skipped" => Some(Status::Skipped),
            "done" => Some(Status::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub notes: String,
    pub status: Status,
    pub due_at: Option<i64>, // before when the task has to be done
    pub remind_before_mins: Option<u32>, // minutes before due_at
    pub reminded: bool,      // does the reminder sent or not
    pub estimate_mins: Option<u32>, // planned effort
    pub spent_secs: i64,            // tracked effort so far
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS tasks (
            id                  INTEGER PRIMARY KEY,
            title               TEXT NOT NULL,
            notes               TEXT NOT NULL DEFAULT '',
            status              TEXT NOT NULL DEFAULT 'todo',
            due_at              INTEGER,
            remind_before_mins  INTEGER,
            reminded            INTEGER NOT NULL DEFAULT 0
            );",
        )?;
        // Databases created before time tracking lack these columns: add them in place.
        for (col, ddl) in [
            ("estimate_mins", "ALTER TABLE tasks ADD COLUMN estimate_mins INTEGER"),
            (
                "spent_secs",
                "ALTER TABLE tasks ADD COLUMN spent_secs INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            let has: bool = conn.query_row(
                "SELECT COUNT(*) > 0 FROM pragma_table_info('tasks') WHERE name = ?1",
                [col],
                |r| r.get(0),
            )?;
            if !has {
                conn.execute(ddl, [])?;
            }
        }
        Ok(Self { conn })
    }

    pub fn add(
        &self,
        title: &str,
        due_at: Option<i64>,
        remind_before_mins: Option<u32>,
        estimate_mins: Option<u32>,
    ) -> Result<Task> {
        self.conn.execute(
            "INSERT INTO tasks (title, due_at, remind_before_mins, estimate_mins) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![title, due_at, remind_before_mins, estimate_mins],
        )?;
        Ok(Task {
            id: self.conn.last_insert_rowid(),
            title: title.to_owned(),
            notes: String::new(),
            status: Status::Todo,
            due_at,
            remind_before_mins,
            reminded: false,
            estimate_mins,
            spent_secs: 0,
        })
    }

    /// Add tracked time to a task. `secs == 0` just checks the task exists.
    pub fn add_spent(&self, id: i64, secs: i64) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tasks SET spent_secs = spent_secs + ?1 WHERE id = ?2",
            rusqlite::params![secs, id],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(id));
        }
        Ok(())
    }

    pub fn set_estimate(&self, id: i64, mins: Option<u32>) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tasks SET estimate_mins = ?1 WHERE id = ?2",
            rusqlite::params![mins, id],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(id));
        }
        Ok(())
    }

    /// Tasks whose reminder time (due_at - remind_before) has passed and that
    /// haven't been reminded yet. Done/skipped tasks are ignored.
    pub fn due_reminders(&self, now: i64) -> Result<Vec<Task>> {
        Ok(self
            .list(false)?
            .into_iter()
            .filter(|t| {
                !t.reminded
                    && t.status != Status::Skipped
                    && matches!(
                        (t.due_at, t.remind_before_mins),
                        (Some(due), Some(m)) if due - i64::from(m) * 60 <= now
                    )
            })
            .collect())
    }

    pub fn mark_reminded(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE tasks SET reminded = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn list(&self, include_done: bool) -> Result<Vec<Task>> {
        let mut sql_stmt = self.conn.prepare("SELECT id, title, notes, status, due_at, remind_before_mins, reminded, estimate_mins, spent_secs FROM tasks WHERE (?1 OR status != 'done') ORDER BY id",)?;

        let tasks = sql_stmt
            .query_map([include_done], |row| {
                let status_text: String = row.get(3)?;
                let reminded: i64 = row.get(6)?;
                Ok(Task {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    notes: row.get(2)?,
                    status: Status::parse(&status_text).unwrap_or(Status::Todo),
                    due_at: row.get(4)?,
                    remind_before_mins: row.get(5)?,
                    reminded: reminded != 0,
                    estimate_mins: row.get(7)?,
                    spent_secs: row.get(8)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(tasks)
    }

    pub fn done(&self, id: i64) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tasks SET status = ?1 WHERE id = ?2",
            rusqlite::params![Status::Done.as_str(), id],
        )?;

        if changed == 0 {
            return Err(Error::NotFound(id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips() {
        for s in [
            Status::Todo,
            Status::InProgress,
            Status::Blocked,
            Status::Done,
        ] {
            assert_eq!(Status::parse(s.as_str()), Some(s));
        }
        assert_eq!(Status::parse("nope"), None);
    }

    #[test]
    fn add_returns_defaults() {
        let db = Db::open_in_memory().unwrap();
        let t = db.add("write rust", None, None, None).unwrap();
        assert_eq!(t.title, "write rust");
        assert_eq!(t.status, Status::Todo);
        assert_eq!(t.due_at, None);
        assert!(!t.reminded);
    }

    #[test]
    fn list_returns_what_add_created() {
        let db = Db::open_in_memory().unwrap();
        let a = db.add("a", None, None, None).unwrap();
        assert_eq!(db.list(false).unwrap(), vec![a]);
    }

    #[test]
    fn reminder_fires_once_when_window_opens() {
        let db = Db::open_in_memory().unwrap();
        // due at t=1000, remind 10 min (600s) before -> fires from t=400
        let t = db.add("x", Some(1000), Some(10), None).unwrap();
        assert!(db.due_reminders(399).unwrap().is_empty());
        assert_eq!(db.due_reminders(400).unwrap(), vec![t.clone()]);
        db.mark_reminded(t.id).unwrap();
        assert!(db.due_reminders(500).unwrap().is_empty());
    }

    #[test]
    fn done_hides_task_unless_all() {
        let db = Db::open_in_memory().unwrap();
        let a = db.add("a", None, None, None).unwrap();
        let b = db.add("b", None, None, None).unwrap();

        db.done(a.id).unwrap();

        assert_eq!(db.list(false).unwrap(), vec![b]);
        let all = db.list(true).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].status, Status::Done);
    }

    #[test]
    fn spent_and_estimate_accumulate() {
        let db = Db::open_in_memory().unwrap();
        let t = db.add("x", None, None, Some(30)).unwrap();
        assert_eq!(t.estimate_mins, Some(30));
        db.add_spent(t.id, 90).unwrap();
        db.add_spent(t.id, 30).unwrap();
        db.set_estimate(t.id, Some(60)).unwrap();
        let got = &db.list(true).unwrap()[0];
        assert_eq!((got.spent_secs, got.estimate_mins), (120, Some(60)));
        assert!(matches!(db.add_spent(999, 0), Err(Error::NotFound(999))));
        assert!(matches!(db.set_estimate(999, None), Err(Error::NotFound(999))));
    }

    #[test]
    fn old_database_is_migrated() {
        // a table as it looked before time tracking existed, with one row in it
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL,
             notes TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'todo',
             due_at INTEGER, remind_before_mins INTEGER, reminded INTEGER NOT NULL DEFAULT 0);
             INSERT INTO tasks (title) VALUES ('old');",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        let t = &db.list(true).unwrap()[0];
        assert_eq!((t.title.as_str(), t.spent_secs, t.estimate_mins), ("old", 0, None));
        Db::init(db.conn).unwrap(); // running init again must not fail
    }

    #[test]
    fn done_unknown_id_errors() {
        let db = Db::open_in_memory().unwrap();
        assert!(matches!(db.done(999), Err(Error::NotFound(999))));
    }
}
