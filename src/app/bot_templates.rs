//! A new Bot's template on the app (`bots/templates.rs`): picked in its
//! settings while it is being created, the template's soul fills the Soul
//! field (saved with the rest on Create) and its habits are added, paused,
//! on Create.

use gpui::Context;

use crate::app::BenCodeApp;
use crate::app::bot_files::bot_files_dir;
use crate::bots::files;
use crate::bots::templates::{self, TEMPLATES};

impl BenCodeApp {
    /// The template the new Bot starts from, or none (`id` unknown): its
    /// soul replaces the field's unless the user has written their own.
    pub fn pick_bot_template(&mut self, id: &str, cx: &mut Context<Self>) {
        let picked = templates::template(id);
        self.bots.template = picked.map(|template| template.id);
        let field = self.bots.files.soul_input.read(cx).text().to_string();
        let untouched = field.trim().is_empty()
            || field == crate::bots::default_soul()
            || TEMPLATES.iter().any(|template| template.soul == field);
        if untouched {
            let soul = picked.map_or_else(crate::bots::default_soul, |t| t.soul.to_string());
            self.bots
                .files
                .soul_input
                .update(cx, |input, cx| input.set_text(soul, cx));
        }
        cx.notify();
    }

    /// Create with a template: its habits join the Bot's, paused; its soul
    /// is saved by the dialog's close, or here when the Bot's files had not
    /// been read yet (no version to save over).
    pub(crate) fn apply_bot_template(&mut self, bot: &str, cx: &mut Context<Self>) {
        let Some(template) = self.bots.template.take().and_then(templates::template) else {
            return;
        };
        self.edit_bot_habits(
            bot,
            move |list, now| Ok(templates::with_presets(list, template.habits, now, false)),
            false,
            cx,
        );
        let unread = self.bots.files.soul_unread(bot);
        let Some(dir) = bot_files_dir(bot).filter(|_| unread) else {
            return;
        };
        let soul = self.bots.files.soul_input.read(cx).text().to_string();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = files::save(&dir, files::SOUL_FILE, &soul, None) {
                    log::error!("could not save the new bot's soul: {err}");
                }
            })
            .detach();
    }
}
