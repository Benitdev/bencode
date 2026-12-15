# GPUI Kit 1.0 shared controls

| Control | Where it runs | Behavior to check |
| --- | --- | --- |
| Clipboard | File history | Copy a commit ID and confirm the confirmation icon and that the history tab stays in place. |
| HoverCard | Editor blame and history path | Move the pointer from the trigger onto the card. The commit and history actions should remain clickable. |
| Progress and ProgressCircle | Bot memory and composer context | Check 0%, 100% and missing data. Context changes color at 75% and 90%. |
| ResizeHandle | Split panes, Inspector, rail, Inbox, terminal, Bot overview and Git graph | Drag both axes. Verify snapping, minimum sizes, double-click resets and saved proportions. Check all four terminal dock positions. |
| Breadcrumb | Editor, history and remote folders | Hover a shortened file path to see it in full. In remote folders, the ellipsis opens the nearest hidden ancestor. |
| Collapsible | Project Search filters, sidebar folders, Pinned, Reminders, Git graph, CI job details, Rail Bots and project groups, Automations Advanced, Bot board Done, Markdown preview Properties and inline subagent rows | Check search expansion, folder rename and drop, opening a failed check, Rail folds, Automations Advanced, Bot board Done, preview Properties and subagent runs. Hidden filters should still apply. |
| LiveRegion | Search status, remote folders, history counts, Inbox, CI, Settings, pickers, Usage chip, Artifacts, Worktree cleanup, Bot settings, floating chat and loading views | With VoiceOver enabled, change the query or wait for a refresh. The status should update without moving focus. |

## Boundaries

- Kit Clipboard runs in File history. Styled copy buttons across transcript, Markdown code, floating chat, artifacts, Git output, blame, login and Inbox share `CopyButton` in `src/ui/buttons.rs` because Kit Clipboard only renders its own ghost button. Keyboard actions, menus, text selection and image copying use the native clipboard API; the Inbox shortcut and button share a notification.
- SplitPane owns the saved proportions and snapping rules. Kit handles receive pointer events. A centered slot reserves the requested gap because Kit positions the handle absolutely.
- Inbox group headers, Git change directories, Diff file headers and virtualized transcript subagent headers belong to flat virtual lists. Folding removes items from the row model before measuring and revealing rows. Headers expose their expanded state to assistive technology. Nesting the rows in Collapsible would invalidate the offsets used for keyboard navigation.
- The Bot chat switcher opens a searchable picker with unread counts and an external link. It remains a picker with expanded state. Kit Breadcrumb handles hierarchical paths.
- The transcript prompt outline (`src/ui/transcript/outline.rs`) keeps its own hover timer instead of HoverCard. One non-interactive preview card follows whichever bar is hovered across the rail, pairs a 25 ms pass-through delay with an immediate dock-style ripple across neighboring bars, and stays open under keyboard focus while ↑/↓ walk the rail.
- Kit `Alert` renders inline load and action errors across Inbox, CI, Bot Overview, Bot Settings, Artifacts and Worktree cleanup. `bencode_ui::feedback::Alert` stays for interactive editor banners with custom action buttons and dismiss controls (`src/ui/editor_pane/disk_sync.rs`, `src/ui/editor_pane/view.rs`).
