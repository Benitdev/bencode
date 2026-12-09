//! What a file edit changed, as the hunks of a unified diff, for the
//! transcript to show under the edit (Claude Code's `Update(…)` rows).
//! Only harnesses that report the change carry one: Claude's
//! `tool_use_result.structuredPatch` and the unified diff on a Codex
//! app-server `fileChange`. Grok's ACP diffs are not read yet.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most lines a patch keeps; the rest is counted in `omitted`.
const MAX_LINES: usize = 400;
/// The most characters a kept line keeps (minified code).
const MAX_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditPatch {
    pub hunks: Vec<PatchHunk>,
    /// Lines added and removed, the omitted ones included.
    pub added: usize,
    pub removed: usize,
    /// The edit wrote a new file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub created: bool,
    /// Lines past `MAX_LINES`, not kept.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: usize,
}

/// A run of lines, each starting with ` `, `-` or `+`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchHunk {
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl EditPatch {
    /// Claude's `tool_use_result` for an Edit, MultiEdit or Write: its
    /// `structuredPatch`, or a created file's `content` as added lines.
    pub fn from_claude(result: &Value) -> Option<Self> {
        let created = result.get("type").and_then(Value::as_str) == Some("create");
        let hunks: Vec<PatchHunk> = match result.get("structuredPatch") {
            Some(Value::Array(hunks)) if !hunks.is_empty() => {
                hunks.iter().filter_map(claude_hunk).collect()
            }
            _ if created => {
                let content = result.get("content").and_then(Value::as_str)?;
                vec![PatchHunk {
                    old_start: 0,
                    new_start: 1,
                    lines: content.lines().map(|line| format!("+{line}")).collect(),
                }]
            }
            _ => return None,
        };
        Self::capped(hunks, created)
    }

    /// A unified diff's hunks (Codex's `fileChange` `diff`): `@@ -a,b +c,d @@`
    /// headers, each followed by its ` `, `-` and `+` lines. A diff with no
    /// header is a whole file's text (Codex's added or deleted file), all
    /// added when `created`, else all removed.
    pub fn from_unified_diff(diff: &str, created: bool) -> Option<Self> {
        let mut hunks: Vec<PatchHunk> = Vec::new();
        let starts_like_diff = diff.lines().next().is_some_and(|first| {
            parse_hunk_header(first).is_some()
                || first.starts_with("--- ")
                || first.starts_with("+++ ")
                || first.starts_with("diff --git ")
                || first.starts_with("index ")
        });
        if starts_like_diff {
            for line in diff.lines() {
                if let Some((old_start, new_start)) = parse_hunk_header(line) {
                    hunks.push(PatchHunk {
                        old_start,
                        new_start,
                        lines: Vec::new(),
                    });
                } else if let Some(hunk) = hunks.last_mut()
                    && line.starts_with([' ', '-', '+'])
                {
                    hunk.lines.push(line.to_string());
                }
            }
        }
        if hunks.is_empty() {
            if diff.is_empty() {
                return None;
            }
            let sign = if created { '+' } else { '-' };
            hunks.push(PatchHunk {
                old_start: u32::from(!created),
                new_start: u32::from(created),
                lines: diff.lines().map(|line| format!("{sign}{line}")).collect(),
            });
        }
        Self::capped(hunks, created)
    }

    /// Counts the lines, then keeps the first `MAX_LINES`; `None` when
    /// nothing changed.
    fn capped(hunks: Vec<PatchHunk>, created: bool) -> Option<Self> {
        let all = || hunks.iter().flat_map(|hunk| hunk.lines.iter());
        let added = all().filter(|line| line.starts_with('+')).count();
        let removed = all().filter(|line| line.starts_with('-')).count();
        if added + removed == 0 {
            return None;
        }
        let mut budget = MAX_LINES;
        let mut omitted = 0;
        let mut kept = Vec::new();
        for mut hunk in hunks {
            if budget == 0 {
                omitted += hunk.lines.len();
                continue;
            }
            if hunk.lines.len() > budget {
                omitted += hunk.lines.len() - budget;
                hunk.lines.truncate(budget);
            }
            budget -= hunk.lines.len();
            for line in &mut hunk.lines {
                if let Some((at, _)) = line.char_indices().nth(MAX_LINE_CHARS) {
                    line.truncate(at);
                }
            }
            kept.push(hunk);
        }
        Some(Self {
            hunks: kept,
            added,
            removed,
            created,
            omitted,
        })
    }
}

fn claude_hunk(hunk: &Value) -> Option<PatchHunk> {
    let number = |key: &str| hunk.get(key).and_then(Value::as_u64).map(|n| n as u32);
    Some(PatchHunk {
        old_start: number("oldStart")?,
        new_start: number("newStart")?,
        lines: hunk
            .get("lines")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            // `\ No newline at end of file` is not a line of the file.
            .filter(|line| !line.starts_with('\\'))
            .map(String::from)
            .collect(),
    })
}

