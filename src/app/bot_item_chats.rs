//! Opens a Bot's dedicated chat from Inbox or an event, and the saved chats
//! from the Bot's title bar. Only the selected transcript is loaded.

use std::collections::HashMap;

use bencode_ui::forms::TextInput;
use gpui::{Context, Entity, component::VirtualListScrollHandle};

use super::BenCodeApp;
use crate::db::bot_item_chats::{BotItemChat, ChatSummary};
use crate::db::{LinkedWorkItem, SessionRow};
use crate::harness::{HarnessKind, catalog};
use crate::ui::composer::{cards::ComposerCard, inbox_card::InboxCard};

const CHAT_ID_PREFIX: &str = "bencode-bot-chat";

pub(super) fn is_item_chat_id(id: &str) -> bool {
    id.strip_prefix(CHAT_ID_PREFIX)
        .is_some_and(|suffix| suffix.starts_with('-'))
}

pub(crate) struct ChatPicker {
    pub open: bool,
    pub active: Option<usize>,
    pub scroll: VirtualListScrollHandle,
    pub search_input: Entity<TextInput>,
}

pub(crate) struct State {
    owners: HashMap<String, String>,
    chats: HashMap<String, Vec<ChatSummary>>,
    pub(super) view: Option<String>,
    pub(super) navigation: u64,
    pub(crate) opening: bool,
    pub(crate) error: Option<String>,
    pub(crate) picker: ChatPicker,
}

impl State {
    pub(super) fn new(search_input: Entity<TextInput>) -> Self {
        Self {
            owners: HashMap::new(),
            chats: HashMap::new(),
            view: None,
            navigation: 0,
            opening: false,
            error: None,
            picker: ChatPicker {
                open: false,
                active: None,
                scroll: VirtualListScrollHandle::new(),
                search_input,
            },
        }
    }

    pub(crate) fn close_picker(&mut self) -> bool {
        let was_open = std::mem::take(&mut self.picker.open);
        self.picker.active = None;
        was_open
    }
    fn register(&mut self, row: &SessionRow) {
        if let Some(chat) = &row.bot_item_chat {
            self.owners.insert(row.id.clone(), chat.bot_id.clone());
        }
    }

    pub(super) fn owner(&self, id: &str) -> Option<&str> {
        self.owners.get(id).map(String::as_str)
    }

    pub(crate) fn cancel_open(&mut self) {
        self.navigation = self.navigation.wrapping_add(1);
        self.opening = false;
        self.error = None;
    }

    fn begin_open(&mut self) -> u64 {
        self.cancel_open();
        self.opening = true;
        self.navigation
    }
}

impl BenCodeApp {
    pub(crate) fn bot_item_chats(&self, bot: &str) -> &[ChatSummary] {
        self.bots
            .item_chats
            .chats
            .get(bot)
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn visible_bot_item(&self) -> Option<&LinkedWorkItem> {
        let id = self.bots.item_chats.view.as_deref()?;
        self.sessions
            .iter()
            .find(|row| row.id == id)?
            .linked_work_item
            .as_ref()
    }

    pub(super) fn load_bot_item_chats(&mut self, bot: &str, cx: &mut Context<Self>) {
        let (bot, query) = (bot.to_string(), bot.to_string());
        self.db_then(
            cx,
            move |db| db.bot_item_chats(&query),
            move |this, result, cx| {
                if this.bot(&bot).is_none() {
                    return;
                }
                match result {
                    Ok(chats) => {
                        this.bots.item_chats.chats.insert(bot, chats);
                        this.redraw_regions(&[crate::ui::region::Region::Titlebar], cx);
                    }
                    Err(err) => log::error!("could not list the Bot's item chats: {err:#}"),
                }
            },
        );
    }

    pub(crate) fn chat_about_item(
        &mut self,
        bot: String,
        link: LinkedWorkItem,
        card: InboxCard,
        cx: &mut Context<Self>,
    ) {
        let navigation = self.bots.item_chats.begin_open();
        cx.notify();
        let title = card.title.clone();
        self.ensure_bot_item_chat(
            &bot,
            link,
            title,
            move |this, result, cx| {
                if navigation != this.bots.item_chats.navigation {
                    return;
                }
                this.finish_open_item_chat(result, Some(card), cx);
            },
            cx,
        );
    }

    pub(crate) fn open_bot_item_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        let navigation = self.bots.item_chats.begin_open();
        if self.bots.item_chats.owner(id).is_some() {
            self.finish_open_item_chat(Ok(id.to_string()), None, cx);
            return;
        }
        if let Some(row) = self.sessions.iter().find(|row| row.id == id).cloned() {
            let result = self.register_bot_item_chat(row);
            self.finish_open_item_chat(result, None, cx);
            return;
        }
        cx.notify();
        let id = id.to_string();
        self.db_then(
            cx,
            move |db| db.get_session(&id),
            move |this, result, cx| {
                if navigation != this.bots.item_chats.navigation {
                    return;
                }
                let result = result.and_then(|row| {
                    this.register_bot_item_chat(
                        row.ok_or_else(|| anyhow::anyhow!("Chat was deleted"))?,
                    )
                });
                this.finish_open_item_chat(result, None, cx);
            },
        );
    }

