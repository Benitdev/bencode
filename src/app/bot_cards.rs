//! `chat.card` on the app (`app_cli/cards.rs`): a Bot's choices put on
//! the turn that offered them, a habit's run's held until its post, and a
//! choice the user clicks sent to the Bot as their reply.

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::agent::TurnInput;
use crate::app::app_calls::Caller;
use crate::app_cli::cards;
use crate::app_cli::server::AppCall;

impl BenCodeApp {
    /// `chat.card`: the Bot's own turn shows its choices once it ends; a
    /// habit's run's go out with its post, or not at all (MonoCode
    /// `holdRunCard`).
    pub(crate) fn chat_card_call(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let choices = match cards::parse_choices(&input) {
            Ok(choices) => choices,
            Err(error) => {
                call.fail(error, true);
                return;
            }
        };
        if let Some(run) = self.habits.runs.get_mut(&caller.session) {
            run.choices = choices;
            call.answer(json!({ "posted": "choices", "withReport": true }));
            return;
        }
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == caller.session) else {
            call.fail("The bot's conversation is no longer available", true);
            return;
        };
        if !cards::record_choices(&mut session.blocks, &choices) {
            call.fail("The bot's conversation has no message to answer", true);
            return;
        }
        self.persist_session(&caller.session);
        self.redraw_thread(&caller.session, cx);
        call.answer(json!({ "posted": "choices" }));
    }

    /// A choice under a Bot's last turn: the user's reply, sent as typed.
    /// Taken only while the Bot is idle, as the card offers it only then.
    pub fn answer_bot_choice(&mut self, session_id: &str, choice: String, cx: &mut Context<Self>) {
        if self.is_agent_running_in(session_id) || !self.is_bot_session(session_id) {
            return;
        }
        if let Some(why) = self.turn_blocked(session_id) {
            log::warn!("bot thread {session_id} {why}; choice not sent");
            return;
        }
        self.send_turn(
            session_id,
            TurnInput {
                text: choice,
                ..Default::default()
            },
            cx,
        );
        cx.notify();
    }
}
