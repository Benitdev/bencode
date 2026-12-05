//! The threads Settings › General › "Archive old threads" may archive
//! (BenCode's own; MonoCode archives by hand only): no new message since a
//! cutoff, not archived yet, and nothing that marks them as still wanted.
//! The app filters what only it knows (a running turn, an open tab, a Bot's
//! conversation) and passes those ids in, so a sweep never stalls on them.

use anyhow::Result;
use rusqlite::params;

use super::AppDb;

impl AppDb {
    /// Up to `limit` unarchived thread ids last updated before `cutoff_ms`,
    /// oldest first, leaving out `keep`, pinned threads, unsent drafts,
    /// Inbox asks, a Bot's ticket or PR chats, orchestration leads and
    /// workers, threads in flight at the last quit and threads with a
    /// reminder still to fire.
    pub fn stale_session_ids(
        &self,
        cutoff_ms: i64,
        keep: &[String],
        limit: usize,
    ) -> Result<Vec<String>> {
        let keep = serde_json::to_string(keep)?;
        let mut stmt = self.conn.prepare(
            "SELECT id FROM sessions s
             WHERE updated_at < ?1
               AND archived = 0
               AND pinned = 0
               AND is_draft = 0
               AND inbox_ask IS NULL
               AND bot_item_chat_json IS NULL
               AND id NOT IN (SELECT value FROM json_each(?2))
               AND NOT EXISTS (SELECT 1 FROM orchestration_workers w WHERE w.session_id = s.id)
               AND NOT EXISTS (SELECT 1 FROM orchestration_runs r WHERE r.lead_id = s.id)
               AND NOT EXISTS (SELECT 1 FROM in_flight_sessions f WHERE f.session_id = s.id)
               AND NOT EXISTS (SELECT 1 FROM session_reminders m
                               WHERE m.session_id = s.id AND m.fired_at IS NULL)
             ORDER BY updated_at ASC
             LIMIT ?3",
        )?;
        let ids = stmt
            .query_map(params![cutoff_ms, keep, limit as i64], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Archives every thread in `ids`, in one transaction.
    pub fn archive_sessions(&self, ids: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE sessions SET archived = 1 WHERE id = ?1")?;
            for id in ids {
                stmt.execute(params![id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Block, SessionRow};

    fn db_with(rows: &[(&str, i64)]) -> AppDb {
        let db = AppDb::open_in_memory().unwrap();
        for (id, updated_at) in rows {
            let session = SessionRow {
                id: id.to_string(),
                title: format!("T {id}"),
                cwd: "/p".into(),
                harness: "claude".into(),
                created_at: *updated_at,
                updated_at: *updated_at,
                blocks: vec![Block::new("b", "user", "hi").into()],
                ..Default::default()
            };
            db.upsert_session(&session).unwrap();
            // A save stamps its own time; the test wants the given one.
            db.conn
                .execute(
                    "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
                    params![updated_at, id],
                )
                .unwrap();
        }
        db
    }

    #[test]
    fn only_old_threads_nothing_still_wants_are_stale() {
        let db = db_with(&[
            ("old", 100),
            ("older", 50),
            ("new", 5_000),
            ("archived", 100),
            ("kept", 10),
            ("pinned", 100),
            ("draft", 100),
            ("ask", 100),
            ("item", 100),
            ("worker", 100),
            ("lead", 100),
            ("flight", 100),
            ("remind", 100),
            ("fired", 100),
        ]);
        let exec = |sql: &str| db.conn.execute_batch(sql).unwrap();
        exec("UPDATE sessions SET archived = 1 WHERE id = 'archived'");
        exec("UPDATE sessions SET pinned = 1 WHERE id = 'pinned'");
        exec("UPDATE sessions SET is_draft = 1 WHERE id = 'draft'");
        exec("UPDATE sessions SET inbox_ask = '{}' WHERE id = 'ask'");
        exec("UPDATE sessions SET bot_item_chat_json = '{}' WHERE id = 'item'");
        exec("INSERT INTO orchestration_workers (session_id, lead_id) VALUES ('worker', 'x')");
        exec("INSERT INTO orchestration_runs (lead_id, state) VALUES ('lead', '{}')");
        exec(
            "INSERT INTO in_flight_sessions (session_id, cwd, sort_index) VALUES ('flight', '/p', 0)",
        );
        exec("INSERT INTO session_reminders (session_id, due_at) VALUES ('remind', 9000)");
        exec(
            "INSERT INTO session_reminders (session_id, due_at, fired_at) VALUES ('fired', 90, 95)",
        );

        let keep = vec!["kept".to_string()];
        let stale = db.stale_session_ids(1_000, &keep, 10).unwrap();
        assert_eq!(
            stale.first().map(String::as_str),
            Some("older"),
            "oldest first"
        );
        let mut sorted = stale.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["fired", "old", "older"]);
        // What the app keeps does not take a place in the batch.
        assert_eq!(
            db.stale_session_ids(1_000, &keep, 1).unwrap(),
            vec!["older"]
        );

        db.archive_sessions(&stale).unwrap();
        assert!(db.stale_session_ids(1_000, &keep, 10).unwrap().is_empty());
        let archived: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE archived = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(archived, 4);
    }
}
