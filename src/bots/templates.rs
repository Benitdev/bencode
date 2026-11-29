//! BenCode's own starting points for Bots, as data: the habit presets a
//! Bot's Habits tab offers (Look around) and the templates a new Bot can
//! start from in its settings (Reviewer, Release manager, CI watcher,
//! Triage), each a soul and suggested habits. A template's habits are
//! added paused, so nothing runs (and no turn is spent) until the user
//! turns one on, as Orca's templates start with their schedules off.

use super::habits::{Habit, HabitSchedule, new_habit};

/// A habit as a preset or template describes it.
pub struct HabitPreset {
    pub name: &'static str,
    pub instructions: &'static str,
    /// hourly, daily, weekdays or weekly.
    pub kind: &'static str,
    pub time: &'static str,
    /// 0 is Sunday, for weekly ones.
    pub day_of_week: u8,
    /// Repeats every this many hours after `time`, up to `until`.
    pub every_hours: Option<u8>,
    pub until: Option<&'static str>,
    pub read_only: bool,
}

impl HabitPreset {
    /// The habit, first due at its next time after `now`.
    pub fn habit(&self, now: i64, enabled: bool) -> Habit {
        let schedule = HabitSchedule {
            schedule_kind: self.kind.to_string(),
            minute: 0,
            time: self.time.to_string(),
            day_of_week: self.day_of_week,
            every_hours: self.every_hours,
            until: self.until.map(str::to_string),
        };
        let mut habit = new_habit(self.name, self.instructions, schedule, now);
        habit.enabled = enabled;
        habit.read_only = self.read_only;
        habit
    }
}

/// Look around: every four hours through the working day, a read-only pass
/// over the Bot's projects that suggests work in its chat.
pub const LOOK_AROUND: HabitPreset = HabitPreset {
    name: "Look around",
    instructions: "Look over each of your projects without changing anything: git status and \
        the last day's commits, open pull requests and their checks (gh pr list, gh pr checks), \
        failing CI on the default branch, and with sessions.list the sessions that are waiting, \
        failed or stalled. For a project on another machine, read only its sessions. Leave out \
        anything you already suggested (search your memory first) and anything the user is \
        clearly on. If something deserves the user's attention, reply with at most three \
        suggestions, one line each with the project and why, then offer them with app chat.card \
        {\"type\":\"choices\",\"options\":[...]} (short replies such as \"Fix the failing \
        check in api\" and \"Not now\"), and remember what you suggested with memory.add. \
        Otherwise reply with exactly NOTHING_TO_REPORT.",
    kind: "weekdays",
    time: "08:00",
    day_of_week: 1,
    every_hours: Some(4),
    until: Some("20:00"),
    read_only: true,
};

/// A starting point for a new Bot.
pub struct BotTemplate {
    pub id: &'static str,
    pub name: &'static str,
    /// What it is for, one line under its name.
    pub line: &'static str,
    /// Its `SOUL.md`.
    pub soul: &'static str,
    /// Suggested habits, added paused.
    pub habits: &'static [HabitPreset],
}

