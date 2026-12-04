//! `bencode --browser-mcp <socket>`: the MCP server the agent CLIs start
//! (stdio, `mcp/server.rs`). It knows the tools; each call goes to the app
//! over `socket` and acts on the open browser tabs.

use std::path::Path;

use bencode_core::mcp::BROWSER_TURN_ENV;
use serde_json::{Value, json};

use crate::mcp::bridge::{self, ToolRequest};
use crate::mcp::server::{self, Reply, Server};

pub fn run(socket: &Path) -> i32 {
    let turn = std::env::var(BROWSER_TURN_ENV).unwrap_or_default();
    server::run(&Browser {
        socket,
        turn: &turn,
    })
}

struct Browser<'a> {
    socket: &'a Path,
    turn: &'a str,
}

impl Server for Browser<'_> {
    fn name(&self) -> &'static str {
        super::BROWSER_SERVER
    }

    fn instructions(&self) -> &'static str {
        "These tools drive the browser tabs open in BenCode, the app the user is talking to \
        you from; the user sees the same page. Use browser_navigate and browser_tabs to open \
        and switch tabs, browser_snapshot to read the page and number its interactive elements \
        (including labels and Shadow DOM), browser_click / browser_hover / browser_type / \
        browser_select / browser_fill_form / browser_press_key / browser_scroll / browser_drag \
        to interact, browser_screenshot (full page or cropped to an element) and browser_inspect \
        (DOM + computed CSS) to inspect UI, browser_console / browser_network / browser_storage \
        to debug runtime errors, API calls and state, browser_wait to wait for text/selectors/\
        URL/network idle, and browser_dialog to handle JS alerts/confirms/prompts."
    }

    fn tools(&self) -> Value {
        tools()
    }

    fn call(&self, tool: &str, args: &Value) -> Reply {
        if self.turn.is_empty() {
            return Reply::error(
                "Browser tools are available only in the interactive BenCode turn that launched them.",
            );
        }
        let request = ToolRequest {
            token: String::new(),
            computer_turn: None,
            browser_turn: Some(self.turn.into()),
            tool: tool.to_string(),
            args: args.clone(),
        };
        let reply = bridge::call(self.socket, &request)
            .unwrap_or_else(|err| bridge::ToolReply::error(format!("{err:#}")));
        Reply {
            ok: reply.ok,
            text: reply.text,
            image: reply.image,
            image_mime: reply.image_mime,
        }
    }
}

fn element_args() -> Value {
    json!({
        "ref": { "type": "integer" },
        "selector": { "type": "string" },
    })
}

