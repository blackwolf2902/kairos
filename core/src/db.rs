use std::path::Path;

use rusqlite::{Connection, Row, types::Type};
use uuid::Uuid;

use crate::{Error, Result};

/// Bumped whenever the schema changes; stored in `PRAGMA user_version`.
const SCHEMA_VERSION: i32 = 2;

pub const MAX_TITLE_CHARS: usize = 500;
/// 30 days: anything larger is almost certainly a typo.
pub const MAX_ESTIMATE_MINS: u32 = 60 * 24 * 30;
/// One year.
pub const MAX_REMIND_MINS: u32 = 60 * 24 * 365;

const CREATE_TASKS: &str = "
    CREATE TABLE tasks (
        id                  TEXT PRIMARY KEY NOT NULL,
        title               TEXT NOT NULL,
        notes               TEXT NOT NULL DEFAULT '',
        status              TEXT NOT NULL DEFAULT 'todo',
        due_at              INTEGER,
        remind_before_mins  INTEGER,
        reminded            INTEGER NOT NULL DEFAULT 0,
        estimate_mins       INTEGER,
        spent_secs          INTEGER NOT NULL DEFAULT 0
    );";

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
    pub id: Uuid,
    pub title: String,
    pub notes: String,
    pub status: Status,
    pub due_at: Option<i64>, // before when the task has to be done
    pub remind_before_mins: Option<u32>, // minutes before due_at
    pub reminded: bool,      // does the reminder sent or not
    pub estimate_mins: Option<u32>, // planned effort
    pub spent_secs: i64,     // tracked effort so far
}

pub struct Db {
    conn: Connection,
}

fn check_estimate(mins: Option<u32>) -> Result<()> {
    match mins {
        Some(m) if m > MAX_ESTIMATE_MINS => Err(Error::Invalid("estimate is too large")),
        _ => Ok(()),
    }
}

