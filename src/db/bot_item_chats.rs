//! A Bot's conversation per ticket or pull request, independent of its home chat.

use anyhow::{Result, anyhow};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{AppDb, LinkedWorkItem, SESSION_SELECT, SessionRow, session_from_row};
use crate::bots::{Handed, rotation::Rotation};

const BOT: &str = "json_extract(bot_item_chat_json, '$.botId')";
const ITEM: &str = "json_extract(bot_item_chat_json, '$.itemKey')";

pub(super) const INDEX_SQL: &str =
    "CREATE UNIQUE INDEX IF NOT EXISTS sessions_bot_item_chat_idx ON sessions (
        json_extract(bot_item_chat_json, '$.botId'), json_extract(bot_item_chat_json, '$.itemKey')
     ) WHERE bot_item_chat_json IS NOT NULL";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotItemChat {
    pub bot_id: String,
    pub item_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed: Option<Handed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<Rotation>,
}

impl BotItemChat {
    pub fn new(bot_id: String, link: &LinkedWorkItem) -> Self {
        // The same ticket key can exist in several Backlog spaces or Jira sites.
        let item_key = match link.host() {
            Some(host) => format!("{host}/{}", link.item_key()),
            None => link.item_key(),
        };
        Self {
            bot_id,
            item_key,
            handed: None,
            rotation: None,
        }
    }
}

pub(crate) struct ChatSummary {
    pub id: String,
    pub title: String,
    pub link: LinkedWorkItem,
}

impl AppDb {
    pub(crate) fn bot_item_chats(&self, bot_id: &str) -> Result<Vec<ChatSummary>> {
        let sql = format!(
            "SELECT id, title, linked_work_item_json FROM sessions
             WHERE bot_item_chat_json IS NOT NULL AND {BOT} = ?1
             ORDER BY updated_at DESC, id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([bot_id], |row| {
            let link: Option<String> = row.get(2)?;
            let Some(link) = link.as_deref().and_then(LinkedWorkItem::from_json) else {
                return Ok(None);
            };
            Ok(Some(ChatSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                link,
            }))
        })?;
        let mut chats = Vec::new();
        for row in rows {
            chats.extend(row?);
        }
        Ok(chats)
    }

    /// The identity and source link are committed together. Overlapping requests
    /// for the same item return the same persisted conversation.
    pub(crate) fn open_or_create_bot_item_chat(
        &self,
        mut fresh: SessionRow,
        home: Option<&str>,
    ) -> Result<SessionRow> {
        let chat = fresh
            .bot_item_chat
            .as_ref()
            .ok_or_else(|| anyhow!("missing Bot chat identity"))?;
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let sql = format!(
            "{SESSION_SELECT} WHERE bot_item_chat_json IS NOT NULL AND {BOT} = ?1 AND {ITEM} = ?2"
        );
        let existing = tx
            .query_row(&sql, params![chat.bot_id, chat.item_key], session_from_row)
            .optional()?;
        let session =
            match existing {
                Some(row) => row,
                None => {
                    if let Some(home) = home {
                        // Only the Bot's settings, without reading its home transcript.
                        tx.query_row(
                        "SELECT harness, model, runtime_mode, model_settings, provider_account_id
                         FROM sessions WHERE id = ?1",
                        [home],
                        |row| {
                            fresh.harness = row.get(0)?;
                            fresh.model = row.get(1)?;
                            fresh.runtime_mode = row.get(2)?;
                            fresh.model_settings = row.get::<_, Option<String>>(3)?
                                .and_then(|json| serde_json::from_str(&json).ok());
                            fresh.provider_account_id = row.get(4)?;
                            Ok(())
                        },
                    ).optional()?;
                    }
                    self.upsert_session(&fresh)?;
                    fresh
                }
            };
        tx.commit()?;
        Ok(session)
    }