fn tools() -> Value {
    // Keep schemas concise so browser + backlog + computer tools all fit
    // inside Antigravity's ~20 KB eager MCP budget.
    let mut click_args = element_args();
    click_args["doubleClick"] = json!({ "type": "boolean" });
    click_args["button"] = json!({ "type": "string" });
    click_args["modifiers"] = json!({ "type": "array", "items": { "type": "string" } });

    let mut type_args = element_args();
    type_args["text"] = json!({ "type": "string" });
    type_args["append"] = json!({ "type": "boolean" });
    type_args["submit"] = json!({ "type": "boolean" });

    let mut press_args = element_args();
    press_args["key"] = json!({ "type": "string" });

    let mut select_args = element_args();
    select_args["value"] = json!({ "type": "string" });
    select_args["values"] = json!({ "type": "array", "items": { "type": "string" } });

    let mut scroll_args = element_args();
    scroll_args["direction"] = json!({ "type": "string" });
    scroll_args["amount"] = json!({ "type": "number" });
    scroll_args["intoView"] = json!({ "type": "boolean" });

    let mut screenshot_args = element_args();
    screenshot_args["pad"] = json!({ "type": "number" });
    screenshot_args["maxWidth"] = json!({ "type": "integer" });

    let mut inspect_args = element_args();
    inspect_args["styles"] = json!({ "type": "array", "items": { "type": "string" } });

    json!([
        {
            "name": "browser_navigate",
            "description": "Open URL in tab.",
            "inputSchema": {
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"],
            },
        },
        {
            "name": "browser_tabs",
            "description": "Manage tabs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "new", "select", "close"] },
                    "id": { "type": "integer" },
                    "url": { "type": "string" },
                },
                "required": ["action"],
            },
        },
        {
            "name": "browser_history",
            "description": "Tab history/reload.",
            "inputSchema": {
                "type": "object",
                "properties": { "action": { "type": "string", "enum": ["back", "forward", "reload", "hard_reload"] } },
                "required": ["action"],
            },
        },
        {
            "name": "browser_snapshot",
            "description": "Read page text & element refs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "maxText": { "type": "integer" },
                },
            },
        },
        {
            "name": "browser_screenshot",
            "description": "Screenshot tab or ref/selector.",
            "inputSchema": { "type": "object", "properties": screenshot_args },
        },
        {
            "name": "browser_click",
            "description": "Click ref/selector.",
            "inputSchema": { "type": "object", "properties": click_args },
        },
        {
            "name": "browser_hover",
            "description": "Hover ref/selector.",
            "inputSchema": { "type": "object", "properties": element_args() },
        },
        {
            "name": "browser_type",
            "description": "Type into ref/selector.",
            "inputSchema": { "type": "object", "properties": type_args, "required": ["text"] },
        },
        {
            "name": "browser_select",
            "description": "Select dropdown option(s).",
            "inputSchema": { "type": "object", "properties": select_args },
        },
        {
            "name": "browser_fill_form",
            "description": "Fill multiple form fields (each: ref/selector + value/values/checked).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "fields": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "ref": { "type": "integer" },
                                "selector": { "type": "string" },
                                "value": {},
                                "values": { "type": "array", "items": { "type": "string" } },
                                "checked": { "type": "boolean" },
                            },
                        },
                    },
                    "submit": { "type": "boolean" },
                },
                "required": ["fields"],
            },
        },
        {
            "name": "browser_press_key",
            "description": "Press key/combo.",
            "inputSchema": {
                "type": "object",
                "properties": press_args,
                "required": ["key"],
            },
        },
        {
            "name": "browser_scroll",
            "description": "Scroll page/element.",
            "inputSchema": { "type": "object", "properties": scroll_args },
        },
        {
            "name": "browser_drag",
            "description": "Drag element to target.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "fromRef": { "type": "integer" },
                    "fromSelector": { "type": "string" },
                    "toRef": { "type": "integer" },
                    "toSelector": { "type": "string" },
                },
            },
        },
        {
            "name": "browser_evaluate",
            "description": "Run JS in page.",
            "inputSchema": {
                "type": "object",
                "properties": { "expression": { "type": "string" } },
                "required": ["expression"],
            },
        },
        {
            "name": "browser_inspect",
            "description": "Inspect element DOM & CSS.",
            "inputSchema": { "type": "object", "properties": inspect_args },
        },
        {
            "name": "browser_console",
            "description": "Read console logs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "level": { "type": "string" },
                    "search": { "type": "string" },
                    "limit": { "type": "integer" },
                    "clear": { "type": "boolean" },
                },
            },
        },
        {
            "name": "browser_network",
            "description": "Inspect fetch/XHR requests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "url": { "type": "string" },
                    "method": { "type": "string" },
                    "failedOnly": { "type": "boolean" },
                    "includeResources": { "type": "boolean" },
                    "limit": { "type": "integer" },
                    "clear": { "type": "boolean" },
                },
            },
        },
        {
            "name": "browser_storage",
            "description": "Read/edit storage or cookies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["local", "session", "cookies"] },
                    "action": { "type": "string", "enum": ["list", "get", "set", "remove", "clear"] },
                    "key": { "type": "string" },
                    "value": { "type": "string" },
                    "prefix": { "type": "string" },
                    "includeValues": { "type": "boolean" },
                },
            },
        },
        {
            "name": "browser_wait",
            "description": "Wait for condition or ms.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "textGone": { "type": "string" },
                    "selector": { "type": "string" },
                    "selectorGone": { "type": "string" },
                    "url": { "type": "string" },
                    "networkIdle": { "type": "boolean" },
                    "ms": { "type": "integer" },
                },
            },
        },
        {
            "name": "browser_zoom",
            "description": "Get/set tab zoom.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "percent": { "type": "integer" },
                    "action": { "type": "string", "enum": ["get", "in", "out", "reset"] },
                },
            },
        },
        {
            "name": "browser_dialog",
            "description": "Handle JS dialogs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "accept", "dismiss", "reset"] },
                    "promptText": { "type": "string" },
                },
                "required": ["action"],
            },
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(line: &str) -> Option<Value> {
        let browser = Browser {
            socket: Path::new("/nonexistent/bencode.sock"),
            turn: "test-turn",
        };
        server::handle(&browser, line)
    }

    #[test]
    fn introduces_itself_as_the_browser() {
        let reply = ask(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
        assert_eq!(reply["result"]["serverInfo"]["name"], "bencode-browser");
    }

    #[test]
    fn tools_are_listed_with_schemas() {
        let reply = ask(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert!(
            tools.len() >= 20,
            "expected >= 20 tools, got {}",
            tools.len()
        );
        let bytes = server::schema_bytes(&reply["result"]["tools"]);
        assert!(
            bytes <= 5_200,
            "Browser MCP schemas grew to {bytes} bytes (budget: 5200)"
        );
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
        assert!(
            tools
                .iter()
                .all(|t| t["name"].as_str().unwrap().starts_with("browser_"))
        );
        let fill_form = tools
            .iter()
            .find(|t| t["name"] == "browser_fill_form")
            .unwrap();
        let item_props = &fill_form["inputSchema"]["properties"]["fields"]["items"]["properties"];
        for key in ["ref", "selector", "value", "values", "checked"] {
            assert!(
                item_props.get(key).is_some(),
                "browser_fill_form item schema missing {key}"
            );
        }
        for expected in [
            "browser_navigate",
            "browser_tabs",
            "browser_snapshot",
            "browser_screenshot",
            "browser_click",
            "browser_hover",
            "browser_type",
            "browser_select",
            "browser_fill_form",
            "browser_scroll",
            "browser_drag",
            "browser_inspect",
            "browser_network",
            "browser_storage",
            "browser_wait",
            "browser_zoom",
            "browser_dialog",
        ] {
            assert!(
                tools.iter().any(|t| t["name"] == expected),
                "missing tool {expected}"
            );
        }
    }

    #[test]
    fn a_call_without_the_app_is_a_tool_error() {
        let reply = ask(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_snapshot","arguments":{}}}"#)
            .unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not reachable")
        );
    }

    #[test]
    fn a_call_without_turn_credential_is_refused() {
        let browser = Browser {
            socket: Path::new("/nonexistent/bencode.sock"),
            turn: "",
        };
        let reply = server::handle(
            &browser,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"browser_snapshot","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("interactive BenCode turn")
        );
    }
}
