//! Translate Codex child threads to the shared Agent tool and its step trail.
use std::collections::HashMap;

use serde_json::{Value, json};

use super::{AgentEvent, str_field, tool_failed, tool_output, tool_start};
use crate::harness::{AgentStep, StepKind, summarize_tool_input};

#[derive(Default)]
pub(super) struct Subagents(HashMap<String, Run>);

struct Run {
    call_id: String,
    report: String,
    finished: bool,
}

impl Subagents {
    // Both subAgentActivity and collabAgentToolCall can describe the same run.
    // A spawn call completes when the child is created, before its work ends.
    fn start(
        &mut self,
        thread: &str,
        title: &str,
        model: Option<&str>,
        events: &mut Vec<AgentEvent>,
    ) {
        let run = self.0.entry(thread.to_owned()).or_insert_with(|| {
            let call_id = format!("codex-agent-{thread}");
            events.push(AgentEvent::ToolCallStart {
                id: call_id.clone(),
                name: "Agent".into(),
                input: json!({"description": title}),
            });
            Run {
                call_id,
                report: String::new(),
                finished: false,
            }
        });
        if let Some(model) = model {
            events.push(AgentEvent::AgentModel {
                call_id: run.call_id.clone(),
                model: model.into(),
            });
        }
    }

    pub(super) fn route(
        &mut self,
        root: &str,
        method: &str,
        params: &Value,
        events: &mut Vec<AgentEvent>,
    ) -> bool {
        if let Some(thread) = str_field(params, "threadId").filter(|id| *id != root) {
            if let Some(run) = self.0.get_mut(thread) {
                run.notify(method, params, events);
            }
            return true;
        }
        if method == "thread/started" {
            let child = &params["thread"];
            if str_field(child, "parentThreadId").or_else(|| {
                child
                    .pointer("/source/subagent/thread_spawn/parent_thread_id")
                    .and_then(Value::as_str)
            }) == Some(root)
                && let Some(id) = str_field(child, "id")
            {
                let title = child
                    .pointer("/source/subagent/thread_spawn/agent_path")
                    .and_then(Value::as_str)
                    .or_else(|| str_field(child, "agentNickname"))
                    .unwrap_or(id);
                self.start(id, title, None, events);
            }
            return true;
        }
        if !matches!(method, "item/started" | "item/completed") {
            return false;
        }
        let item = &params["item"];
        match str_field(item, "type") {
            Some("subAgentActivity") => {
                if let Some(id) = str_field(item, "agentThreadId") {
                    match str_field(item, "kind") {
                        Some("started") => self.start(
                            id,
                            str_field(item, "agentPath").unwrap_or(id),
                            str_field(item, "model"),
                            events,
                        ),
                        Some(kind @ ("completed" | "interrupted")) => {
                            if let Some(run) = self.0.get_mut(id) {
                                run.finish(kind, None, events);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("collabAgentToolCall") => {
                if item["tool"] == "spawnAgent" {
                    for id in item["receiverThreadIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        self.start(
                            id,
                            str_field(item, "prompt").unwrap_or(id),
                            str_field(item, "model"),
                            events,
                        );
                    }
                }
                if let Some(states) = item["agentsStates"].as_object() {
                    for (id, state) in states {
                        if let Some(run) = self.0.get_mut(id)
                            && let Some(status) = str_field(state, "status")
                        {
                            run.finish(status, str_field(state, "message"), events);
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }
}

impl Run {
    fn finish(&mut self, status: &str, message: Option<&str>, events: &mut Vec<AgentEvent>) {
        if self.finished || matches!(status, "running" | "pendingInit" | "inProgress") {
            return;
        }
        self.finished = true;
        events.push(AgentEvent::ToolCallFinish {
            id: self.call_id.clone(),
            success: status == "completed",
            patch: None,
            output: message.unwrap_or(&self.report).to_owned(),
        });
    }

    fn notify(&mut self, method: &str, params: &Value, events: &mut Vec<AgentEvent>) {
        if self.finished {
            return;
        }
        if method == "turn/completed" {
            self.finish(
                str_field(&params["turn"], "status").unwrap_or("completed"),
                params
                    .pointer("/turn/error/message")
                    .and_then(Value::as_str),
                events,
            );
            return;
        }
        // Completed items contain the full text, including streamed deltas.
        if !matches!(method, "item/started" | "item/completed") {
            return;
        }
        let item = &params["item"];
        let Some(id) = str_field(item, "id") else {
            return;
        };
        let mut step = AgentStep {
            id: id.into(),
            kind: StepKind::Tool,
            text: String::new(),
            tool_name: None,
            status: None,
            detail: None,
        };
        if let Some(AgentEvent::ToolCallStart { name, input, .. }) = tool_start(item) {
            step.text = summarize_tool_input(&name, &input);
            step.tool_name = Some(name);
            let status = if method == "item/started" {
                "in_progress"
            } else if tool_failed(item) {
                let output = tool_output(item);
                step.detail = (!output.is_empty()).then_some(output);
                "failed"
            } else {
                "completed"
            };
            step.status = Some(status.into());
        } else if method == "item/completed"
            && matches!(str_field(item, "type"), Some("agentMessage" | "plan"))
        {
            step.kind = StepKind::Message;
            step.text = str_field(item, "text").unwrap_or_default().into();
            self.report.clone_from(&step.text);
        } else if method == "item/completed" && item["type"] == "reasoning" {
            step.kind = StepKind::Reasoning;
            step.text = item["summary"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
        } else {
            return;
        }
        events.push(AgentEvent::AgentStep {
            call_id: self.call_id.clone(),
            step,
        });
    }
}
