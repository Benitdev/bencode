# GPUI Kit 1.0.0 picker and list audit

## Rendering paths

| Surface | Implementation | Behavior to preserve |
| --- | --- | --- |
| Composer branch and base pickers | Kit `v_virtual_list` | Reveal the current branch, filter to the top, keep remote and worktree badges and the separate create action |
| Composer folder picker | Kit `v_virtual_list` | Wrap with the arrow keys, show counts, offer a new folder for an unmatched name |
| Composer MCP picker | Kit `v_virtual_list` | Skip unavailable servers, show authentication state, keep the management footer outside the list |
| Bot chat switcher | Kit `v_virtual_list` with mixed heights | Home, separator and heading occupy different slots from selectable work items |
| Create Worktree branch and base fields | Kit `Combobox` backed by `SearchableVec` | Search by visible branch name, commit the full ref |
| Model picker, Quick Open, remote folders, File History | GPUI `uniform_list` | Fixed-height rows, existing shortcuts and selection logic |
| Explorer and project search | BenCode row offsets and spacers | Binary search over cached logical heights, lazy directory loading and reveal |
| Conversation search | GPUI list state | Variable-height hits and keyboard reveal |

Virtualization limits row construction. Filtering and ranking still inspect the candidate collection. The measurements in [performance.md](performance.md) cover Explorer and project search only.

## Remaining custom controls

- `crates/bencode-ui/src/forms/options.rs` builds the filtered rows for the shared Select and MultiSelect popup. The wrapper for the two worktree fields handles flat text choices. Before using it for the other callers, cover labels, size, disabled options, icons, notes, avatars, multiple selection and commit-on-close. Test IME composition, Escape and focus restoration in nested dialogs.
- `crates/bencode-ui/src/navigation/palette/mod.rs` builds grouped results eagerly. Go to Definition now shares the candidate slice and indexes groups by path. The palette still needs a virtual layout that preserves group headings, the original rank, preview text and line numbers.
- Explorer renders all rows during an inline edit or a wrapping operation error. Measure the validation message and keep the focused input mounted before removing that fallback.
- Composer suggestions are capped at 50 slash commands, 30 picker results or 5 notes. Emoji groups and automation templates use wrapping grids. These have different sizing and navigation needs from long single-column lists.
