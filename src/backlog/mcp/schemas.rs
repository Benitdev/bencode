//! Tool definitions and JSON schemas for `bencode --backlog-mcp`, grouped by
//! [`Toolset`] so `--toolsets` can filter what an agent sees.
//!
//! Descriptions and types stay compact: Antigravity (`agy acp`) packs eager
//! MCP tools smallest-first into a ~21 KB total schema budget across all
//! attached servers and silently drops overflowing tools.

use bencode_core::mcp::ATTACHMENT_PATHS;
use serde_json::{Value, json};

use super::Toolset;

pub(super) fn all_tools() -> Vec<(Toolset, Value)> {
    // The server parses names, numeric ids (as numbers or strings), "me",
    // issue keys/URLs and empty strings (to clear) uniformly, so "string"
    // schemas both save bytes and keep a concrete Gemini STRING type.
    let s = json!({ "type": "string" });
    let str_or_null = json!({ "type": ["string", "null"] });
    let i = json!({ "type": "integer" });
    let b = json!({ "type": "boolean" });
    let str_list = json!({ "type": "array", "items": { "type": "string" } });
    let num_or_null = json!({ "type": ["number", "null"] });
    let order = json!({ "type": "string" });

    let custom_fields_write = json!({
        "type": "array",
        "items": { "type": "object" },
    });

    let mut search_props = serde_json::Map::new();
    for (k, v) in [
        ("project", s.clone()),
        ("keyword", s.clone()),
        ("assignedToMe", b.clone()),
        ("assignee", json!({ "type": ["string", "array"] })),
        ("createdBy", json!({ "type": ["string", "array"] })),
        ("includeClosed", b.clone()),
        ("statuses", str_list.clone()),
        ("issueTypes", str_list.clone()),
        ("categories", str_list.clone()),
        ("milestones", str_list.clone()),
        ("versions", str_list.clone()),
        ("priorities", str_list.clone()),
        ("resolutions", str_list.clone()),
        ("parentIssue", s.clone()),
        ("parentChild", s.clone()),
        ("dueDateSince", s.clone()),
        ("dueDateUntil", s.clone()),
        ("startDateSince", s.clone()),
        ("startDateUntil", s.clone()),
        ("createdSince", s.clone()),
        ("createdUntil", s.clone()),
        ("updatedSince", s.clone()),
        ("updatedUntil", s.clone()),
        ("sort", s.clone()),
        ("order", order.clone()),
        ("offset", i.clone()),
        ("limit", i.clone()),
        ("countOnly", b.clone()),
        (
            "customFields",
            json!({ "type": "array", "items": { "type": "object" } }),
        ),
    ] {
        search_props.insert(k.to_string(), v);
    }

    vec![
        // -------------------------------------------------------------------
        // Space
        // -------------------------------------------------------------------
        (
            Toolset::Space,
            json!({
                "name": "backlog_get_space",
                "description": "Space/user info; activities:true (+ user) for updates.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "includeUsers": b.clone(),
                        "activities": b.clone(),
                        "user": s.clone(),
                        "limit": i.clone(),
                        "minId": i.clone(),
                        "maxId": i.clone(),
                        "order": order.clone(),
                    },
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Project
        // -------------------------------------------------------------------
        (
            Toolset::Project,
            json!({
                "name": "backlog_list_projects",
                "description": "List projects & statuses.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "includeArchived": b.clone() },
                },
            }),
        ),
        (
            Toolset::Project,
            json!({
                "name": "backlog_get_project",
                "description": "Project members, statuses, types, categories, milestones, custom fields.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "includeArchivedMilestones": b.clone(),
                    },
                    "required": ["project"],
                },
            }),
        ),
        (
            Toolset::Project,
            json!({
                "name": "backlog_create_category",
                "description": "Create category (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "project": s.clone(), "name": s.clone() },
                    "required": ["project", "name"],
                },
            }),
        ),
        (
            Toolset::Project,
            json!({
                "name": "backlog_manage_milestone",
                "description": "Manage milestone (when asked; YYYY-MM-DD).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "action": { "type": "string", "enum": ["create", "update", "delete"] },
                        "milestone": s.clone(),
                        "name": s.clone(),
                        "description": s.clone(),
                        "startDate": s.clone(),
                        "releaseDueDate": s.clone(),
                        "archived": b.clone(),
                    },
                    "required": ["project", "action"],
                },
            }),
        ),
        (
            Toolset::Project,
            json!({
                "name": "backlog_manage_project",
                "description": "Manage project (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["create", "update"] },
                        "project": s.clone(),
                        "name": s.clone(),
                        "key": s.clone(),
                        "chartEnabled": b.clone(),
                        "subtaskingEnabled": b.clone(),
                        "grandchildIssueEnabled": b.clone(),
                        "projectLeaderCanEditProjectLeader": b.clone(),
                        "textFormattingRule": s.clone(),
                        "archived": b.clone(),
                    },
                    "required": ["action"],
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Issue
        // -------------------------------------------------------------------
        (
            Toolset::Issue,
            json!({
                "name": "backlog_search_issues",
                "description": "Search/count issues (open unless includeClosed/statuses; YYYY-MM-DD).",
                "inputSchema": {
                    "type": "object",
                    "properties": Value::Object(search_props),
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_get_issue",
                "description": "Read issue (key/URL): fields, hours, milestones, comments.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "key": s.clone(),
                        "comments": b.clone(),
                        "commentOrder": order.clone(),
                        "commentCount": i.clone(),
                        "commentMinId": i.clone(),
                        "commentMaxId": i.clone(),
                        "relatedIssues": b.clone(),
                    },
                    "required": ["key"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_create_issue",
                "description": "Create issue (when asked; YYYY-MM-DD).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "summary": s.clone(),
                        "description": s.clone(),
                        "issueType": s.clone(),
                        "assignee": s.clone(),
                        "priority": s.clone(),
                        "categories": str_list.clone(),
                        "versions": str_list.clone(),
                        "milestones": str_list.clone(),
                        "parentIssue": s.clone(),
                        "startDate": s.clone(),
                        "dueDate": s.clone(),
                        "estimatedHours": { "type": "number" },
                        "actualHours": { "type": "number" },
                        (ATTACHMENT_PATHS): str_list.clone(),
                        "notifiedUsers": str_list.clone(),
                        "customFields": custom_fields_write.clone(),
                    },
                    "required": ["project", "summary"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_update_issue",
                "description": "Update issue (when asked; empty/null clears).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "key": s.clone(),
                        "summary": s.clone(),
                        "description": str_or_null.clone(),
                        "issueType": s.clone(),
                        "status": s.clone(),
                        "assignee": str_or_null.clone(),
                        "priority": s.clone(),
                        "resolution": str_or_null.clone(),
                        "categories": str_list.clone(),
                        "versions": str_list.clone(),
                        "milestones": str_list.clone(),
                        "parentIssue": str_or_null.clone(),
                        "startDate": str_or_null.clone(),
                        "dueDate": str_or_null,
                        "estimatedHours": num_or_null.clone(),
                        "actualHours": num_or_null,
                        "comment": s.clone(),
                        (ATTACHMENT_PATHS): str_list.clone(),
                        "notifiedUsers": str_list.clone(),
                        "customFields": custom_fields_write,
                    },
                    "required": ["key"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_delete_issue",
                "description": "Delete issue (explicit ask).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "key": s.clone() },
                    "required": ["key"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_add_comment",
                "description": "Comment on issue (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "key": s.clone(),
                        "content": s.clone(),
                        (ATTACHMENT_PATHS): str_list.clone(),
                        "notifiedUsers": str_list.clone(),
                    },
                    "required": ["key", "content"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_update_comment",
                "description": "Edit comment (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "key": s.clone(),
                        "commentId": i.clone(),
                        "content": s.clone(),
                    },
                    "required": ["key", "commentId", "content"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_get_attachment",
                "description": "Download attachment (images inline).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "key": s.clone(), "attachmentId": i.clone() },
                    "required": ["key", "attachmentId"],
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_manage_related_issue",
                "description": "Link/unlink issue (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "key": s.clone(),
                        "target": s.clone(),
                        "action": { "type": "string", "enum": ["add", "remove"] },
                    },
                    "required": ["key", "target", "action"],
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Wiki
        // -------------------------------------------------------------------
        (
            Toolset::Wiki,
            json!({
                "name": "backlog_list_wikis",
                "description": "List wikis.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "project": s.clone(), "keyword": s.clone() },
                    "required": ["project"],
                },
            }),
        ),
        (
            Toolset::Wiki,
            json!({
                "name": "backlog_get_wiki",
                "description": "Read wiki.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "wikiId": i.clone() },
                    "required": ["wikiId"],
                },
            }),
        ),
        (
            Toolset::Wiki,
            json!({
                "name": "backlog_create_wiki",
                "description": "Create wiki (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "name": s.clone(),
                        "content": s.clone(),
                        "mailNotify": b.clone(),
                    },
                    "required": ["project", "name", "content"],
                },
            }),
        ),
        (
            Toolset::Wiki,
            json!({
                "name": "backlog_update_wiki",
                "description": "Update wiki (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "wikiId": i.clone(),
                        "name": s.clone(),
                        "content": s.clone(),
                        "mailNotify": b.clone(),
                    },
                    "required": ["wikiId"],
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Document
        // -------------------------------------------------------------------
        (
            Toolset::Document,
            json!({
                "name": "backlog_get_document_tree",
                "description": "Get document tree (UUIDs).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "project": s.clone(), "includeTrash": b.clone() },
                    "required": ["project"],
                },
            }),
        ),
        (
            Toolset::Document,
            json!({
                "name": "backlog_list_documents",
                "description": "Search documents.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "projects": str_list.clone(),
                        "keyword": s.clone(),
                        "sort": s.clone(),
                        "order": order.clone(),
                        "offset": i.clone(),
                        "limit": i.clone(),
                    },
                },
            }),
        ),
        (
            Toolset::Document,
            json!({
                "name": "backlog_get_document",
                "description": "Read document (UUID, paginated).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "documentId": s.clone(),
                        "start": i.clone(),
                        "limit": i.clone(),
                        "comments": b.clone(),
                    },
                    "required": ["documentId"],
                },
            }),
        ),
        (
            Toolset::Document,
            json!({
                "name": "backlog_create_document",
                "description": "Create document (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "title": s.clone(),
                        "content": s.clone(),
                        "emoji": s.clone(),
                        "parentId": s.clone(),
                        "addLast": b.clone(),
                    },
                    "required": ["project"],
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Git & Pull Requests
        // -------------------------------------------------------------------
        (
            Toolset::Git,
            json!({
                "name": "backlog_list_git_repositories",
                "description": "List/get project Git repos.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "project": s.clone(), "repo": s.clone() },
                    "required": ["project"],
                },
            }),
        ),
        (
            Toolset::Git,
            json!({
                "name": "backlog_list_pull_requests",
                "description": "List/count Git PRs.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "repo": s.clone(),
                        "statuses": str_list.clone(),
                        "assignee": json!({ "type": ["string", "array"] }),
                        "createdBy": json!({ "type": ["string", "array"] }),
                        "issue": s.clone(),
                        "offset": i.clone(),
                        "limit": i.clone(),
                        "countOnly": b.clone(),
                    },
                    "required": ["project", "repo"],
                },
            }),
        ),
        (
            Toolset::Git,
            json!({
                "name": "backlog_get_pull_request",
                "description": "Read PR & comments.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "repo": s.clone(),
                        "number": i.clone(),
                        "comments": b.clone(),
                        "commentOrder": order.clone(),
                        "commentCount": i.clone(),
                        "commentMinId": i.clone(),
                        "commentMaxId": i.clone(),
                    },
                    "required": ["project", "repo", "number"],
                },
            }),
        ),
        (
            Toolset::Git,
            json!({
                "name": "backlog_create_pull_request",
                "description": "Create Git PR (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "repo": s.clone(),
                        "summary": s.clone(),
                        "description": s.clone(),
                        "base": s.clone(),
                        "branch": s.clone(),
                        "issue": s.clone(),
                        "assignee": s.clone(),
                        "notifiedUsers": str_list.clone(),
                    },
                    "required": ["project", "repo", "summary", "description", "base", "branch"],
                },
            }),
        ),
        (
            Toolset::Git,
            json!({
                "name": "backlog_update_pull_request",
                "description": "Update PR (no merge; when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "repo": s.clone(),
                        "number": i.clone(),
                        "summary": s.clone(),
                        "description": s.clone(),
                        "issue": s.clone(),
                        "assignee": s.clone(),
                        "notifiedUsers": str_list.clone(),
                        "comment": s.clone(),
                    },
                    "required": ["project", "repo", "number"],
                },
            }),
        ),
        (
            Toolset::Git,
            json!({
                "name": "backlog_comment_pull_request",
                "description": "Add/edit PR comment (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": s.clone(),
                        "repo": s.clone(),
                        "number": i.clone(),
                        "content": s.clone(),
                        "commentId": i.clone(),
                        "notifiedUsers": str_list,
                    },
                    "required": ["project", "repo", "number", "content"],
                },
            }),
        ),
        // -------------------------------------------------------------------
        // Notifications & Watchings
        // -------------------------------------------------------------------
        (
            Toolset::Notifications,
            json!({
                "name": "backlog_list_notifications",
                "description": "List notifications.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": i.clone(),
                        "minId": i.clone(),
                        "maxId": i.clone(),
                        "order": order.clone(),
                    },
                },
            }),
        ),
        (
            Toolset::Notifications,
            json!({
                "name": "backlog_mark_notifications_read",
                "description": "Mark read (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "id": i.clone(), "all": b.clone() },
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_list_watchings",
                "description": "List watches.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "user": s.clone(),
                        "unreadOnly": b,
                        "sort": s.clone(),
                        "order": order,
                        "offset": i.clone(),
                        "limit": i.clone(),
                    },
                },
            }),
        ),
        (
            Toolset::Issue,
            json!({
                "name": "backlog_manage_watching",
                "description": "Manage watch (when asked).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["add", "update", "delete", "mark_read"] },
                        "issue": s.clone(),
                        "watchId": i,
                        "note": s,
                    },
                    "required": ["action"],
                },
            }),
        ),
    ]
}
