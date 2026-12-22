//! agy 1.6.1 finishes invoke_subagent at spawn. The child trail lives in
//! brain/<child>/.system_generated, outside the parent's ACP stream.
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::harness::{
    AgentEvent, AgentStep, DoneStatus, StepKind, str_field, summarize_tool_input,
};
use serde_json::Value;

const POLL: Duration = Duration::from_millis(750);
const LIMIT: u64 = 2 * 1024 * 1024;

pub(in crate::harness) struct Runs {
    brain: PathBuf,
    parent: String,
    seen: HashSet<String>,
    active: HashMap<String, Child>,
    next: Instant,
}

#[derive(Default)]
struct Child {
    role: String,
    prompt: String,
    transcript: Option<PathBuf>,
    offset: u64,
    model: String,
    pending: HashMap<u64, (AgentStep, Option<String>)>,
    report: String,
    result: Option<bool>,
    spawn: Option<AgentEvent>,
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn descriptors(dir: &Path) -> impl Iterator<Item = String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_stem()?.to_str()?;
            (path.extension()? == "json" && safe_id(id) && e.file_type().ok()?.is_file())
                .then(|| id.to_owned())
        })
}

impl Runs {
    pub(in crate::harness) fn new(brain: PathBuf) -> Self {
        Self {
            brain,
            parent: String::new(),
            seen: HashSet::new(),
            active: HashMap::new(),
            next: Instant::now(),
        }
    }

    fn directory(&self) -> PathBuf {
        self.brain
            .join(&self.parent)
            .join(".system_generated/subagents")
    }

    pub(in crate::harness) fn begin(&mut self, id: &str) {
        if safe_id(id) && self.parent != id {
            self.parent = id.into();
            // A resumed conversation may have delegated the same task before.
            self.seen = descriptors(&self.directory()).collect();
        }
    }

    pub(in crate::harness) fn interval(&self) -> Option<Duration> {
        (!self.active.is_empty()).then(|| self.next.saturating_duration_since(Instant::now()))
    }

    fn discover(&mut self) {
        if self.active.values().all(|run| run.transcript.is_some()) {
            return;
        }
        let dir = self.directory();
        for id in descriptors(&dir) {
            if self.seen.contains(&id) {
                continue;
            }
            let Some(meta) = File::open(dir.join(format!("{id}.json")))
                .ok()
                .and_then(|f| serde_json::from_reader::<_, Value>(f.take(65536)).ok())
            else {
                continue;
            };
            if meta["conversationId"] != id {
                continue;
            }
            let path = self
                .brain
                .join(&id)
                .join(".system_generated/logs/transcript.jsonl");
            let Some(first) = File::open(&path)
                .ok()
                .and_then(|f| BufReader::new(f.take(LIMIT)).lines().next()?.ok())
                .and_then(|line| serde_json::from_str::<Value>(&line).ok())
            else {
                continue;
            };
            let content = str_field(&first, "content").unwrap_or_default();
            if !content.contains(&format!(" sender={} ", self.parent)) {
                continue;
            }
            // Simultaneous spawns may share a step index or a role.
            let Some(run) = self.active.values_mut().find(|run| {
                run.transcript.is_none()
                    && meta["subagentDescriptor"]["role"] == run.role
                    && content.split_once(" content=").is_some_and(|(_, text)| {
                        text.trim_end_matches("\n</SYSTEM_MESSAGE>").trim() == run.prompt.trim()
                    })
            }) else {
                continue;
            };
            run.transcript = Some(path);
            self.seen.insert(id);
        }
    }

    pub(in crate::harness) fn on_quiet(&mut self) -> Vec<AgentEvent> {
        self.next = Instant::now();
        let mut events = Vec::new();
        self.update(&mut events);
        events
    }

