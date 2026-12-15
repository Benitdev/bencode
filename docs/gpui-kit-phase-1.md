# GPUI Kit 1.0.0 picker and list audit

## Rendering paths

| Surface | Implementation | Behavior to preserve |
| --- | --- | --- |
| Composer branch and base pickers | Kit `v_virtual_list` | Reveal the current branch, filter to the top, keep remote and worktree badges and the separate create action |
| Composer folder picker | Kit `v_virtual_list` | Wrap with the arrow keys, show counts, offer a new folder for an unmatched name |
| Composer MCP picker | Kit `v_virtual_list` | Skip unavailable servers, show authentication state, keep the management footer outside the list |
| Bot chat switcher | Kit `v_virtual_list` with mixed heights | Home, separator and heading occupy different slots from selectable work items |
| Create Worktree branch and base fields | Kit `Combobox` backed by `SearchableVec` | Search by visible branch name, commit the full ref |
| Shared Select and MultiSelect | Kit `v_virtual_list` for searchable menus, content-sized rows for up to eight choices | Keep the IME text field, disabled rows, icons, avatars, notes and staged selection |
| SearchPalette | Kit `v_virtual_list` with separate heading and result heights | Keep provider order, skip headings on navigation and highlight only rendered matches |
| Model picker, Quick Open, remote folders, File History | GPUI `uniform_list` | Fixed-height rows, existing shortcuts and selection logic |
| Explorer and project search | BenCode row offsets and spacers | Binary search over cached logical heights, measured wrapping messages and a mounted inline editor even outside the viewport |
| Conversation search | GPUI list state | Variable-height hits and keyboard reveal |

Virtualization limits row construction. Go to Definition retains the displayed candidates through dismissal so a pick resolves against the same file and line. It supplies the search generation to `SearchPalette::source_revision`. The palette reuses one set of matches, group slots and sizes until the trimmed query, source revision or row metrics change. Providers without a revision are evaluated on each render.

Explorer lazily indexes lowercase sibling names once per edit layout. The index includes hidden entries and excludes the exact rename target. Directory updates invalidate the layout. A submit before the next layout checks the current listing directly. The measurements in [performance.md](performance.md) cover Explorer and project search only.

## Remaining custom controls

- The shared pickers retain their focus and selection handlers. The single picker locates the selected value through Kit’s `SearchableListDelegate`. The multi-picker maps filtered indices back to the original choices so a change can preserve hidden selections and commit once on close.
- Explorer uses measured GPUI children for the inline editor and operation error. Their heights depend on wrapping. The scroll offset is translated into the cached row coordinates, and spacers split around the offscreen editor so its input stays mounted.
- Composer suggestions are capped at 50 slash commands, 30 picker results or 5 notes. Emoji groups and automation templates use wrapping grids. These have different sizing and navigation needs from long single-column lists.
