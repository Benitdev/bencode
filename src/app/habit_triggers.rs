//! The poller behind habits on events (`bots/triggers.rs`). Every minute
//! it reads each Bot's habits, polls the triggers that are due (each
//! every `everyMinutes`, five by default), sifts what they found against
//! what each already handled (`habit-triggers.json` in BenCode's data
//! folder, so a restart runs nothing twice), and queues one run per new
//! event from someone allowed (`queue_habit_event`). One poll at a time,
//! off the UI thread; a trigger that fails backs off, and a rate limit
//! holds back its whole source. It starts with the habit scheduler, so
//! nothing polls while another BenCode owns the data folder.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::Context;

use crate::app::BenCodeApp;
use crate::bots::habits;
use crate::bots::triggers::{self, Backoff, Source, TriggerEvent, Watch};

const TICK: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct TriggerPoller {
    polling: bool,
    /// When each trigger is next polled, by `<bot>/<habit>`.
    next_poll: HashMap<String, i64>,
    /// By `<bot>/<habit>`, and by source for a rate limit.
    backoff: HashMap<String, Backoff>,
    /// Each trigger's last failure, by `<bot>/<habit>`, until it works.
    errors: HashMap<String, String>,
}

impl TriggerPoller {
    /// Why `bot`'s habit could not watch its source, when the last poll
    /// failed.
    pub fn error(&self, bot: &str, habit_id: &str) -> Option<&str> {
        self.errors.get(&key(bot, habit_id)).map(String::as_str)
    }
}

fn key(bot: &str, habit_id: &str) -> String {
    format!("{bot}/{habit_id}")
}

fn source_key(source: Source) -> String {
    format!("source:{}", source.label())
}

/// What one poll comes to.
struct Polled {
    runs: Vec<(String, String, TriggerEvent)>,
    next_poll: HashMap<String, i64>,
    backoff: HashMap<String, Backoff>,
    errors: HashMap<String, String>,
}