    fn finish_open_item_chat(
        &mut self,
        result: anyhow::Result<String>,
        card: Option<InboxCard>,
        cx: &mut Context<Self>,
    ) {
        self.bots.item_chats.opening = false;
        match result {
            Ok(id) => {
                let Some(bot) = self.bots.item_chats.owner(&id).map(str::to_string) else {
                    return;
                };
                if let Some(card) = card
                    && self
                        .sessions
                        .iter()
                        .any(|row| row.id == id && row.blocks.is_empty())
                    && self
                        .thread(&id)
                        .is_none_or(|thread| thread.composer_card.is_none())
                {
                    self.thread_mut(&id).composer_card = Some(ComposerCard::Inbox(card));
                }
                self.warm_bot_files(&bot, cx);
                self.show_bot(&bot, Some(id), cx);
                self.refocus_prompt(cx);
            }
            Err(err) => {
                log::error!("could not open Bot item chat: {err:#}");
                self.bots.item_chats.error = Some("Could not open the Bot chat. Try again.".into());
                cx.notify();
            }
        }
    }

    /// Works for foreground requests and Habits without changing the active view.
    pub(super) fn ensure_bot_item_chat(
        &mut self,
        bot: &str,
        link: LinkedWorkItem,
        title: String,
        done: impl FnOnce(&mut Self, anyhow::Result<String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.bot(bot) else {
            done(self, Err(anyhow::anyhow!("Bot was deleted")), cx);
            return;
        };
        let Some(cwd) = super::projects::home_dir() else {
            done(self, Err(anyhow::anyhow!("No home folder for the Bot")), cx);
            return;
        };
        let home = bot.session_id.clone();
        let owner = bot.id.clone();
        let chat = BotItemChat::new(owner.clone(), &link);
        if let Some(id) = self
            .sessions
            .iter()
            .find(|row| {
                row.bot_item_chat.as_ref().is_some_and(|known| {
                    known.bot_id == chat.bot_id && known.item_key == chat.item_key
                })
            })
            .map(|row| row.id.clone())
        {
            done(self, Ok(id), cx);
            return;
        }
        let now = super::now_ms();
        let row = SessionRow {
            id: super::ids::unique_id(CHAT_ID_PREFIX),
            title: if title.trim().is_empty() {
                link.identifier()
            } else {
                title
            },
            cwd,
            harness: catalog::harness_of(&self.selected_model)
                .unwrap_or(HarnessKind::Claude)
                .id()
                .into(),
            model: self.selected_model.clone(),
            model_settings: Some(self.preferred_model_settings(&self.selected_model, None)),
            runtime_mode: Some(super::bots::BOT_RUNTIME_MODE.to_string()),
            created_at: now,
            updated_at: now,
            bot_item_chat: Some(chat),
            linked_work_item: Some(link),
            ..Default::default()
        };
        self.db_then(
            cx,
            move |db| db.open_or_create_bot_item_chat(row, home.as_deref()),
            move |this, row, cx| {
                let result = row.and_then(|row| this.register_bot_item_chat(row));
                if result.is_ok() && this.bots.view.as_deref() == Some(&owner) {
                    this.load_bot_item_chats(&owner, cx);
                }
                done(this, result, cx);
            },
        );
    }

    pub(super) fn register_bot_item_chat(&mut self, row: SessionRow) -> anyhow::Result<String> {
        let chat = row
            .bot_item_chat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Not a Bot item chat"))?;
        anyhow::ensure!(self.bot(&chat.bot_id).is_some(), "Bot was deleted");
        let id = row.id.clone();
        self.bots.item_chats.register(&row);
        if !self.sessions.iter().any(|current| current.id == id) {
            self.sessions.push(row);
        }
        Ok(id)
    }

    pub(super) fn drop_bot_item_chats(&mut self, bot: &str, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .bots
            .item_chats
            .owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == bot)
            .map(|(id, _)| id.clone())
            .collect();
        self.bots.item_chats.chats.remove(bot);
        for id in ids {
            self.bots.item_chats.owners.remove(&id);
            self.bots.unread.remove(&id);
            self.bots.ended.remove(&id);
            self.drop_bot_session(&id, cx);
        }
        let bot = bot.to_string();
        self.db_write("delete the Bot's item chats", move |db| {
            db.delete_bot_item_chats(&bot)
        });
    }
}
