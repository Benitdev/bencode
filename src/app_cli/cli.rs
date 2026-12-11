//! The CLI's side of `bencode app` (MonoCode `control_cli.rs` in app mode,
//! its `APP_USAGE`):
//! parses `ACTION [--json JSON | --input FILE|-] [--request-id ID]`, sends
//! the call to the app and prints its one-line JSON answer. The exit code is
//! 0 only when the answer is `ok`.

use std::io::Read;
use std::path::Path;

use bencode_core::harness::{APP_SOCKET_ENV, APP_TOKEN_ENV};
use serde_json::{Value, json};

use super::server::MAX_REQUEST;

const USAGE: &str = r#"BenCode app access — for a bot's own conversation and its habits' runs.
A session a bot's chat started may call the report.* actions and nothing else.

Usage: {cli} ACTION [--json JSON | --input FILE|-] [--request-id ID]

A bot works on several projects: add "project":"<path or name>" to the
sessions.*, worktrees.* and folders.* actions to choose which one. It may be
left out when the bot has a single project.

Actions:
  models.list    {}  Local providers, models, settings and permission modes across all accounts.
                  Each model lists accountIds. Each account lists the local projects
                  that prefer it for sessions.start. A builtIn catalog is a fallback;
                  retry while refreshing before concluding a model is missing.
  sessions.list  {}  Project sessions with IDs, busy status, hasDraft and archived.
  sessions.read  {"sessionId":"...","before":"<turnId>","limit":3,"maxChars":1200}
                  Read up to 3 recent user/assistant exchanges. Tools and
                  reasoning are omitted. Omit before for the newest page;
                  pass nextBefore from a result for older exchanges. maxChars
                  caps each message (200-6000, default 1200); a longer one
                  gives nextCharOffset and totalChars: pass it back as
                  charOffset for the rest.
  sessions.send  {"sessionId":"...","prompt":"...","notifyOnComplete":true}
                  Submit a follow-up to an idle session in this project.
                  A busy session is rejected. Reuse --request-id on retries.
                  Optional notifyOnComplete:true asks for a completion report
                  in the calling bot's chat. It waits until that bot is idle.
  sessions.draft {"sessionId":"...","prompt":"..."}
                  Save an unsent draft in an idle project session. Existing
                  drafts are preserved; send or remove one in BenCode first.
                  Reuse --request-id on retries.
  sessions.start {"prompt":"...","harness":"codex","model":"codex:...",
                  "effort":"high","workspaceMode":"current",
                  "worktreeCwd":"<path>","draft":false}
                  Start a session in the background with the prompt. With
                  no harness, model, modelSettings or effort, it takes the
                  model and effort the user set for sessions this bot
                  starts, else the bot's own. Set
                  accountId to choose a specific local provider account, or omit it
                  to prefer the project's account and then another offering the model
                  and settings. With no assigned project, omit project to use the
                  bot's own workspace. Worktrees require an assigned repository. Set
                  draft:true to save the prompt unsent; no agent turn runs.
                  Otherwise the turn is submitted.
                  Submitted sessions notify the calling bot by default when
                  this turn completes, fails or is cancelled. The bot reviews
                  it and reports back once idle. Set notifyOnComplete:false
                  when the user asks not to receive a report. Drafts do not
                  notify; notifyOnComplete:true cannot be combined with draft:true.
                  Sessions monitored during the same bot turn form one group:
                  their results arrive together after every session stops.
                  The bot reviews the whole group and gives one combined report.
                  Rejected launches or follow-ups return a CLI error without
                  a later completion report. When a bot successfully stops,
                  archives or deletes a monitored session, its pending report
                  for that session is dismissed; acknowledge the action in
                  the current reply. Other sessions' reports are kept.
                  Returns after creation/acceptance, not agent completion;
                  use its ID with folders.move immediately. Optional model,
                  effort, modelSettings, permission mode and workspace choice
                  use composer values. Set worktreeCwd to a path from
                  worktrees.list to choose a specific existing checkout, or
                  workspaceMode:"worktree" and optional worktreeBase to make
                  a new worktree with an automatic branch name. Omit
                  runtimeMode to inherit this session's permission mode; set
                  it to override. Run models.list for allowed IDs. cwd is
                  your project; no attachments.
  sessions.stop {"sessionId":"..."}
                  Stop a session's current turn and pause its queued messages.
                  The conversation and checkout are kept. Idle sessions are
                  unchanged. Reuse --request-id on retries.
  sessions.archive {"sessionId":"..."}
                  Stop the session if running, save its conversation, and
                  archive it. It can be restored from BenCode's archive.
                  Reuse --request-id on retries.
  sessions.delete {"sessionId":"..."}
                  Stop the session if running and permanently delete its
                  saved conversation. Worktrees are kept.
                  Reuse --request-id on retries.
                  stop, archive and delete cannot target the calling session,
                  bot chats, habit runs or orchestration workers. Sessions
                  must belong to the chosen project.
  sessions.answer {"sessionId":"...","askId":"...","answer":"..."}
                  Bot only. Answer a question a session you started asked
                  (it arrives as a worker notification). The session gets
                  it at once if it is waiting, else as its next message.
                  sessions.start and board.start take "silenceMinutes"
                  (default 15, 0 for never): how long a running session may
                  show no activity before you are told.
  sessions.race {"prompt":"...","entrants":[{"harness":"claude"},
                 {"harness":"codex","model":"codex:...","effort":"high"}],
                 "worktreeBase":"main"}
                  Race the same prompt on 2 to 4 entrants (harness, optional
                  model and effort, as in sessions.start). Each runs in a new
                  worktree and branch made from the same commit of
                  worktreeBase (HEAD when omitted). Returns raceId and each
                  entrant's sessionId, branch and worktree. Their results
                  come back as one report once all have stopped, with each
                  branch's diffstat. runtimeMode, notifyOnComplete and
                  silenceMinutes work as in sessions.start, for each
                  entrant. Reuse --request-id on retries.
  sessions.keep {"raceId":"...","sessionId":"...","removeOthers":false}
                  Bot only, and only after the user chose this entrant. Its
                  uncommitted work is committed on its branch, which is
                  then merged into the race's base branch (fast-forward
                  when possible). Refused, with nothing changed, when the
                  project is not on that branch, has uncommitted changes,
                  or the merge conflicts. removeOthers:true also removes
                  the other entrants' worktrees (stopping their agents);
                  their threads and branches are kept.
  worktrees.list {}  Working copies in this project, with paths and branches.
  worktrees.create {"branch":"feature/name","base":"HEAD","existing":false}
                  Create a worktree on a named new branch from base (a branch
                  or ref). Set existing:true and omit base to use an existing
                  local branch. Pass the returned path as sessions.start's
                  worktreeCwd to start there.
  folders.list   {}  Folders in your current project.
  folders.move   {"sessionId":"...","folderId":"..."}
                  Or use "newFolderName":"Research" to create a folder.
  notes.list     {"limit":30,"offset":0}  Titles and short previews only.
  notes.read     {"id":"..."}  Full body of one note.
  notes.write    {"title":"Plan","body":"Markdown","tags":["work"]}
                  Create a note linked to this session and project. Omit title
                  to derive it from the body. Use {"id":"...","body":"..."}
                  to edit an existing note; title and tags are also optional.
                  Omitted fields stay unchanged. Reuse --request-id on retries.
  artifacts.list {"kind":"document","limit":30,"offset":0}
                  Bot or habit only. Saved artifact titles, newest first.
  artifacts.read {"id":"..."}  Full content of one artifact.
  artifacts.write {"kind":"document","title":"PR review",
                   "summary":"Merge queue and blockers",
                   "body":"<complete Markdown>"}
                  Save a document and attach its card below your chat reply.
                  kind "html" saves a visual instead: a complete,
                  self-contained HTML page the user opens beside the chat.
                  Artifacts are separate from Notes. Reply briefly; do not
                  repeat the body in chat. Returns metadata only. To revise,
                  pass {"id":"...","kind":"...","body":"<updated content>"};
                  an omitted title stays unchanged. Reuse --request-id on retries.
  room.mention   {"bot":"<Name or id>","message":"<concise hand-off>"}
                  Bot Room only. Hand off the next turn on the shared worktree
                  to another member of this room (within the turn budget).
  room.gate      {"title":"...","summary":"...","choices":["Approve","Stop"]}
                  Bot Room only. Pause the room run and ask the user for
                  approval (e.g. before pushing, opening a PR, or writing to
                  Jira/Backlog).
  room.done      {"summary":"..."}
                  Bot Room only. Mark this room run complete and stop.
  room.status    {}
                  Bot Room only. Inspect room members, remaining turn budget,
                  and MCP read-only lock state.
  soul.read      {}  The bot's own conversation only. Current SOUL.md text and hash.
  soul.update    {"text":"<complete Markdown>","expectedHash":"<hash from soul.read>"}
                  Update your standing instructions only when the user asks.
                  Preserve the other instructions. If the file changed since
                  soul.read, read it again and reapply the requested changes.
                  Habit runs and other sessions cannot change a bot's soul.
  memory.read    {"topic":"releases"}  Bot only. Without topic:
                  MEMORY.md, how much of it loads, and the topic names.
  memory.search  {"query":"release tags","since":"7d"}
                  Entries across MEMORY.md, topic notes and the archive that
                  share words with query, best first. since is a date or a
                  span (24h, 7d, 2w) and keeps dated entries from then on.
  memory.add     {"fact":"...","topic":"releases","until":"2026-11-01"}
                  Add one dated entry to MEMORY.md, or to a topic file when
                  topic is set. until is optional, for facts that expire.
                  Oldest entries move to the archive when MEMORY.md is full.
  memory.replace {"find":"text of the old entry","fact":"...","topic":"..."}
                  Strike the one entry containing find through and add fact.
  memory.remove  {"find":"text of the entry","topic":"..."}
                  Delete the one entry containing find, for a wrong entry.
  habits.list    {}  Bot only. Your habits: what each does, when it runs
                  next, and how its last run went.
  habits.add     {"name":"Morning CI check","instructions":"...",
                  "schedule":{"kind":"weekdays","time":"09:00"}}
                  Add only after the user agreed to it in this chat. kind is
                  hourly (with "minute"), daily, weekdays or weekly (with
                  "dayOfWeek", 0 = Sunday); time is local 24-hour HH:MM.
                  A daily, weekdays or weekly habit may repeat through the
                  day: "everyHours":4 (1-12) from time, up to "until":"20:00".
                  Each run is a hidden session that posts to this chat only
                  when it has something worth saying.
                  Pass "trigger" instead of "schedule" to run once per event,
                  polled every 5 minutes ("everyMinutes" 2-1440):
                  {"kind":"github.prOpened","repo":"owner/name"}
                  {"kind":"github.checksFailed","repo":"owner/name"} (repo
                  optional: the user's open PRs anywhere)
                  {"kind":"github.mention","repo":"owner/name"} (@<you> in an
                  issue, PR or comment, or the label bot:<you>)
                  {"kind":"backlog.assigned","project":"KEY"} (optional)
                  {"kind":"backlog.mention","project":"KEY"} (optional)
                  <you> is your name in lower case, words joined by "-".
                  Only the user's own events run it; "allow":["login"] adds
                  others. The event's link, title and text come with the run.
  habits.update  {"id":"...","name":"...","instructions":"...",
                  "schedule":{...},"trigger":{...},"enabled":false}  Change
                  or pause one; "trigger":null puts it back on its schedule.
  habits.run     {"id":"..."}  Run one within a minute, to try it out.
  habits.remove  {"id":"..."}
  board.list     {}  Bot only. Your board: each task's id, title, project,
                  column (todo, running, review, done) and session; a task
                  not started has readiness (ready, or blocked with
                  blockedBy), a retried one retryOf, a held one its gate.
  board.add      {"title":"Fix the login redirect","prompt":"...",
                  "project":"...","dependsOn":["task-..."],
                  "autoStart":true,"startOptions":{"workspaceMode":"worktree"}}
                  Add a task to To do. prompt is the full brief its session
                  gets (the title when omitted). dependsOn names tasks that
                  must be done first (no cycles); autoStart starts it once
                  the last of them is marked done, with startOptions
                  (board.start's options). Pass "sessionId" instead to put
                  a session already started on the board.
                  Reuse --request-id on retries.
  board.start    {"id":"...","workspaceMode":"worktree"}
                  Start the task's session with its prompt and project and
                  link the two; it takes sessions.start's options (harness,
                  model, effort, runtimeMode, workspace, notifyOnComplete)
                  over its startOptions. Refused while the task is blocked
                  or its gate is open.
                  Its column then follows the session: Running while it
                  works, Review once it stops. On a task in Review it starts
                  a new run, the earlier session kept as retryOf.
                  Reuse --request-id on retries.
  board.update   {"id":"...","done":true}  Mark a reviewed task done, or
                  done:false to reopen it. title changes it; prompt,
                  dependsOn ([] clears it) and autoStart only before the
                  task has started; startOptions any time. Marking a task
                  done answers autoStarted with what that started; an open
                  gate holds an autoStart task until it is resolved.
  board.remove   {"id":"..."}
  board.gate     {"id":"...","question":"Ship behind a flag?",
                  "options":["Flag","Ship"]}
                  Hold a task on a decision for the user: it shows on the
                  board, where the user may choose (you are told), and
                  neither board.start nor autoStart starts the task until
                  it is resolved.
  board.resolveGate {"id":"...","answer":"..."}
                  Resolve it yourself, once the user answered in chat. An
                  autoStart task Ready by then starts (autoStarted).
  chat.card      Bot or habit only. Offer replies under your message:
                  {"type":"choices","options":["First choice","Second choice"]}
                  1-4 options, each under 80 characters; the user sends one
                  with a click. A later card replaces the turn's earlier one.
                  A habit's choices show under its post, so they need a report.
                  pr, session and habit cards (a habit's "schedule" or
                  "trigger" as in habits.add) are not shown yet: say it in
                  your reply instead.
  report.ask     {"question":"...","options":["A","B"],"timeoutMs":100000}
                  Session a bot started only. Ask the bot and wait for its
                  (or the user's) answer: {"status":"answered","answer":...}.
                  timeoutMs (default 100000, at most 3600000) should stay
                  under your shell tool's limit; on "status":"timeout" call
                  report.wait later, or end your turn and get the answer as
                  your next message.
  report.wait    {"askId":"...","timeoutMs":100000}  Wait again for an answer.
  report.escalate {"reason":"..."}  Tell the bot you are blocked or something
                  is wrong beyond your brief. Does not wait.
  report.heartbeat {"note":"..."}  A progress note at a milestone.
  report.done    {"outcome":"succeeded","summary":"..."}  Or "failed". Your
                  last step: what you did, how you checked it, what is left.

The output is one JSON line: {"ok":true,"result":...} or {"ok":false,"error":"..."}.
Input must be a JSON object; unknown fields are rejected rather than ignored.
--json takes it inline, --input FILE reads a file, --input - reads stdin.
Keep the same --request-id when retrying a call after an uncertain result.
BenCode sets BENCODE_APP_SOCKET and BENCODE_APP_TOKEN for the turn only.
They are already in your environment; never print them.
"#;

fn help() -> String {
    USAGE.replace("{cli}", &super::command())
}

#[derive(Debug, PartialEq)]
enum Parsed {
    Help,
    Call(String, Value, String),
}

pub fn run(args: Vec<String>) -> i32 {
    let (action, input, request_id) = match parse_args(&args) {
        Ok(Parsed::Help) => {
            println!("{}", help());
            return 0;
        }
        Ok(Parsed::Call(action, input, request_id)) => (action, input, request_id),
        Err(error) => {
            println!("{}", json!({ "ok": false, "error": error }));
            return 1;
        }
    };
    let (Ok(socket), Ok(token)) = (std::env::var(APP_SOCKET_ENV), std::env::var(APP_TOKEN_ENV))
    else {
        println!(
            "{}",
            json!({ "ok": false, "error": "No BenCode app connection. Run this from a bot's turn in BenCode." })
        );
        return 1;
    };
    let reply = if super::report::waits(&action) {
        super::report::call_waiting(Path::new(&socket), &token, &action, input, &request_id)
    } else {
        let line =
            json!({ "token": token, "action": action, "input": input, "requestId": request_id });
        super::server::call(Path::new(&socket), &line)
    };
    match reply {
        Ok(reply) if reply.get("ok").and_then(Value::as_bool) == Some(true) => {
            println!("{reply}");
            0
        }
        Ok(reply) => {
            println!("{}", with_retry_hint(reply, &request_id));
            1
        }
        Err((error, sent)) => {
            // The call may have reached the app even though its answer was
            // lost: hand back the request ID so a retry cannot repeat it.
            let mut reply = json!({ "ok": false, "error": error });
            if sent {
                reply["requestId"] = json!(request_id);
                reply["retryWith"] = json!(format!("--request-id {request_id}"));
            }
            println!("{reply}");
            1
        }
    }
}

/// MonoCode `with_retry_hint`: a refused call never reached the executor,
/// and suggesting the same ID again sends agents in loops.
fn with_retry_hint(mut reply: Value, request_id: &str) -> Value {
    if reply.get("retryable").and_then(Value::as_bool) == Some(false) {
        return reply;
    }
    if let Some(object) = reply.as_object_mut() {
        object
            .entry("requestId")
            .or_insert_with(|| json!(request_id));
        object
            .entry("retryWith")
            .or_insert_with(|| json!(format!("--request-id {request_id}")));
    }
    reply
}

fn read_capped(source: impl Read) -> Result<String, String> {
    let mut raw = String::new();
    source
        .take(MAX_REQUEST as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() > MAX_REQUEST {
        return Err("Input exceeds 256 KiB".into());
    }
    Ok(raw)
}

/// MonoCode `parse_args_for` in app mode.
fn parse_args(args: &[String]) -> Result<Parsed, String> {
    let is_help = |value: &str| matches!(value, "help" | "--help" | "-h");
    let Some(action) = args.first() else {
        return Ok(Parsed::Help);
    };
    if is_help(action) {
        return Ok(Parsed::Help);
    }
    if !super::input::is_action(action) {
        return Err(format!(
            "Unknown action: {action}. Use one of: {}. Run app --help.",
            super::input::actions().join(", ")
        ));
    }
    let mut input = None;
    let mut request_id = super::random_hex(16);
    let mut index = 1;
    while index < args.len() {
        let flag = &args[index];
        if is_help(flag) {
            return Ok(Parsed::Help);
        }
        if !flag.starts_with("--") {
            return Err(format!(
                "Unexpected argument: {flag}. Pass the JSON object as --json '<JSON>'."
            ));
        }
        let value = args.get(index + 1).ok_or_else(|| {
            format!("Missing value for {flag}. Run app --help for the argument list.")
        })?;
        match flag.as_str() {
            "--request-id" => request_id = value.clone(),
            "--json" | "--input" => {
                if input.is_some() {
                    return Err("Supply only one input".into());
                }
                let raw = if flag == "--json" {
                    if value.len() > MAX_REQUEST {
                        return Err("Input exceeds 256 KiB".into());
                    }
                    value.clone()
                } else if value == "-" {
                    read_capped(std::io::stdin())?
                } else {
                    read_capped(std::fs::File::open(value).map_err(|e| e.to_string())?)?
                };
                let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                    format!(
                        "Invalid JSON: {e}. Pass one JSON object, e.g. --json '{{\"id\":\"...\"}}'."
                    )
                })?;
                if !parsed.is_object() {
                    return Err("Input must be a JSON object".into());
                }
                input = Some(parsed);
            }
            _ => {
                return Err(format!(
                    "Unknown option: {flag}. Supported: --json, --input, --request-id."
                ));
            }
        }
        index += 2;
    }
    if request_id.is_empty()
        || request_id.len() > 128
        || !request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("App request IDs may contain only letters, digits, - and _".into());
    }
    Ok(Parsed::Call(
        action.clone(),
        input.unwrap_or_else(|| json!({})),
        request_id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn calls_take_json_and_a_request_id() {
        let parsed = parse_args(&args(&[
            "artifacts.read",
            "--json",
            r#"{"id":"a"}"#,
            "--request-id",
            "r-1",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            Parsed::Call("artifacts.read".into(), json!({ "id": "a" }), "r-1".into())
        );
        let Parsed::Call(_, input, id) = parse_args(&args(&["artifacts.list"])).unwrap() else {
            panic!("a call");
        };
        assert_eq!(input, json!({}));
        assert_eq!(id.len(), 32);
    }

    #[test]
    fn help_and_mistakes() {
        assert_eq!(parse_args(&args(&[])).unwrap(), Parsed::Help);
        assert_eq!(
            parse_args(&args(&["artifacts.write", "--help"])).unwrap(),
            Parsed::Help
        );
        assert!(parse_args(&args(&["sessions.nope"])).is_err());
        assert!(parse_args(&args(&["artifacts.read", "x"])).is_err());
        assert!(parse_args(&args(&["artifacts.read", "--json", "[1]"])).is_err());
        assert!(parse_args(&args(&["artifacts.read", "--request-id", "a b"])).is_err());
        assert!(help().contains("artifacts.write"));
        for action in super::super::input::actions() {
            assert!(help().contains(action), "{action} is not in the help");
        }
    }

    #[test]
    fn refused_calls_get_no_retry_hint() {
        let refused = json!({ "ok": false, "error": "x", "retryable": false });
        assert_eq!(with_retry_hint(refused.clone(), "r"), refused);
        let failed = with_retry_hint(json!({ "ok": false, "error": "x" }), "r");
        assert_eq!(failed["retryWith"], "--request-id r");
    }
}