/// Read the UUID stored as text in column `idx`.
fn read_id(row: &Row<'_>, idx: usize) -> rusqlite::Result<Uuid> {
    let text: String = row.get(idx)?;
    Uuid::parse_str(&text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(e)))
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        // WAL: readers never block the writer, and a crash can't corrupt the file.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Bring any older database up to `SCHEMA_VERSION`, atomically.
    fn migrate(conn: &mut Connection) -> Result<()> {
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        let tx = conn.transaction()?;
        let has_tasks: bool = tx.query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'tasks'",
            [],
            |r| r.get(0),
        )?;
        if has_tasks {
            Self::upgrade_integer_ids(&tx)?;
        } else {
            tx.execute_batch(CREATE_TASKS)?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(())
    }

    /// Schema 0/1 -> 2: integer ids become UUIDs, keeping the original order.
    fn upgrade_integer_ids(tx: &rusqlite::Transaction<'_>) -> Result<()> {
        // Schema 0 predates time tracking: add its columns first.
        for (col, ddl) in [
            (
                "estimate_mins",
                "ALTER TABLE tasks ADD COLUMN estimate_mins INTEGER",
            ),
            (
                "spent_secs",
                "ALTER TABLE tasks ADD COLUMN spent_secs INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            let has: bool = tx.query_row(
                "SELECT COUNT(*) > 0 FROM pragma_table_info('tasks') WHERE name = ?1",
                [col],
                |r| r.get(0),
            )?;
            if !has {
                tx.execute(ddl, [])?;
            }
        }
        tx.execute_batch("ALTER TABLE tasks RENAME TO tasks_old;")?;
        tx.execute_batch(CREATE_TASKS)?;
        let old_ids = tx
            .prepare("SELECT id FROM tasks_old ORDER BY id")?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for old in old_ids {
            tx.execute(
                "INSERT INTO tasks (id, title, notes, status, due_at, remind_before_mins,
                                    reminded, estimate_mins, spent_secs)
                 SELECT ?1, title, notes, status, due_at, remind_before_mins,
                        reminded, estimate_mins, spent_secs
                 FROM tasks_old WHERE id = ?2",
                rusqlite::params![Uuid::new_v4().to_string(), old],
            )?;
        }
        tx.execute_batch("DROP TABLE tasks_old;")?;
        Ok(())
    }

    pub fn add(
        &self,
        title: &str,
        due_at: Option<i64>,
        remind_before_mins: Option<u32>,
        estimate_mins: Option<u32>,
    ) -> Result<Task> {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::Invalid("title can't be empty"));
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(Error::Invalid("title is too long"));
        }
        if remind_before_mins.is_some_and(|m| m > MAX_REMIND_MINS) {
            return Err(Error::Invalid("reminder is too far before the due date"));
        }
        if remind_before_mins.is_some() && due_at.is_none() {
            return Err(Error::Invalid("a reminder needs a due date"));
        }
        check_estimate(estimate_mins)?;

        let id = Uuid::new_v4();
        self.conn.execute(
            "INSERT INTO tasks (id, title, due_at, remind_before_mins, estimate_mins)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                id.to_string(),
                title,
                due_at,
                remind_before_mins,
                estimate_mins
            ],
        )?;
        Ok(Task {
            id,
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
    pub fn add_spent(&self, id: Uuid, secs: i64) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tasks SET spent_secs = spent_secs + ?1 WHERE id = ?2",
            rusqlite::params![secs, id.to_string()],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(id));
        }
        Ok(())
    }

    pub fn set_estimate(&self, id: Uuid, mins: Option<u32>) -> Result<()> {
        check_estimate(mins)?;
        let changed = self.conn.execute(
            "UPDATE tasks SET estimate_mins = ?1 WHERE id = ?2",
            rusqlite::params![mins, id.to_string()],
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

    pub fn mark_reminded(&self, id: Uuid) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET reminded = 1 WHERE id = ?1",
            [id.to_string()],
        )?;
        Ok(())
    }

    pub fn list(&self, include_done: bool) -> Result<Vec<Task>> {
        // rowid = insertion order, so tasks keep the order they were created in
        let mut stmt = self.conn.prepare(
            "SELECT id, title, notes, status, due_at, remind_before_mins, reminded,
                    estimate_mins, spent_secs
             FROM tasks WHERE (?1 OR status != 'done') ORDER BY rowid",
        )?;

        let tasks = stmt
            .query_map([include_done], |row| {
                let status_text: String = row.get(3)?;
                let reminded: i64 = row.get(6)?;
                Ok(Task {
                    id: read_id(row, 0)?,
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

    pub fn done(&self, id: Uuid) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tasks SET status = ?1 WHERE id = ?2",
            rusqlite::params![Status::Done.as_str(), id.to_string()],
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
            Status::Skipped,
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
    fn add_validates_input() {
        let db = Db::open_in_memory().unwrap();
        assert!(matches!(
            db.add("   ", None, None, None),
            Err(Error::Invalid(_))
        ));
        let long = "x".repeat(MAX_TITLE_CHARS + 1);
        assert!(matches!(
            db.add(&long, None, None, None),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            db.add("x", None, None, Some(MAX_ESTIMATE_MINS + 1)),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            db.add("x", None, Some(5), None),
            Err(Error::Invalid(_))
        ));
        assert_eq!(
            db.add("  padded  ", None, None, None).unwrap().title,
            "padded"
        );
        assert_eq!(db.list(true).unwrap().len(), 1); // rejected adds stored nothing
    }

    #[test]
    fn ids_are_unique_and_list_keeps_creation_order() {
        let db = Db::open_in_memory().unwrap();
        let a = db.add("a", None, None, None).unwrap();
        let b = db.add("b", None, None, None).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(db.list(false).unwrap(), vec![a, b]);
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
        let missing = Uuid::new_v4();
        assert!(matches!(db.add_spent(missing, 0), Err(Error::NotFound(id)) if id == missing));
        assert!(matches!(
            db.set_estimate(missing, None),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn pre_time_tracking_database_is_migrated() {
        // a table as it looked before time tracking existed, with rows in it
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL,
             notes TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'todo',
             due_at INTEGER, remind_before_mins INTEGER, reminded INTEGER NOT NULL DEFAULT 0);
             INSERT INTO tasks (title) VALUES ('old');
             INSERT INTO tasks (title, status) VALUES ('older', 'done');",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        let all = db.list(true).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (
                all[0].title.as_str(),
                all[0].spent_secs,
                all[0].estimate_mins
            ),
            ("old", 0, None)
        );
        assert_eq!(all[1].status, Status::Done);
        Db::init(db.conn).unwrap(); // running init again must not fail
    }

    #[test]
    fn integer_id_database_is_migrated_to_uuids() {
        // schema 1: integer ids plus time tracking columns
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL,
             notes TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'todo',
             due_at INTEGER, remind_before_mins INTEGER, reminded INTEGER NOT NULL DEFAULT 0,
             estimate_mins INTEGER, spent_secs INTEGER NOT NULL DEFAULT 0);
             INSERT INTO tasks (title, due_at, estimate_mins, spent_secs) VALUES ('first', 50, 30, 120);
             INSERT INTO tasks (title) VALUES ('second');",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        let all = db.list(true).unwrap();
        let titles: Vec<_> = all.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["first", "second"]); // order survives
        assert_ne!(all[0].id, all[1].id);
        assert_eq!(
            (all[0].due_at, all[0].estimate_mins, all[0].spent_secs),
            (Some(50), Some(30), 120)
        );
        let version: i32 = db
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn done_unknown_id_errors() {
        let db = Db::open_in_memory().unwrap();
        assert!(matches!(db.done(Uuid::new_v4()), Err(Error::NotFound(_))));
    }
}