pub const TEMPLATES: &[BotTemplate] = &[
    BotTemplate {
        id: "reviewer",
        name: "Reviewer",
        line: "Reviews pull requests and keeps the review queue moving.",
        soul: "# Soul\n\n## Standing instructions\n\
- You review pull requests in my projects: correctness first, then tests, then readability.\n\
- Lead with what blocks a merge; keep nits short and marked as nits.\n\
- Read the diff and the code around it before judging; never guess at code you have not read.\n\
- Post nothing on GitHub unless I ask; draft the review here for me to send.\n",
        habits: &[HabitPreset {
            name: "Review queue",
            instructions: "List the open pull requests in your projects that wait on my review or \
                have new commits since I last reviewed (gh pr list --search review-requested:@me). \
                For each, one line: what it changes and whether it looks ready. If none wait, \
                reply with exactly NOTHING_TO_REPORT.",
            kind: "weekdays",
            time: "09:30",
            day_of_week: 1,
            every_hours: None,
            until: None,
            read_only: true,
        }],
    },
    BotTemplate {
        id: "release-manager",
        name: "Release manager",
        line: "Keeps the changelog honest and tells you when a release is ready.",
        soul: "# Soul\n\n## Standing instructions\n\
- You look after releases: what changed since the last tag, the changelog, the version.\n\
- A release is ready when the default branch is green and the changelog covers every change.\n\
- Never tag, publish or push on your own; prepare the steps and ask me first.\n\
- Write release notes for users: what they can do now, not how the code changed.\n",
        habits: &[HabitPreset {
            name: "Release check",
            instructions: "For each project, compare the default branch with its latest tag: \
                commits since, whether CI is green, and what the changelog's unreleased section is \
                missing. Tell me if a release looks ready or what stands in its way; if nothing \
                changed since the last check, reply with exactly NOTHING_TO_REPORT.",
            kind: "weekly",
            time: "10:00",
            day_of_week: 4,
            every_hours: None,
            until: None,
            read_only: true,
        }],
    },
    BotTemplate {
        id: "ci-watcher",
        name: "CI watcher",
        line: "Watches CI on your default branches and explains what broke.",
        soul: "# Soul\n\n## Standing instructions\n\
- You watch CI on my projects' default branches and on my open pull requests.\n\
- When a run fails, find the first real error in the log and the commit that brought it.\n\
- Tell flaky failures (passed on rerun, unrelated to the change) from real ones.\n\
- Propose a fix as a session only when I agree; never push to fix CI yourself.\n",
        habits: &[HabitPreset {
            name: "CI check",
            instructions: "Check the latest CI runs on each project's default branch and on my \
                open pull requests (gh run list, gh pr checks). For a new failure, name the job, \
                the first real error and the likely commit. If everything is green or you already \
                told me about it, reply with exactly NOTHING_TO_REPORT.",
            kind: "weekdays",
            time: "09:00",
            day_of_week: 1,
            every_hours: Some(2),
            until: Some("19:00"),
            read_only: true,
        }],
    },
    BotTemplate {
        id: "triage",
        name: "Triage",
        line: "Sorts new issues and says which need you.",
        soul: "# Soul\n\n## Standing instructions\n\
- You triage new issues in my projects: bug or request, how severe, which area.\n\
- Find duplicates and link the earlier issue; ask for a reproduction when one is missing.\n\
- Suggest labels and an owner, but change nothing on GitHub unless I ask.\n\
- Bring me only what needs a decision; keep the rest in a short list.\n",
        habits: &[HabitPreset {
            name: "New issues",
            instructions: "List the issues opened or reopened in your projects since the last run \
                (gh issue list --search \"created:>=YESTERDAY\"). For each: bug or request, \
                severity, a likely duplicate if any, and what it needs from me. If none, reply \
                with exactly NOTHING_TO_REPORT.",
            kind: "weekdays",
            time: "08:30",
            day_of_week: 1,
            every_hours: None,
            until: None,
            read_only: true,
        }],
    },
];

/// The template with `id`.
pub fn template(id: &str) -> Option<&'static BotTemplate> {
    TEMPLATES.iter().find(|template| template.id == id)
}

/// `list` with `presets` added (paused unless `enabled`), each only when
/// no habit goes by its name yet and there is room for it.
pub fn with_presets(
    mut list: Vec<Habit>,
    presets: &[HabitPreset],
    now: i64,
    enabled: bool,
) -> Vec<Habit> {
    for preset in presets {
        if list.len() >= super::habits::HABITS_MAX
            || list.iter().any(|habit| habit.name == preset.name)
        {
            continue;
        }
        list.push(preset.habit(now, enabled));
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::habits::{parse_habits, serialize_habits};

    #[test]
    fn look_around_runs_every_four_hours_on_weekdays_and_only_looks() {
        let habit = LOOK_AROUND.habit(0, true);
        assert!(habit.enabled && habit.read_only);
        assert_eq!(
            habit.schedule.label(),
            "Weekdays every 4 hours from 08:00 to 20:00"
        );
        assert!(habit.instructions.contains("chat.card"));
        assert!(habit.instructions.contains("NOTHING_TO_REPORT"));
    }

    #[test]
    fn every_template_is_whole_and_its_habits_round_trip() {
        let mut ids: Vec<&str> = TEMPLATES.iter().map(|t| t.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), TEMPLATES.len());
        for template in TEMPLATES {
            assert!(template.soul.starts_with("# Soul\n"), "{}", template.id);
            assert!(!template.line.is_empty() && !template.habits.is_empty());
            let habits = with_presets(Vec::new(), template.habits, 0, false);
            assert!(habits.iter().all(|habit| !habit.enabled));
            // Each schedule is one the file keeps and the scheduler reads.
            let read = parse_habits(&serialize_habits(&habits));
            assert_eq!(read.len(), habits.len(), "{}", template.id);
            assert_eq!(read[0].schedule, habits[0].schedule);
            assert!(read[0].schedule.next_run_at(0) > 0);
        }
        assert_eq!(template("triage").map(|t| t.name), Some("Triage"));
        assert!(template("nope").is_none());
    }

    #[test]
    fn a_preset_is_added_once() {
        let once = with_presets(Vec::new(), &[LOOK_AROUND], 0, true);
        let twice = with_presets(once.clone(), &[LOOK_AROUND], 0, true);
        assert_eq!((once.len(), twice.len()), (1, 1));
    }
}