    pub(in crate::harness) fn update(&mut self, events: &mut Vec<AgentEvent>) {
        if self.parent.is_empty() {
            return;
        }
        events.retain(|event| {
            match event {
                AgentEvent::ToolCallStart { id, name, input } if name == "Task" => {
                    if let (Some(role), Some(prompt)) =
                        (str_field(input, "Role"), str_field(input, "Prompt"))
                    {
                        self.active.entry(id.clone()).or_insert_with(|| Child {
                            role: role.into(),
                            prompt: prompt.into(),
                            ..Default::default()
                        });
                        self.next = Instant::now();
                    }
                }
                AgentEvent::ToolCallFinish { id, success, .. } => {
                    if !success {
                        self.active.remove(id);
                    } else if let Some(run) = self.active.get_mut(id) {
                        run.spawn = Some(event.clone());
                        self.next = Instant::now();
                        return false;
                    }
                }
                _ => {}
            }
            true
        });
        if self.active.is_empty() {
            return;
        }
        let done = events
            .iter()
            .position(|e| matches!(e, AgentEvent::Done(_)))
            .map(|i| events.remove(i));
        if done.is_none() && Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + POLL;
        self.discover();
        self.active.retain(|id, run| {
            run.read(id, &self.parent, events);
            if run.spawn.is_some()
                && let Some(success) = run.result
            {
                events.push(AgentEvent::ToolCallFinish {
                    id: id.clone(),
                    output: std::mem::take(&mut run.report),
                    success,
                    patch: None,
                });
                return false;
            }
            if let Some(end) = &done {
                if matches!(end, AgentEvent::Done(DoneStatus::Completed))
                    && let Some(mut finish) = run.spawn.take()
                {
                    if let AgentEvent::ToolCallFinish { output, .. } = &mut finish
                        && !run.report.is_empty()
                    {
                        *output = std::mem::take(&mut run.report);
                    }
                    events.push(finish);
                }
                return false;
            }
            true
        });
        events.extend(done);
    }
}

impl Child {
    fn read(&mut self, id: &str, parent: &str, events: &mut Vec<AgentEvent>) {
        let Some(path) = &self.transcript else {
            return;
        };
        let Ok(mut file) = File::open(path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut reader = BufReader::new(file.take(LIMIT));
        let mut line = Vec::new();
        while let Ok(n) = reader.read_until(b'\n', &mut line) {
            if n as u64 == LIMIT && !line.ends_with(b"\n") {
                // Skip an oversized record without getting stuck rereading it.
                self.offset += n as u64;
                break;
            }
            if n == 0 || !line.ends_with(b"\n") {
                break;
            }
            self.offset += n as u64;
            if let Ok(row) = serde_json::from_slice::<Value>(&line) {
                self.row(id, parent, &row, events);
            }
            line.clear();
        }
    }

    fn row(&mut self, id: &str, parent: &str, row: &Value, events: &mut Vec<AgentEvent>) {
        let Some(index) = row["step_index"].as_u64() else {
            return;
        };
        let emit = |step| AgentEvent::AgentStep {
            call_id: id.into(),
            step,
        };
        if row["type"] != "PLANNER_RESPONSE" {
            if let Some((mut step, message)) = self.pending.remove(&index) {
                if row["status"] == "DONE"
                    && let Some(message) = message
                {
                    self.report = message;
                }
                step.status = Some(
                    if row["status"] == "DONE" {
                        "completed"
                    } else {
                        "failed"
                    }
                    .into(),
                );
                events.push(emit(step));
            }
            return;
        }
        if let Some(model) = str_field(row, "model")
            && self.model != model
        {
            self.model = model.into();
            events.push(AgentEvent::AgentModel {
                call_id: id.into(),
                model: model.into(),
            });
        }
        let calls = row["tool_calls"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some(text) = str_field(row, "content").filter(|s| !s.trim().is_empty()) {
            events.push(emit(AgentStep {
                id: format!("message-{index}"),
                kind: StepKind::Message,
                text: text.into(),
                tool_name: None,
                status: None,
                detail: None,
            }));
            if calls.is_empty() && self.report.is_empty() {
                self.report = text.into();
            }
        }
        if calls.is_empty() && matches!(str_field(row, "status"), Some("DONE" | "ERROR" | "FAILED"))
        {
            self.result = Some(row["status"] == "DONE");
        }
        for (i, call) in calls.iter().enumerate() {
            let Some(name) = str_field(call, "name") else {
                continue;
            };
            let mut args = call["args"].clone();
            if let Some(map) = args.as_object_mut() {
                for v in map.values_mut() {
                    if let Some(s) = v.as_str()
                        && let Ok(decoded) = serde_json::from_str::<String>(s)
                    {
                        *v = Value::String(decoded);
                    }
                }
            }
            let message = if name == "send_message" && args["Recipient"] == parent {
                str_field(&args, "Message").map(String::from)
            } else {
                None
            };
            let Some(n) = index.checked_add(1 + i as u64) else {
                continue;
            };
            let step = AgentStep {
                id: format!("tool-{n}"),
                kind: StepKind::Tool,
                text: summarize_tool_input(name, &super::with_common_keys(name, &args)),
                tool_name: Some(name.into()),
                status: Some("in_progress".into()),
                detail: None,
            };
            events.push(emit(step.clone()));
            self.pending.insert(n, (step, message));
        }
    }
}