/// Parses `@@ -a[,b] +c[,d] @@[ context]` without slicing into UTF-8 text.
fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    if parts.next().is_some() {
        return None;
    }
    let parse_range = |range: &str| -> Option<u32> {
        let (start, count) = match range.split_once(',') {
            Some((start, count)) => (start, Some(count)),
            None => (range, None),
        };
        if let Some(count) = count {
            count.parse::<u32>().ok()?;
        }
        start.parse::<u32>().ok()
    };
    Some((parse_range(old)?, parse_range(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_edit_keeps_its_hunks_and_counts() {
        // Recorded from Claude Code 2.x (`tool_use_result` of an Edit).
        let patch = EditPatch::from_claude(&json!({
            "filePath": "/r/a.txt", "oldString": "line two", "newString": "LINE 2\nline 2b",
            "structuredPatch": [{"oldStart": 1, "oldLines": 4, "newStart": 1, "newLines": 5,
                "lines": [" line one", "-line two", "+LINE 2", "+line 2b", " line three"]}],
            "userModified": false, "replaceAll": false
        }))
        .unwrap();
        assert_eq!((patch.added, patch.removed, patch.created), (2, 1, false));
        assert_eq!(patch.hunks[0].lines[1], "-line two");
        assert_eq!(patch.omitted, 0);
    }

    #[test]
    fn a_created_file_is_all_added() {
        let patch = EditPatch::from_claude(&json!({
            "type": "create", "filePath": "/r/b.txt", "content": "hi\nthere\n",
            "structuredPatch": [], "originalFile": null
        }))
        .unwrap();
        assert!(patch.created);
        assert_eq!(patch.added, 2);
        assert_eq!(patch.hunks[0].lines, ["+hi", "+there"]);
        assert_eq!(patch.hunks[0].new_start, 1);
    }

    #[test]
    fn a_codex_diff_reads_its_hunks() {
        // Recorded from `codex app-server` 0.171 (`fileChange` `diff`).
        let patch = EditPatch::from_unified_diff(
            "@@ -1 +1 @@\n-hello\n+bye\n@@ -10,2 +10,3 @@\n ctx\n+new\n ctx2\n\\ No newline at end of file\n",
            false,
        )
        .unwrap();
        assert_eq!((patch.added, patch.removed), (2, 1));
        assert_eq!(patch.hunks.len(), 2);
        assert_eq!(patch.hunks[0].lines, ["-hello", "+bye"]);
        assert_eq!(
            (patch.hunks[1].old_start, patch.hunks[1].new_start),
            (10, 10)
        );
        assert_eq!(patch.hunks[1].lines, [" ctx", "+new", " ctx2"]);

        let added = EditPatch::from_unified_diff("one\ntwo\n", true).unwrap();
        assert!(added.created);
        assert_eq!(added.hunks[0].lines, ["+one", "+two"]);
        assert_eq!(EditPatch::from_unified_diff("", false), None);
    }

    #[test]
    fn raw_file_with_utf8_at_lines_does_not_panic_or_drop_lines() {
        let utf8 = EditPatch::from_unified_diff("@@ — ghi chú\n@@ Ảnh\nline 2\n", true).unwrap();
        assert!(utf8.created);
        assert_eq!(utf8.added, 3);
        assert_eq!(utf8.hunks[0].lines, ["+@@ — ghi chú", "+@@ Ảnh", "+line 2"]);

        let doc = EditPatch::from_unified_diff("header\n@@ -1 +1 @@\nbody\n", true).unwrap();
        assert_eq!(doc.added, 3);
        assert_eq!(doc.hunks[0].lines, ["+header", "+@@ -1 +1 @@", "+body"]);
    }

    #[test]
    fn other_results_carry_no_patch() {
        assert_eq!(EditPatch::from_claude(&json!({"type": "text"})), None);
        let unchanged =
            json!({"structuredPatch": [{"oldStart": 1, "newStart": 1, "lines": [" a"]}]});
        assert_eq!(EditPatch::from_claude(&unchanged), None);
    }

    #[test]
    fn a_long_patch_keeps_its_head_and_counts_the_rest() {
        let lines: Vec<String> = (0..MAX_LINES + 10).map(|i| format!("+{i}")).collect();
        let hunks = vec![
            PatchHunk {
                old_start: 0,
                new_start: 1,
                lines,
            },
            PatchHunk {
                old_start: 900,
                new_start: 900,
                lines: vec!["-x".into()],
            },
        ];
        let patch = EditPatch::capped(hunks, false).unwrap();
        assert_eq!(patch.hunks.len(), 1);
        assert_eq!(patch.hunks[0].lines.len(), MAX_LINES);
        assert_eq!(patch.omitted, 11);
        assert_eq!((patch.added, patch.removed), (MAX_LINES + 10, 1));
    }
}
