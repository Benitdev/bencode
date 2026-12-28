//! How an agent CLI starts an MCP server BenCode offers it (the in-app
//! browser's, `browser/mcp.rs` in the app; Backlog's, `backlog/mcp.rs`):
//! the harnesses write each into the CLI's own MCP config.

use std::time::Duration;

/// The in-app browser's server, as the agents list its tools
/// (`mcp__bencode-browser__…`), scoped to the interactive turn that receives it.
pub const BROWSER_SERVER: &str = "bencode-browser";
pub const BROWSER_TURN_ENV: &str = "BENCODE_BROWSER_TURN";
/// Local desktop control, scoped to the turn that receives it.
pub const COMPUTER_SERVER: &str = "bencode-computer";
pub const COMPUTER_TURN_ENV: &str = "BENCODE_COMPUTER_TURN";
/// The connected Backlog space's server.
pub const BACKLOG_SERVER: &str = "bencode-backlog";
/// How long an agent waits for one of its tools, where the agent takes a
/// limit. Some give up after a minute, while a video still uploads: trying
/// again would post it twice. The server gives up on its files sooner.
pub const BACKLOG_TOOL_TIMEOUT: Duration = Duration::from_secs(600);
/// The argument its tools take local files to attach in. An approval names
/// them (`harness::with_attached_files`), so both read the name from here.
pub const ATTACHMENT_PATHS: &str = "attachmentPaths";
/// The connected Jira site's server.
pub const JIRA_SERVER: &str = "bencode-jira";

/// One server: its name in the CLI's MCP config, and the command and
/// arguments that start it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpLaunch {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}