impl BenCodeApp {
    /// Polls habits' triggers a minute after launch and every minute on.
    pub(crate) fn start_trigger_poller(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update(cx, |app, cx| app.poll_habit_triggers(cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    fn poll_habit_triggers(&mut self, cx: &mut Context<Self>) {
        if self.habits.triggers.polling || self.settings.bots_off {
            return;
        }
        // As the scheduler: a Bot never opened has no habits.
        let bots: Vec<(String, PathBuf, String)> = self
            .settings
            .bots
            .iter()
            .filter(|bot| bot.session_id.is_some())
            .filter_map(|bot| {
                let dir = crate::app::bot_files::bot_files_dir(&bot.id)?;
                let handle = triggers::mention_handle(&bot.display_name());
                Some((bot.id.clone(), dir, handle))
            })
            .collect();
        let Some(memory) = crate::storage::data_dir().map(|dir| dir.join(triggers::MEMORY_FILE))
        else {
            return;
        };
        if bots.is_empty() {
            return;
        }
        let poller = &mut self.habits.triggers;
        poller.polling = true;
        let state = Polled {
            runs: Vec::new(),
            next_poll: poller.next_poll.clone(),
            backoff: poller.backoff.clone(),
            errors: poller.errors.clone(),
        };
        let task = cx
            .background_executor()
            .spawn(async move { poll_all(bots, &memory, state, crate::app::now_ms()) });
        cx.spawn(async move |this, cx| {
            let polled = task.await;
            let landed = this.update(cx, |this, cx| {
                let poller = &mut this.habits.triggers;
                poller.polling = false;
                poller.next_poll = polled.next_poll;
                poller.backoff = polled.backoff;
                if poller.errors != polled.errors {
                    poller.errors = polled.errors;
                    if let Some(bot) = this.bots.view.clone() {
                        this.refresh_bot_overview(&bot, cx);
                    }
                    cx.notify();
                }
                for (bot, habit, event) in polled.runs {
                    this.queue_habit_event(bot, habit, event, cx);
                }
            });
            if let Err(err) = landed {
                log::debug!("habit triggers polled after app drop: {err:#}");
            }
        })
        .detach();
    }
}

/// Every due trigger of `bots` polled once; blocks on `gh` and curl.
fn poll_all(
    bots: Vec<(String, PathBuf, String)>,
    path: &Path,
    mut state: Polled,
    now: i64,
) -> Polled {
    let mut memory = triggers::load_memory(path);
    let before = memory.clone();
    let mut active = HashSet::new();
    for (bot, dir, handle) in bots {
        let list = match habits::load_habits(&dir) {
            Ok(list) => list,
            Err(err) => {
                log::warn!("could not read a bot's habits for their triggers: {err}");
                continue;
            }
        };
        for habit in list.iter().filter(|habit| habit.enabled) {
            let Some(trigger) = &habit.trigger else {
                continue;
            };
            let Some(kind) = trigger.kind else {
                continue;
            };
            let key = key(&bot, &habit.id);
            active.insert(key.clone());
            let source = source_key(kind.source());
            let ready = |key: &str| state.backoff.get(key).is_none_or(|b| b.ready(now));
            if state.next_poll.get(&key).is_some_and(|at| *at > now)
                || !ready(&key)
                || !ready(&source)
            {
                continue;
            }
            let fingerprint = trigger.fingerprint(&handle);
            let watch = memory
                .get(&key)
                .filter(|watch| watch.fingerprint == fingerprint)
                .cloned();
            let found = match kind.source() {
                Source::GitHub => {
                    // Before the first poll everything there counts as known.
                    let known = |event: &str| watch.as_ref().is_none_or(|w| w.has_seen(event));
                    triggers::github::poll(
                        trigger,
                        &handle,
                        Watch::since(watch.as_ref(), now),
                        &known,
                    )
                }
                Source::Backlog => triggers::backlog::poll(
                    trigger,
                    &handle,
                    watch.as_ref().map(|w| w.armed_at),
                    now,
                )
                .unwrap_or_else(|| Err("Connect Backlog in Settings to watch it".into())),
                Source::Jira => triggers::jira::poll(trigger, "", watch.is_none())
                    .unwrap_or_else(|| Err("Connect Jira in Settings to watch it".into())),
            };
            state
                .next_poll
                .insert(key.clone(), now + i64::from(trigger.every_minutes) * 60_000);
            match found {
                Ok(events) => {
                    state.backoff.remove(&key);
                    state.backoff.remove(&source);
                    state.errors.remove(&key);
                    let sifted =
                        triggers::sift(watch.as_ref(), &fingerprint, events, &trigger.allow, now);
                    for event in &sifted.refused {
                        log::info!(
                            "habit {:?} left {} alone: {} is not on its allowlist",
                            habit.name,
                            event.url,
                            event.author
                        );
                    }
                    state.runs.extend(
                        sifted
                            .run
                            .into_iter()
                            .map(|event| (bot.clone(), habit.id.clone(), event)),
                    );
                    memory.insert(key, sifted.watch);
                }
                Err(err) => {
                    log::warn!(
                        "habit {:?} could not watch {}: {err}",
                        habit.name,
                        kind.source().label()
                    );
                    state
                        .backoff
                        .entry(key.clone())
                        .or_default()
                        .failed(now, &err);
                    if triggers::rate_limited(&err) {
                        state.backoff.entry(source).or_default().failed(now, &err);
                    }
                    state.errors.insert(key, err);
                }
            }
        }
    }
    // A habit removed, paused or back on its schedule is forgotten.
    memory.retain(|key, _| active.contains(key));
    state.next_poll.retain(|key, _| active.contains(key));
    state.errors.retain(|key, _| active.contains(key));
    state
        .backoff
        .retain(|key, _| key.starts_with("source:") || active.contains(key));
    if memory != before
        && let Err(err) = triggers::save_memory(path, &memory)
    {
        log::warn!("could not save what habit triggers handled: {err}");
    }
    state
}