    pub(crate) fn delete_bot_item_chats(&self, bot_id: &str) -> Result<()> {
        let sql =
            format!("SELECT id FROM sessions WHERE bot_item_chat_json IS NOT NULL AND {BOT} = ?1");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let ids = stmt
            .query_map([bot_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            self.delete_session(&id)?;
            crate::thread_files::remove(&id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::db::{Block, WorkItemKind};

    fn chat(id: &str, bot: &str, item: LinkedWorkItem) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: format!("Work on {}", item.identifier()),
            cwd: "/home/test".into(),
            bot_item_chat: Some(BotItemChat::new(bot.into(), &item)),
            linked_work_item: Some(item),
            ..Default::default()
        }
    }

    #[test]
    fn bot_item_chat_reopens_with_its_transcript_link_and_provider_context() {
        let db = AppDb::open_fallback();
        let home = SessionRow {
            id: "home".into(),
            cwd: "/home/test".into(),
            harness: "codex".into(),
            model: "codex:gpt-5.4".into(),
            provider_account_id: Some("acct".into()),
            provider_session_id: Some("home-provider-session".into()),
            blocks: vec![Arc::new(Block::new("home-user", "user", "Home message"))],
            ..Default::default()
        };
        db.upsert_session(&home).unwrap();
        let pr = LinkedWorkItem::new(WorkItemKind::Pr, "Acme/App", 7).unwrap();
        let mut opened = db
            .open_or_create_bot_item_chat(chat("first", "bot", pr.clone()), Some("home"))
            .unwrap();
        assert_eq!(opened.provider_account_id.as_deref(), Some("acct"));
        assert_eq!(opened.model, home.model);
        assert!(opened.provider_session_id.is_none());
        assert!(opened.blocks.is_empty());
        opened.provider_session_id = Some("item-provider-session".into());
        opened.bot_item_chat.as_mut().unwrap().handed = Some(Handed {
            provider: opened.provider_session_id.clone(),
            context_hash: "soul".into(),
            memory_hash: "memory".into(),
        });
        opened
            .blocks
            .push(Arc::new(Block::new("reply", "assistant", "PR reply")));
        db.upsert_session(&opened).unwrap();

        let lower = LinkedWorkItem::new(WorkItemKind::Pr, "acme/app", 7).unwrap();
        let reopened = db
            .open_or_create_bot_item_chat(chat("second", "bot", lower), Some("home"))
            .unwrap();
        assert_eq!(reopened.id, "first");
        assert_eq!(reopened.linked_work_item, Some(pr));
        assert_eq!(
            reopened.provider_session_id.as_deref(),
            Some("item-provider-session")
        );
        assert_eq!(reopened.blocks[0].text.as_deref(), Some("PR reply"));
        assert_eq!(
            reopened.bot_item_chat.unwrap().handed.unwrap().memory_hash,
            "memory"
        );
        assert_eq!(
            db.get_session("home").unwrap().unwrap().blocks[0]
                .text
                .as_deref(),
            Some("Home message")
        );
        assert_eq!(db.list_recent_sessions(50).unwrap().len(), 1);
        assert_eq!(db.bot_item_chats("bot").unwrap()[0].id, "first");
    }

    #[test]
    fn bot_item_chat_identity_distinguishes_bots_spaces_and_item_kinds() {
        let db = AppDb::open_fallback();
        let a = LinkedWorkItem::backlog("WEB-7", "a.backlog.com").unwrap();
        let b = LinkedWorkItem::backlog("WEB-7", "b.backlog.com").unwrap();
        let issue = LinkedWorkItem::new(WorkItemKind::Issue, "acme/app", 7).unwrap();
        let pr = LinkedWorkItem::new(WorkItemKind::Pr, "acme/app", 7).unwrap();
        for (id, bot, item) in [
            ("a", "bot", a.clone()),
            ("b", "bot", b),
            ("other", "other-bot", a),
            ("issue", "bot", issue),
            ("pr", "bot", pr),
        ] {
            assert_eq!(
                db.open_or_create_bot_item_chat(chat(id, bot, item), None)
                    .unwrap()
                    .id,
                id
            );
        }
        assert_eq!(db.bot_item_chats("bot").unwrap().len(), 4);
        assert_eq!(db.bot_item_chats("other-bot").unwrap().len(), 1);
        assert!(
            db.list_sessions_for_cwd("/home/test", 20, &[])
                .unwrap()
                .is_empty()
        );
    }
}
