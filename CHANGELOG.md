# Changelog

What changed in each BenCode release. The release workflow publishes a
version's section below as its GitHub Release notes, so add one before
tagging (`docs/releasing.md`).

## [0.2.40] - 2026-12-31

- **The file editor matches the rest of the app.** Code sits on the pane itself
  instead of a darker block of its own, and its colors are fewer, calmer and
  follow your theme's tint, in the editor, diffs and chat alike.
- **A bot's own workspace goes by the bot's name.** Thread cards, tabs, search,
  reminders and the rail showed the id of its folder as the project.

## [0.2.39] - 2026-12-30

Smaller fixes after the new interface in 0.2.37.

- **The highlighted row spans the whole model menu**, and the whole folder list
  when you pick a folder on a remote machine.
- **Escape closes one thing at a time.** In Create worktree it closes the open
  branch list, then the dialog, and no longer the Settings page underneath.
- **The page behind a dialog stays still** instead of scrolling and lighting up
  under the pointer.
- **Pasting text longer than a field allows keeps the part that fits**, in a
  bot's name and memory and in a new habit. Before, nothing was pasted.
- Clicking an open list with several choices closes it instead of opening it
  again, and removing a choice no longer opens the list.
- Clicking in the command palette's list leaves the keyboard in its search
  field.
- Tab in a bot's commit message moves to the next control.
- VoiceOver reads the name and the current choice of a list field.

## [0.2.38] - 2026-12-30

Fixes for problems that came with the new interface in 0.2.37.

- **A bot's memory is no longer overwritten by another fact.** Opening a fact
  longer than the limit showed the text of the one opened before it, and saving
  put that text in its place. Long facts now show whole and can be cut down.
- **Lists in dialogs are visible again.** "Not used for at least" in Clean up
  worktrees, for example, opened its list behind the dialog.
- **Times can be picked with the mouse.** "Mute until…" and "Pause all › Until…"
  closed before the clicked hour or minute counted. In a time picker, the Up
  arrow makes the time later again after a click.
- **A file stays where you were reading when an agent changes it**, instead of
  jumping to the top.
- **The keyboard stays where you left it.** Clicking a file tab no longer takes
  it from the message box or the editor, and the Explorer keeps its shortcuts
  and arrow keys when its rows reload or you click one.
- Commit and pull request reviews have their Open file button again.
- The moving light on the labels of running agents no longer redraws them on
  every frame of the display.

## [0.2.37] - 2026-12-29

- **The interface now runs on GPUI Kit 1.2.** Menus, dialogs, form fields,
  scrollbars, the file editor, diffs, the Explorer and split panes use its
  controls, in BenCode's own look. The Apple Silicon app binary is about 15%
  smaller than in 0.2.36, the Intel one about the same.
- **Better syntax colors.** Block comments and strings that span several lines
  keep their color to the end, in files and in diffs.
- **Search branches when you create a worktree.** The branch and base fields
  filter as you type, even with only a few branches.
- In a weekly automation schedule, Tab goes to the days as one group and the
  arrow keys move between them.
- When a Codex workspace is out of credits, the usage limit notice offers
  Resume at reset if a used-up window has a reset time.
- After an update BenCode tries again when macOS refuses to reopen it, instead
  of staying closed.

## [0.2.36] - 2026-12-29

- **HTML files have a preview.** The file pane shows the page with its styles,
  pictures and scripts, with a Preview/Source switch like Markdown's. It reloads
  when the file is saved or an agent changes it, and stays where you scrolled.
  Links to other files open in BenCode, web links in your browser. A page can
  use files of its project only. Files on a remote machine still open as source.
- **Try another model without changing the thread.** Check "New thread with
  context" (Tab) in the model menu, then pick a model: a new tab opens in the
  same checkout with a copy of the conversation text. Its first message includes
  up to 64 KiB of recent history. Attachments, tool output and unsent drafts
  stay in the original thread.

## [0.2.35] - 2026-12-28

- **Agents can attach files to Backlog issues and comments.** They add
  screenshots, videos and other local files when they create or update an issue
  or write a comment. The approval names every file, and if an upload fails
  nothing is posted.
- **Computer Use clicks land where they should on displays without Retina.**
  Screenshots of a window could fill only a corner of the image, so clicks based
  on them missed. A sheet or popover that sticks out of its window no longer
  shifts the image either.
- **Computer Use tells windows of the same size apart.** Reading the controls of
  two maximized Chrome windows used to fail every time.
- Computer Use can capture part of a window while a file dialog or another sheet
  is open.
- Keys for a dialog also reach the sheet it opened, such as "Go to folder" in an
  Open dialog, once the agent has seen it.
- Computer Use errors name the window that is in front or in the way, and say
  where a window is when the region to capture misses it.

## [0.2.34] - 2026-12-28

- **Computer Use can type into dialogs again.** Once an agent has found a
  control in a save sheet or popover, its keys go there, and typing continues
  when a list of suggestions opens. A dialog that the agent has not looked at
  yet still stops its keys.
- **Computer Use finds controls by name in System Settings again.** Leftovers
  of controls that were already gone made the whole window count as incomplete.
- **Computer Use types into the app it just opened.** Keys wait a moment for the
  app or window to come to the front. They stop if Spotlight, another launcher
  or BenCode's own floating chat takes the keyboard instead.
- **Waiting in Computer Use is more exact.** An agent waiting for Notes no
  longer gets a browser tab called "Release Notes", and a misspelled condition
  is reported instead of ignored. Checkboxes can be compared with true and
  false, and waiting for a control to disappear also ends when its window
  closes.
- Computer Use can wait for the window that a shortcut such as ⌘N opens,
  follows apps that are slow to show their first window, and can send shortcuts
  to an app whose last window was closed.
- Computer Use can click controls in sheets and popovers, sees alerts that block
  their whole app, and skips invisible helper windows.
- A failed Computer Use step no longer drops what an earlier step is dragging.
- This release also brings the changes of 0.2.33, which was never published:
  text and keys can target a specific window, agents can wait for a control to
  become ready and request only the changes to an outline, failed batches report
  which steps finished, and the branch picker highlights only the active row.

## [0.2.33] - 2026-12-25

- **Safer keyboard focus in Computer Use.** Typing and key presses can target a
  specific window, and typing stops right away if the foreground window changes
  mid-input.
- **Faster UI waits and incremental outlines in Computer Use.** Agents can wait
  for a control to become enabled, focused, visible, match a value, or
  disappear, and request only the changes since the previous Accessibility
  outline. Window captures also reuse filters and honor deadlines throughout.
- **Clearer Computer Use batch failures.** Desktop batches run sequentially and
  report which steps finished (along with the last screenshot) when a later
  step fails.
- The branch picker now highlights only the active row as you move through the
  list instead of leaving the checked-out branch highlighted too.

## [0.2.32] - 2026-12-22

- **Follow Codex and Antigravity subagents.** Each subagent has its own row
  with its model, steps, and result, and its messages no longer mix into the
  main reply. A Codex subagent finishing or failing no longer ends the main
  turn.
- **Files keep their encoding when you save.** UTF-16 files, and CSV and TSV
  files in Windows-1252, are saved in the encoding they were opened with.
  BenCode refuses a save that would lose characters.
- **Smoother CSV and TSV previews.** Tables load in the background. Files
  with more than 128 columns or 500,000 cells ask you to switch to Source.
- **More local file links work.** Links to file names containing `#` and to
  `.mp4`, `.mov`, and `.m4v` files now open.
- The shimmer on busy sidebar rows is slower, pauses between passes, and
  follows only the visible part of a long name.

## [0.2.31] - 2026-12-15

- **Open PDFs, CSV, and TSV files in tabs.** On macOS, zoom in on local PDFs
  or open them in your default app. Switch between a table preview and raw
  text for CSV and TSV files, including UTF-16 files with a byte order mark.
- **More reliable local file links.** Markdown links now handle spaces,
  percent-encoded paths, home directory shortcuts, and fragments.
- **Find in Conversation stays current.** Search results refresh when
  messages change.
- **Clearer Markdown tables.** Previews respect line breaks and hide
  layout tags inside table cells while preserving inline code.

- **Play local videos in native tabs.** Open `.mp4`, `.mov`, and `.m4v` files
  directly in a file tab on macOS with native playback controls.
- **Faster Markdown preview for large files.** Markdown previews now
  virtualize blocks and table rows so long documents and large tables scroll
  smoothly.
- **Workspace start shortcuts and refined pickers.** When no thread is open,
  BenCode shows quick actions for New Thread, Search, Go to File, and Command
  Palette with their shortcuts. Quick Open, Search, and Settings also share a
  clearer active-row selection cue, shortcut footer, and lighter transitions.
- **Quieter Antigravity activity.** BenCode now asks agy to wait for required
  results and avoid frequent polling. Consecutive successful task checks
  share one row. Find in Conversation takes you to that row for each match.

## [0.2.30] - 2026-12-14

- **Each harness has its own pixel art.** The animation above the New Thread
  greeting moves to the corner of the chat after your first message. It
  stays still when Reduce Motion is on.
- **Open the worktree that already has your branch.** The branch picker
  marks branches checked out elsewhere and lets you jump to their worktree.
- **Keep context when a session is lost.** If an ACP agent cannot restore a
  conversation, BenCode can send a recap to the new session and shows a
  notice in the thread.
- **Codex workspace limits.** BenCode recognizes workspace credit limits
  and spending caps as usage limits.
- The selected tab in the model picker now uses the theme’s selection color.

## [0.2.29] - 2026-12-11

- **Bots can launch models across local accounts.** Bots discover each
  account's models and effort levels, prefer the project's account when it
  supports the request, and keep the selected account on the new session.
  Bots without an assigned project can start a session in their own workspace.
- **A single model picker for the composer.** Search by model or provider,
  choose a model and effort level together, and adjust settings and access
  mode in the same card. Menus support keyboard navigation, and the card
  fits shorter windows.

## [0.2.28] - 2026-12-11

- **Stable PR Files changed layout:** switching a pull request in the Inbox to
  the **Files changed** tab now keeps the same two-column layout, column
  measure, scrollbar gutter, and right-hand properties sidebar as **Summary**,
  so the header and tabs no longer shift or move properties above the tab bar.
- **Fixed sidebar popover backgrounds while scrolling:** moved the scrollable
  lists in the worktree switcher and session filter popovers into an inner
  scroll container so the frosted glass backdrop stays anchored to the popover
  frame.
- **Release build tuning:** kept hot-path layout, terminal, Markdown, JSON,
  date/time, and host crates (`taffy`, `vte`, `pulldown-cmark`, `serde_json`,
  `jiff`, `bencode-host`) at `-O3`, enabled `jiff`'s `perf-inline` feature, and
  dropped the no-op `GZIP=-9` environment variable when packaging macOS update
  archives.

## [0.2.27] - 2026-12-10

- **Carry Codex sessions across accounts:** switching a local Codex thread to
  another account profile now copies its current rollout (including compressed
  `.jsonl.zst` archives) and older pages into the destination profile and
  verifies resume through `codex app-server`, while locking overlapping sends,
  resumes, and account switches until the transfer finishes.
- **Hardened Codex turns and diffs:** validated unified diff hunk headers on
  raw created/deleted files with UTF-8 `@@ ` lines, sent SVG attachments as
  file paths rather than raster `localImage` inputs, deduplicated cumulative
  token usage notifications (ignoring pre-turn usage on resume), and surfaced
  Codex plan items and reasoning deltas in the transcript.
- **Safer Undo checkpoints:** Undo now restores moved files cleanly, preserves
  Git checkout line endings for tracked files, avoids mistaking pre-existing
  ignored files for newly created ones when ignore rules change during a turn,
  and prunes untouched prepared paths so declined edits cannot overwrite later
  user edits.
- **Smaller macOS release bundles:** optimized non-rendering crates for size
  while keeping rendering and terminal hot paths at full speed, dropped bundled
  `jiff` timezone tables in favor of system zoneinfo, precompiled Metal shaders
  when Xcode's `metal` tool is present, and tightened DMG (`ULMO`) and update
  archive (`GZIP=-9`) compression.

## [0.2.26] - 2026-12-09

- **Fix Codex turns hanging on startup:** added the missing trailing newline
  to the `codex app-server` `initialize` handshake line so Codex starts the
  turn and streams its transcript instead of staying stuck on "working".

## [0.2.25] - 2026-12-09

- **Codex asks, takes follow-ups and shows diffs:** Codex now runs through
  `codex app-server` instead of `codex exec`. Its approvals (commands, file
  edits, extra access, MCP confirmations) and questions appear in BenCode
  with Allow/Deny and the question form, so Ask mode is no longer stuck
  read-only. A message sent while Codex works joins the running turn, and
  each edited file shows its diff. Shell-wrapped commands show just the
  command.
- **Review and Undo fixes:** edits in a project below the repository's top
  folder are reviewed and undone at the right paths; Codex and OpenCode can
  edit the same file repeatedly without it being marked as changed outside
  the turn; files inside submodules are never mistaken for new files.
- **Steadier helpers and focus:** cut-off commit/PR text generations are
  rejected rather than used, the Integrations model pickers stay inside
  Settings, and keyboard focus comes back when macOS leaves it on the window.

## [0.2.24] - 2026-12-09

- **Commit and PR text on any model:** Settings › Integrations › Source
  control picks the model that writes ✨ commit messages and Create PR text,
  from any installed agent (Claude Haiku by default), so Codex- or Grok-only
  setups no longer need Claude Code. A running generation can be cancelled
  on every harness.
- **Review and Undo for Codex and OpenCode:** these agents report an edit
  only once it is on disk, so their turns showed no "Changed N files" card.
  A turn now records where it began, and their edits are reviewed and undone
  against that start. Files Git ignores are never guessed and stay not
  undoable.
- **Git ref and sync fixes:** same-named tags no longer hijack branch or
  worktree base reads, pruned upstreams no longer block Publish Branch and PR
  push, upstreams under custom fetch refspecs are recognized, and commit
  history still loads when `git status` fails.
- **Transcript fixes:** row rails are computed in one pass, ⌘A/⌘C copies
  off-screen subagent reports, the subagent shimmer stays on the last active
  phase, and the collapsed sidebar's icons are centered.

## [0.2.23] - 2026-12-08

- **Curved transcript rails & rotating disclosures:** replaced straight border
  indents in open folds and activity phases with seamless single-path curved
  branch rails, added drop lines from open fold and phase headers, and animated
  the disclosure chevron rotation as activity rows open and close.
- **Reliable remote host systemd startup:** passed `BENCODE_HOST_DIR`, `HOME`,
  `PATH`, and log settings via `--setenv` when starting a Linux `bencode-host`
  daemon through `systemd-run --user`, and stabilized the closed-stdin steer
  regression test across slower runners.
- **Rust 1.100 compatibility:** updated formatting and lint compliance for the
  latest stable toolchain.

## [0.2.22] - 2026-12-08

- **Smoother rendering & isolated composer:** cached the busy-indicator
  `MarkLayer` and split populated chat panes into a cached transcript region and
  an uncached composer region so typing and composer resizes no longer re-render
  the transcript, alongside cached code-editor syntax line colors and lighter
  spinner/badge updates.
- **Virtualized subagents & background markdown parsing:** flattened expanded
  subagent runs into virtualized header, phase, step, and report rows with
  persistent open-state tracking, and moved long settled prose markdown parsing
  in older turns onto a background thread with shared caching and reliable
  relayout when batches land.
- **Faster startup & git workspace sync:** consolidated startup git reads into
  fewer subprocesses by reusing `git status --porcelain=v2` headers and
  `for-each-ref` snapshots across branch, diff-stat, and history queries, while
  preserving cached and in-flight worktree statuses across status-only
  refreshes.

## [0.2.21] - 2026-12-07

- **Backlog assigned-to-me triggers:** switched Backlog assigned Automation and
  Habit triggers from `/notifications` to `/issues` with assignment `changeLog`
  lookup so self-assigned issues and re-assignments trigger reliably, Habit
  allowlists check the actual assigner instead of the last editor, edits to
  older issues outside the initial seed never fire spuriously, and partial
  space status fetches never silently drop custom statuses.
- **Mid-turn steer & follow-up reliability:** correlated per-steer ACKs across
  Claude, Codex, Grok, and remote hosts, preserved remote FIFO steer order,
  prevented dropped follow-ups when a turn finishes, cleared pending steers on
  quiet Done, and kept ACP fallback ordering consistent.
- **Editor toolbar polish:** kept the editor toolbar tall enough for the
  Preview/Source toggle.

## [0.2.20] - 2026-12-06

- **Monochrome app icon:** redesigned the BenCode app icon as a two-module
  porcelain-white `B` on a dark glass squircle with negative-space `>` and `_`
  cutouts for cleaner legibility in the macOS Dock and at small sizes.
- **Bot chat breadcrumb & model picker polish:** clamped the Bot chat
  breadcrumb trigger on narrow windows with truncating status text, refocused
  the composer prompt when returning to `Home chat`, surfaced freshly opened
  item chats immediately before the chat list finishes loading, kept popover
  focus tracking consistent across the search threshold, eliminated per-frame
  unread-count allocations, and refined the composer model picker width.
- **Updated landing page:** reworked the website into a calm, monochrome
  product-led layout set in Geist and Geist Mono to match the new app icon,
  with interactive agent approval previews, a screenshot tour, live GitHub
  Releases changelog, and fuller SEO metadata.

## [0.2.19] - 2026-12-06

- **Redesigned model picker:** opening the composer's model chip now goes
  straight to the provider rail, auto-focused search, and model list. Hovering
  or stepping onto a model reveals a content-hugging side card anchored to that
  row so you can adjust Effort, Fast/Thinking, or service-tier settings and
  activate the model in one step, while the model chip surfaces active speed
  and effort modes together.
- **Breadcrumb Bot chat switcher:** moved the Bot chat picker beside the Bot's
  name on the left side of the title bar (with its external-link button right
  beside it) and replaced the form select with a fixed-width frosted popover
  showing `Home chat`, grouped two-line work-item rows (PR/issue icons, unread
  badges, hover open-in-browser links), keyboard navigation, and search for
  longer lists.
- **Narrow split-pane transcript bubbles:** user bubbles with git commit or
  mini-cards now clamp cleanly to narrow split panes instead of overflowing the
  left edge, omit the empty text line below card-only messages, and keep
  standard rounded corners.
- **Reliability & host fixes:** hardened invariants across Bot Rooms,
  schedules, transcript parsing/find, file search/tree, checkpoints, SQLite
  queries, and Unix socket IPC; remote host file creation now falls back cleanly
  on filesystems without hard links and preserves symlink targets on save.

## [0.2.18] - 2026-12-05

- **Smooth scrolling on long transcripts:** open activity phases, individual
  tool/reasoning steps, and long settled Markdown replies are now virtualized
  as separate list rows with cached Markdown parsing and precomputed phase
  state, eliminating scroll lag on threads with hundreds of tool steps or
  multi-kilobyte answers. `⌘A`/`⌘C` copy preserves undrawn parts of long
  replies (including content after Mermaid diagrams and formulas in lists),
  Find scrolls directly to and highlights the matching section even for
  raw Markdown queries, and live ACP tool-kind updates refresh phase icons.
- **Composer ember layering:** the running agent's ember indicator now draws
  beneath dialogs and menus instead of overlapping them.

## [0.2.17] - 2026-12-05

- **Bot Rooms:** run a squad of two or more Bots (even across different
  harnesses and models) in one shared thread and worktree. Configure rooms
  under Settings › Bots › Bot Rooms, start one interactively or attach a
  room to an Automation (including Backlog, Jira, and GitHub event triggers,
  with ticket-named worktree branches like `mc/proj-123-ab12cd34`). Bots
  keep their own provider sessions, `SOUL.md`, and `MEMORY.md`, collaborate
  through `bencode app room.mention`, `room.gate`, `room.done`, and
  `room.status`, and respect turn budgets and permission ceilings. For
  unattended runs, Backlog and Jira MCP servers stay read-only (`--read-only`)
  until you approve a gate card (or unlock writes) in the thread.
- **Dedicated Bot chats for tickets and pull requests:** start or reopen a
  focused Bot conversation for any GitHub issue/PR, Backlog ticket, or Jira
  issue directly from Inbox (**Chat with Bot** or `⇧⌘↩`) or automatically
  from event-triggered Habits, keeping each work item's transcript, provider
  session, and context rotation separate from the Bot's home chat. Switch
  between Home chat and item chats from the Bot title bar's **Chats** picker
  (showing unread counts and a link back to the ticket/PR), while Bot
  Settings › **Chat defaults** manages the home chat's model and permissions
  that new item chats inherit.
- **Archive old threads:** Settings › General › **Archive old threads**
  (Never, 7, 30, or 90 days; off by default) sweeps idle threads into the
  archive in background batches while keeping pinned threads, drafts, Inbox
  asks, Bot chats, orchestration threads, running or queued turns, open
  tabs, unfinished Bot Rooms, and threads with pending reminders untouched.
  Any archived thread can be restored intact with Unarchive.

## [0.2.16] - 2026-12-04

- Automations now support locally polled event triggers alongside time
  schedules: **Backlog assigned to me**, **Jira assigned to me**, **GitHub
  issue assigned to me**, **GitHub PR opened** (defaulting to your own PRs,
  with an optional author selector), and **GitHub PR checks failed**. Each
  trigger can scope to a project or repository, optional label filter, and
  poll interval; matched runs record the event summary in history, link the
  ticket to the thread, respect Pause all without piling up events, and keep
  external ticket content fenced from local `/skill`, `@file`, and `@note`
  expansion.
- Security and isolation hardening across agents, browser tools, and remote
  hosts: Browser MCP calls are authenticated per interactive turn
  (`BENCODE_BROWSER_TURN`) and revoked immediately when a turn ends,
  unattended habit and automation runs cannot reach Browser or Computer Use
  MCP tools, remote `Exec` restricts forwarded `GIT_*` variables to an
  explicit allowlist, SSH ControlMaster sockets live in short private
  `0o700` directories with automatic cleanup, external link opens enforce
  `http://`/`https://` URLs, Codex TOML config values are quoted, and
  checkpoints/diffs/file scans reject symlinks and non-regular files.
- Reliability and performance improvements: concurrent permission and
  question prompts queue in FIFO order with `request_id`-bound callbacks so
  stale clicks never affect the next prompt; harness stdout preserves
  partial lines across cancellations, handles non-UTF-8 bytes lossily, and
  honors cancel/exit grace after EOF; checkpoint Undo All runs atomic
  preflight checks against lost blobs and symlinks; interrupted remote
  worktree removals reconcile safely with compare-and-set journal
  settlement and proper `Stat` error propagation; `bencode-host` recovers
  cleanly from torn UTF-8/JSONL run journals; and worktree/project SQLite
  queries, diff syntax highlighting, and file tree/Inbox redraws are faster.
- An event that matches a trigger is remembered only once its run exists:
  editing or toggling the automation mid-poll, or a failed save, leaves it
  for the next poll instead of losing it. Turning on an "assigned to me"
  trigger learns every issue already assigned (up to 500), and a GitHub
  issue counts from when it was assigned, so a comment on an old one no
  longer starts a run.
- A permission or question the agent withdraws (Claude, Grok, Antigravity)
  or whose tool call ends leaves the queue, so it no longer hides the next
  one.
- Text recapped when a thread moves to another agent, and cards, are no
  longer scanned for `/skill`, `@file` or `@note`: only what you type is.
- Undo All undoes a turn that grew or created a file past the snapshot
  limit again; a file it cannot undo is named with the reason.
- Habits refuse the automation-only trigger kinds; event titles in thread
  names and run history stay on one line.

## [0.2.15] - 2026-12-04

- Built-in MCP tool schemas (Backlog, Computer Use, Browser, Jira) are
  compacted so Antigravity keeps Backlog and Computer Use tools without
  dropping them. Backlog agent turns default to the core toolsets with an
  opt-in Git & pull request tools switch in Settings, and
  `backlog_search_issues` resolves `"me"` and numeric user IDs directly
  without requiring admin rights.
- Computer Use on macOS is faster and more reliable: batched Accessibility
  queries with compact outlines, automatic enhanced accessibility for
  Electron/Chromium apps, direct query actions in `computer_ui`,
  conditional `wait_ui` steps in `computer_batch`, faster ImageIO
  screenshot encoding with optional region cropping, and stricter batch
  deadlines and live cursor tracking.
- Opening an in-app browser tab whose initial load fails no longer crashes
  on macOS when WebKit has no committed URL yet.

## [0.2.14] - 2026-12-03

- A Codex turn stopped by its usage limit shows the usage-limit notice, as
  Claude and Antigravity turns do, counting down to the time Codex gives
  ("try again at 1:51 PM"); its error shows once instead of twice.
- Refresh buttons (Inbox, checks, usage, accounts, skills, worktrees,
  file history, the browser's Reload, …) turn while they load and answer
  every press, even a load that lands at once. Buttons that wait show one
  loader in place of their label, and keep their brightness meanwhile.

## [0.2.13] - 2026-12-03

- Settings › Worktrees › Clean up (and the Clean Up Worktrees command)
  removes, in one confirmation, the worktrees agents made (`mc/…`
  branches) that nothing has touched for 1, 7 or 30 days: no thread, no
  commit, no change to the folder. Threads are kept and detached, branches
  and commits stay. A worktree with uncommitted or untracked changes is
  listed and never removed, even if the changes appear after the list was
  read; one whose folder is already gone leaves Git's list, and only the
  ones you ticked.
- Antigravity threads show their 5-hour and weekly usage again, for the
  Gemini and the Claude and GPT groups. It is read with `agy usage`
  (`agy` 1.5.22 or later), so BenCode no longer touches `agy`'s sign-in
  token or calls Google's API itself. An `agy` older than 1.5.22 says so
  instead of being run, a signed-out `agy` reads as signed out, and one
  `agy usage` answers both groups.
- Every running composer in view shows its ember, in split panes too, not
  only the focused one.
- The Explorer reveals the file whose tab is active: it opens the folders
  down to it, selects it and scrolls to it. It never opens an excluded
  folder (one Git ignores) for it while excluded files are hidden, and
  deleting a file leaves the selection on its folder.

## [0.2.12] - 2026-12-02

- BenCode's own look in place of MonoCode's pixel mascots. Projects and
  groups wear a keycap badge (their initial or a mark picked in the
  project's menu, Badge); an ember circles its rim while the project has
  an agent at work. Bots are smooth vector figures (five shells, five
  visor eyes, seven accents) whose mood shows in the face, with a status
  dot on the navigator only while one works or needs you. Saved picks
  carry over: an older project look reads as its initial.
- While a turn runs, an ember orbits the composer's border in the
  project's colour, trailing a glow and sparks; Reduce Motion keeps it
  still.
- Bots in the macOS menu bar are drawn smooth and whole (spires and ears
  were missing or smeared).
- Badges and figures keep their proportions at every interface scale.
- With the composer hidden (Settings, the Inbox, a Bot in view), the window
  no longer redraws every frame for the ember.

## [0.2.11] - 2026-12-02

- Antigravity and Codex icons are sharp again on 1x (1080p) screens: each
  is rasterized at the exact pixel size it is drawn at instead of a 128px
  image scaled down.
- Backlog tools read a user's activity and watchings (`"me"` or an id)
  without admin rights; they no longer list the space's users first.
- The Explorer opens symlinked folders that point out of the project again
  (nothing is written through them).
- While a commit message generates, hovering its button shows only the X;
  the usage refresh spinner is faded again.
- Keychain answers past the size limit fail instead of being cut, a failed
  folder read loses only the bad thread, and local sockets never fall back
  to the shared temp folder (older builds' leftovers there are swept).
- Copying a turn's text after the thread was cut (an edit, a rollback, a
  Bot reset) no longer crashes.
- A thread shown in a Bot's overview keeps its scroll when a tab closes,
  and its git pill follows git again.
- The Notes and Automations lists keep their scroll when a save re-sorts
  them; the Changes panel's Publish, Sync and Create PR spinners fade with
  their buttons.

## [0.2.10] - 2026-12-01

- Restore full-color Antigravity and Codex provider icons rendered through
  cached SVG images, and update Codex's accent tint to match its
  purple-indigo mark.
- Context menus across the navigator, title bar, composer, file tree, file
  pane, terminal dock, git menus and lightbox now open with no row
  preselected until navigated with the keyboard.
- Faster startup and smoother UI rendering: CLI harness discovery runs off
  the main thread during launch; region spinners step on `MarkLayer`
  instead of per-frame animations; commit graph hover, panel sash drags,
  and unchanged checkpoint polls redraw only their region; transcript
  layout and footers avoid per-frame allocations; Notes and Automations
  sidebars are virtualized; blame history, closed transcript, and
  workspace snapshot caches are bounded; SQLite session queries add `cwd`
  and `provider_session_id` indexes with batched folder-member reads.
- Reliability and security fixes: `remote://` projects now load git sync
  info (`SyncInfo`) properly; Keychain calls drain stdout and stderr
  concurrently to prevent pipe deadlocks; Explorer tree operations enforce
  strict project-root containment (rejecting leading slashes, symlink
  moves, and dangling symlinks); local IPC sockets bind inside a private
  `0o700` per-user runtime directory with `0o600` permissions and
  constant-time token checks; `curl` requests restrict transfers and
  redirects to HTTPS.

## [0.2.9] - 2026-12-01

- Frosted popovers and menus drop their dark base tint back to the original
  2% light glass over dark panels; instead, the backdrop blur shader
  adaptively compresses bright pixels (white images, diagrams, light art)
  toward a dark ceiling so light text stays readable over bright backdrops
  without darkening BenCode's own glass panels.
- The composer's usage-limit notice wraps cleanly onto additional lines in
  narrow panes instead of overflowing past its border, keeps the dismiss
  button pinned to the top-right, and matches the small control size across
  its Switch account, Reset for free and Resume at reset actions.
- Opening files from transcript Read/Edit chips now works reliably across
  all harnesses: Antigravity's `Path` parameter and ACP `locations`, Codex's
  `changes` edits (including multi-file edits and previously saved threads),
  OpenCode's `filePath`, Claude's `notebook_path`, and worktree file paths
  longer than 160 characters (no longer truncated with `…`).
- Resumed Codex turns no longer overwrite finished tool blocks from earlier
  turns when item numbering (`item_0`, …) restarts.

## [0.2.8] - 2026-11-30

- Frosted popovers and menus use a lighter 30% base tint (matching dialogs,
  down from 72%), so they stay translucent over BenCode's dark glass panels
  instead of reading almost opaque.
- A note's Delete is a trash icon at the end of its top line, as an
  artifact's is, instead of a labelled button beside Add to chat.
- The Graph header's hover fill follows the card's rounded corners
  instead of showing square ones over them.
- Menus and pickers clear the hover highlight as the pointer leaves a row.
  Enter still follows the visible keyboard selection or the menu's default.

## [0.2.7] - 2026-11-30

- Sending a message no longer freezes the window for a moment the first
  time after BenCode starts. Finding the agent's CLI (and asking it its
  version, which can take a second just after login or an update) now runs
  in the background for every agent, not as Enter is pressed.
- An Antigravity turn on a machine asks for permission in BenCode, with
  Allow and Deny, as one on this computer does.
- Antigravity can create, search and update Backlog issues again: since
  0.1.59 one untyped field in those three tools made `agy` leave them out,
  so Gemini saw only the rest of the Backlog tools.
- Text fields in frosted popovers and dialogs (Search, Go to File, the
  command palette) show their caret again in the dark theme: the renderer
  dropped a solid rectangle drawn after text over frosted glass. Search and
  Go to File head with the navigator's search field, ringed in the accent
  while it has the keyboard.
- Sessions a bot starts can now report back to it: `report.ask` waits for
  the bot's (or the user's) answer, `report.escalate` flags a problem,
  `report.heartbeat` notes progress and `report.done` hands over an outcome
  and summary, which joins the completion report. Questions and escalations
  reach the bot as a hidden turn, queued while it works, and it answers with
  `sessions.answer`; nothing else of `bencode app` opens to those sessions.
  The bot also hears when a running session shows no activity for 15
  minutes (`silenceMinutes` on `sessions.start` and `board.start`, 0 for
  never).
- A bot can hold a board task on a decision with `board.gate`: the Board
  shows the question with its choices, a pick there goes back to the bot,
  and `board.start` waits until the gate is resolved (`board.resolveGate`).
  A session's open question shows under its task too, answerable in place.
- A bot's board tasks can wait on each other: `dependsOn` on `board.add` and
  `board.update` (refused when it would make a cycle or names no task),
  each task in To do labelled Blocked, with the tasks holding it up, or
  Ready. A task marked `autoStart` starts on its own, with its kept
  `startOptions`, once the last task it waits on is marked done, and the
  bot is told. `board.start` on a task in Review retries it in a new
  session, keeping the earlier one; a completion report names the task it
  ran. A Ready task starts from the Board tab.
- Races: a Bot can run one prompt on two to four harnesses or models at
  once (`bencode app sessions.race`), each in its own worktree and branch
  from the same commit, and hears back once, when all have stopped, with
  each branch's diffstat. The race's tab shows the entrants side by side
  (state, branch, changed files, Open, Review) and keeps one: its branch is
  merged into the base branch only when that branch is checked out with no
  uncommitted changes, after a confirmation, optionally removing the other
  worktrees. The Bot keeps one with `sessions.keep` once the user chose.
- A Bot's habit can run on an event instead of the clock: a pull request
  opening in a repository, checks failing on your open pull requests,
  someone writing `@<bot>` or adding the label `bot:<bot>` on GitHub, an
  issue assigned to you or `@<bot>` in a comment on Backlog. BenCode polls
  with your `gh` sign-in and Backlog connection every 5 minutes (backing
  off on errors and rate limits), runs each event once with its link,
  title and text in the run's brief, and by default acts only on your own
  events; a habit's "Asked by" list adds other logins. New habit, the
  habit's page, `app habits.add` / `habits.update` (`"trigger"`) and
  `chat.card`'s habit card take the new triggers.
- A Bot's chat and its habits' runs now show in the Agents section, in
  "Needs you" and in Next Agent Waiting on You under the Bot's name and
  figure; a click opens the Bot's chat, where a habit's approval is
  answered. A Bot's turn that ends while its chat is not in view, or a
  habit's post, is kept as an unseen outcome until the chat is opened.
- A Bot whose projects include one on another machine is told which, and
  that its own tools (which run on this computer) cannot open those paths:
  it reads their sessions through `bencode app` and starts a session there
  for work on their files, and says so when it cannot look, instead of
  guessing. `bencode app` itself stays off for turns on a machine.
- Look around: a habit offered in a Bot's Habits tab that reads its
  projects on weekdays every 4 hours from 08:00 to 20:00 (git status,
  recent commits, pull requests and checks, CI, waiting sessions) and
  suggests up to three things in its chat, changing nothing. A habit's
  schedule can repeat through the day (`everyHours`, `until`), and a
  read-only habit's run is refused every app call that would change
  something.
- `chat.card` choices: a Bot (or a habit's post) offers up to four replies
  under its message, sent with one click while it is idle. Other card
  types are refused with a hint, as before nothing was shown for them.
- A new Bot can start from a template (Reviewer, Release manager, CI
  watcher, Triage): its soul is filled in and its suggested habits are
  added paused, so nothing runs until you turn one on.

## [0.2.6] - 2026-11-27

- Frosted popovers and dialogs no longer show a faint second frame inside
  their border, square notches at the corners, or bits of the text behind
  them along their edges: since GPUI 0.3.14 the glass was blurred in five
  pieces, each rounded on its own. It is blurred whole again, and in fewer
  passes.
- Go to File (⌘P) and Search (⌘K) find a file written with its line, as
  compilers, stack traces and agents write it (`src/app.rs:197`,
  `src/app.rs:197:5`), and open it at that line; before, the `:197` matched
  nothing.
- Menus and popovers stay readable over a bright picture or web page: their
  glass no longer blurs to near white under light text.
- The effort slider in the model menus takes the theme's accent instead of
  a fixed violet.
- A thread a Bot started, shown over its Overview, no longer draws a second
  card inside the Overview's.
- Send sits as far from the Composer's bottom edge as from its right one.

## [0.2.5] - 2026-11-27

- A project's threads show as soon as BenCode starts, and when a tab of
  another project takes focus; before, only the most recent threads across
  every project were read, so a project could look empty until picked again.
  A thread deleted while you switch projects leaves the right project's
  folders.
- Every resize sash draws one grip: a pill on hover, the same pill in the
  accent while dragged, snapped or not, instead of a full-length line on a
  snap spot.
- The Changes panel's menus (Pull, Commit options, a commit's menu) and the
  Inbox's repair form are frosted popovers like every other menu.
- Quiet fields (assignee, priority, dates, hours…) take the soft hover fill
  rows and buttons use, instead of a dark framed box; the Composer's chips sit
  closer to its bottom edge.
- Antigravity's usage is no longer read: it used `agy`'s own sign-in token
  against Google's API, which Antigravity's terms may not allow. Antigravity
  threads show no usage for now.

## [0.2.4] - 2026-11-26

- Codex is found again in the ChatGPT app's new `codex-cli` package, so its
  turns start and its models show.
- GPUI, which draws BenCode, is updated to 0.3.14, with the frosted glass,
  the browser's cutouts and the chat wallpaper carried over. Its renderer
  draws opaque surfaces once against a depth buffer, batches and sorts
  primitives faster and shapes text without copying it; animations run at
  full rate on M5 Macs, and macOS 14 and later pace frames with a Metal
  display link. Text wraps by Unicode line-breaking rules (UAX #14).
- BenCode now needs macOS 12 or later.

## [0.2.3] - 2026-11-26

- Adjust reasoning effort directly in the composer and Bot effort menus with a
  stepped, animated slider.
- Made macOS Computer Use faster and more reliable: added `computer_batch`
  (with checked `wait` steps and automatic held-input release on failure),
  switched `computer_ui` outlines to breadth-first traversal that skips empty
  layout containers, preserves list/sidebar labels under `interactiveOnly`,
  returns element bounds, and adds `click`/`doubleClick` verbs with z-order
  occlusion checks so background window clicks never hit covering windows.
  Screenshots now default to JPEG (80%, 1280px) with a visible cursor and
  clickable `windowId` frames, and MCP tool schemas stay compatible with strict
  model adapters.

## [0.2.2] - 2026-11-26

- Chat wallpaper fades into the pane below the artwork. Haze keeps the top
  sharp and gradually softens it, including when resizing split chats.
- Unified hover, active and glass surfaces across `bencode-ui` and the app:
  moved `Fill` / `Ink` / `InteractiveSurface` tokens into `bencode-ui`, extended
  `IconButton` for muted/active/custom-icon controls, softened the Terminal
  panel, Composer, `SegmentedControl` and `Toggles` over dark Liquid Glass, and
  aligned icons to the text baseline at every UI scale.
- Stopped premature text truncation across thread titles, tabs and chips:
  opening-prompt titles keep up to 200 characters (and recover full lines for
  legacy 48-character titles), tight tab/chip width caps were widened, and
  `EditorTabs`, terminal tabs, composer chips and diff scope headers now fit
  text with shaped `Ellipsis`.
- Tightened the gap under a turn's status line in the transcript, and hid text
  marked with ANSI Conceal in the terminal on translucent backgrounds.

## [0.2.1] - 2026-11-26

- Simplified the prompt composer layout with quieter borderless toolbar chips,
  neutral disabled Send styling, and workspace controls placed cleanly above
  the centred empty-thread prompt.
- Unified selected and hover row backgrounds across frosted popovers, pickers,
  context menus, command palettes and lists (`Fill::Selected` / `Fill::Hover`),
  removed extra top padding on terminals moved into file pane tabs, and
  optically aligned activity fold and step icons with 14px row text.
- Preserved unsent composer drafts on their original thread during navigation,
  clarified pending agent requests in "Needs you" and actual turn outcomes
  (leaving Bots and habits out of "Needs you" and unseen outcomes), identified
  each review tab's source with a direct link from mixed changes to the
  working-tree diff, stepped busy marks smoothly when idle, and kept unfinished
  tasks still once a turn ends.
- Computer Use now refuses macOS Accessibility control of BenCode's own windows
  so background calls cannot call AppKit window APIs off the main thread.

## [0.2.0] - 2026-11-25

- Local agents can use the macOS desktop after you enable Computer Use in
  Settings and approve their turn. They can capture displays and windows,
  manage windows and native controls, drag across displays, and hold and
  release keys and mouse buttons. Press ⌘⌥. to revoke access across apps.
  Automations, bot habits and unattended bot launches are not offered the
  desktop, since nobody is there to approve it.
- Codex now reads per-request context usage and model context window sizes
  from its rollout JSONL logs so the context meter reflects the active model
  accurately.
- Polished UI details across the workspace: tonal search fields show clearer
  hover and focus feedback, the transcript selection menu flips below text
  near the top edge, activity fold/step icons sit centered on their rows, and
  the macOS title bar balances top and bottom tab gaps.

## [0.1.63] - 2026-11-25

- Model catalogs for Codex and Claude are now discovered and cached per
  provider account profile (`CODEX_HOME` / `CLAUDE_CONFIG_DIR`), and refresh
  automatically when switching, adding or reconnecting an account (and on
  Antigravity account switches), so switching to another plan immediately
  loads its accessible models in the model picker. Bot launches, handoffs
  and `models.list` use the catalog of the account the new thread runs on,
  never another account's models, and the picker notes when built-in models
  stand in while an account's first list loads.
- Reduced idle CPU and per-frame work: project git stats pause while the
  window is hidden and redraw only the rail, git polling backs off to 10s
  while another app has focus, LaTeX skips scanning system fonts when a
  formula has no `<text>` glyphs, streaming markdown tail fading scans only
  the last graphemes, and the code editor caches folds, brackets and
  occurrences across renders of the same buffer state.
- The title bar's tab strip lines up with the floating workspace card, and
  the diff viewer's header and file rows are lighter to match it.

## [0.1.62] - 2026-11-25

- Redesigned the workspace around borderless floating cards over a unified
  window canvas: Chat, File/Browser, Terminal dock, Bot views and in-shell
  surfaces (Inbox, Notes, Automations) sit as softly rounded cards separated by
  open channels with hover-only pill resize handles, while the navigator,
  title bar and right Inspector (Changes / Explorer) sit cleanly on the
  window's canvas without 1px grid dividers.
- Refined dark glass translucency (`Glass::panel`) so floating cards lift
  softly over the window's Liquid Glass canvas without compounding into a dark
  pit against bright windows behind BenCode, and rounded chat background
  photos, the code editor, the terminal grid and the composer cleanly (with a
  darker scrim behind the composer when a chat photo is active).
- Antigravity (`agy acp`) now advertises ACP `elicitation.form` and renders
  interactive `ask_question` prompts (single-select, multi-select and custom
  Other answers) directly in the composer question form, preserving structured
  option selections without losing commas or mixed answers.
- Fixed confirmation dialogs that cleared their pending state on close before
  running the confirmed action: Inbox pull-request actions (merge, close,
  draft), artifact deletion, discarding automation drafts and closing running
  terminals now execute reliably when confirmed.

## [0.1.61] - 2026-11-24

- GitHub issues and pull requests in the Inbox are edited in place:
  assignees (with Assign to me), labels and requested reviewers from the
  item's properties, each with its own busy mark and rolled back when `gh`
  refuses. Reviewers show their verdict and can be re-requested in one
  click, and a pull request is approved, sent back with requested changes
  or commented on from the actions bar, the Review property or the palette
  (Inbox: Review Pull Request).
- Antigravity's subagents (`invoke_subagent`) show as subagent rows named
  for their role, as Claude's do. Antigravity reports neither their steps
  nor their result, so a row marks the start of a run only.
- Comments and review-thread replies on a project on another machine post
  again: the body now reaches `gh` on stdin instead of a file on this
  computer.
- A pull request's merge, close or draft change reports on that pull
  request even after another item is opened, and your own change no longer
  marks it unread. A comment that finishes posting after you switch items
  leaves the new item's draft and reply alone.
- Cancelling a batch send while it reads Backlog descriptions, then opening
  another, no longer starts the first batch's threads.
- A dialog that refuses to close (Esc while a review is submitting) keeps
  the keyboard instead of handing it to the page behind it.
- Cancelling an input-method composition typed over a selection (Backspace
  or Esc in a Japanese IME) can be undone and is seen as an edit.
- Browser MCP: `browser_network` masks secrets in form-encoded bodies
  (`password=…`) as well as JSON, and `browser_history` reports a reload,
  back or forward that fails at once instead of "Now at …".
- Backlog MCP: `backlog_update_pull_request` no longer offers a status
  Backlog's API cannot set, which it used to report as updated.

## [0.1.60] - 2026-11-23

- In-app browser and HTML artifact pages on macOS now sit beneath GPUI's
  Metal layer and show through a transparent cutout, so tooltips, popovers,
  context menus, corner notices and dialogs composite cleanly on top of the
  live page instead of being clipped or hiding the browser while open.
- Jira Cloud joins the Inbox: connect a site with an Atlassian email and
  API token in Settings › Integrations, choose which projects it lists, and
  read issues with their descriptions and comments, reply, and move an
  issue through its workflow from the status pill. Pull requests named
  after a Jira issue link to it, and threads link to the Jira issue their
  first message names. While connected, agents get the built-in Jira MCP
  server (`bencode --jira-mcp`): search by JQL, read issues and comments,
  list and run transitions, comment, create and update issues, and find
  users.
- An Antigravity turn that stops on the plan's quota ("Individual quota
  reached … Resets in 3h53m4s") now shows the amber usage-limit tab on the
  composer, with when it resets and Resume at reset, as Claude's limit does.

## [0.1.59] - 2026-11-21

- Expanded the built-in Backlog MCP server (`bencode --backlog-mcp`) to 33
  tools across all 7 Backlog toolsets (`space`, `project`, `issue`, `wiki`,
  `document`, `git`, `notifications`), with optional `--toolsets` filtering:
  rich issue search and counting (statuses, assignees, creators, types,
  categories, versions, milestones, parent/child, date ranges, custom fields),
  full issue editing (`summary`, `description`, `issueType`, categories,
  versions, parent issue, comments, custom fields), issue deletion, comment
  editing, attachment downloads with inline raster images, related issues,
  space info and activities, full project metadata, categories and milestones,
  wikis, document trees/search/paginated reading with comments, Git
  repositories and pull requests, notifications, and watching lists.
- Expanded the in-app Browser MCP server (`bencode --browser-mcp`) to 21 tools:
  multi-tab management (`browser_tabs`), `fetch`/`XHR` and static resource
  capture (`browser_network`), DOM and computed CSS inspection
  (`browser_inspect`), `browser_hover`, `browser_select`, batch
  `browser_fill_form`, `browser_scroll`, `browser_drag`, `browser_storage`,
  `browser_zoom`, and `browser_dialog`, plus upgraded `browser_snapshot`
  (label resolution, open Shadow DOM, richer ARIA/form states, viewport/scroll
  metadata, subtree scoping), element-cropped `browser_screenshot`,
  double/right/modifier clicks, key modifier combos, filtered
  `browser_console`, and richer `browser_wait` (`textGone`, `selector`,
  `selectorGone`, `url`, `networkIdle`).

## [0.1.58] - 2026-11-20

- Settings now opens as a floating frosted-glass dialog over the window
  instead of replacing the workspace and navigator: its three section groups
  (App, Agents, Workspace) live in a left column inside the dialog, with
  Esc, ⌘W, the close button or clicking outside returning to whatever was
  behind it.
- Eleven of the most visible UI icons (Inbox, Notes, Bots, Sparkles, Chat,
  Terminal, Lightbulb, Sidebars, Usage and Overview) now use Hugeicons' own
  Stroke Rounded designs instead of Lucide-like aliases.

## [0.1.57] - 2026-11-20

- Agent turns no longer hang indefinitely when a command spawned by an agent
  leaves a background process holding `stderr` open: each CLI now runs in its
  own process group and drains `stderr` with a short bound on exit, and
  dropping a run handle no longer panics the output pump.
- Hardened the in-app browser's MCP socket: both the socket and its
  per-process token file are restricted to `0600`, calls require the token,
  enforce size and reply timeouts, and are only accepted while an agent turn
  is running.
- SQLite connections now wait up to 5 seconds on concurrent writes or WAL
  checkpoints (`busy_timeout`) instead of failing immediately with
  `SQLITE_BUSY`.
- Explorer delete and rename refuse to traverse symlinked folders pointing
  outside the project root (unlinking a symlink itself inside the project
  still works safely).
- Remote projects: creating a pull request now sends the PR body over stdin
  (`--body-file -`) so it works on remote machines, repository name detection
  keeps the `remote://` prefix, host file writes use unique temporary names
  to avoid concurrent-save races, and host attachment checks reject `..` and
  escaping symlinks.
- Stopping a running turn now cleans up remote run state and marks open tool
  cards cancelled; removing or steering an earlier queued message keeps the
  inline queue editor pointing at the right item.
- Secondary BenCode instances no longer recover or double-fire Automations
  and Bot habits, Bot `sessions.start` verifies `worktreeCwd` even for
  non-active projects, and the terminal host prevents duplicate-attach races,
  bounds handover writes, and sends `SIGHUP` to the shell's process group.

## [0.1.56] - 2026-11-19

- UI icons across the window, navigator, title bar, composer, inspector and
  Settings now use Hugeicons Stroke Rounded (1.75px stroke weight, MIT)
  instead of Lucide.

## [0.1.55] - 2026-11-19

- Opening a new thread (or running an automation) with a model not in the
  built-in list — such as a newer Antigravity, Codex or OpenCode model —
  before its CLI's live model catalog finishes loading no longer falls back
  to Claude's icon and CLI behind that model's theme and name. Blank
  threads saved with a mismatched harness are repaired on launch.

## [0.1.54] - 2026-11-19

- Closing the floating Bot chat no longer crashes BenCode (0.1.53 made
  the chat's window a kind AppKit could not free).
- Coming back to a thread from Inbox, Notes or Automations no longer
  leaves its chat frozen: scrolling over it moves it again without a
  click first.

## [0.1.53] - 2026-11-17

- Closing or hiding the floating Bot chat (`X`, ⌘W or the summon key)
  no longer activates BenCode or pulls BenCode's main window forward
  over the app you were in: the floating chat is now a non-activating
  panel.
- Opening the browser from a Bot's view (the Browser button, ⌘⇧O, a link
  in its chat or an agent's browser tool) now shows the browser beside the
  Bot's chat instead of leaving the Bot's view for Threads.

## [0.1.52] - 2026-11-17

- The browser opens from a Bot's view: its title bar gains the Browser
  button, and ⌘⇧O, the Browser button or anything else that opens a tab
  (a file, a review, blame) leaves the Bot's view to show it. Before, the
  tab opened under the Bot's view, out of sight.
- Esc stops the turn again after a file, review or terminal had the
  keyboard and then went out of sight (a Bot's view over it, the
  terminal dock closed): the hidden pane still counted as holding the
  keys, so Esc found no thread to stop.
- Reloading a browser tab whose server has stopped now says the page did
  not load. Before, WebKit kept showing the page from before the reload,
  as if the server still answered.

## [0.1.51] - 2026-11-17

- Antigravity no longer reads as signed out after BenCode restarts:
  newer `agy` saves its sign-in with the email as `id_token_email` and no
  `id_token`, which BenCode did not read. Settings now shows which saved
  account is in use, and that account keeps `agy`'s refreshed token.

## [0.1.50] - 2026-11-16

- Agents can create Backlog issues: the Backlog tools offered to a thread
  gain `backlog_create_issue` (project, subject, description, type,
  assignee, priority, milestones, dates, hours; names or ids, Normal
  priority and the project's first type unless named). Before, a thread
  could read, comment on and change issues but not open one.
- Antigravity no longer sends a hidden "background tasks are still
  running" prompt (up to twice a turn) when a turn ends with a command
  still running: the turn now waits for the command to finish, or for a
  minute without word from `agy`, and costs no extra model turn. A turn
  cut short (out of tokens, refused) ends at once, and a message sent
  while it waits goes straight to Antigravity.

## [0.1.49] - 2026-11-16

- The command palette: ⇧⌘P (or `>` in Go to File) lists every command by
  name with its keys, the ones run last first, and runs the one picked as
  if its keys had been pressed where the keyboard was. Commands with no
  key are there too (Inbox, Notes, Automations, the session's Stage /
  Commit / Push, Check for Updates, Show Logs, Reload BenCode), and the
  Inbox's own while it is open. It listed one command before.
- View › Automations opens the Automations view from the menu bar.
- Antigravity's usage is no longer always 0%: it was asked of a Google
  host that answers but counts none of `agy`'s turns, and is now asked of
  the one `agy` sends them to.
- Claude Code's usage chip, details popover, and "Usage limit reached"
  banner now show your Fable weekly limit alongside 5-hour and weekly
  limits, plus any free limit resets (Full reset, Fable reset) with a
  "Reset for free" action.
- Antigravity (`agy acp`) turns no longer end prematurely while a
  background command or task is still running: BenCode tells `agy` via
  `systemPrompt.append` not to yield before tasks finish and keeps the
  turn open if a tool call is still in progress.
- A new thread in a narrow split pane wraps "What should we work on in
  …?" instead of cutting both ends of the line off.
- A thread's name in the navigator keeps room beside its ticket's key and
  a status such as Approve: the key shortens first, where the name was
  down to one letter.
- A signed-out Codex account reads "Codex not signed in" in Settings and
  the usage details again, not Codex's raw error (its wording changed).

## [0.1.48] - 2026-11-16

- Antigravity threads run over `agy acp` (Antigravity 1.5.1 or later;
  older ones keep print mode), so they get the in-app browser's and the
  connected Backlog space's tools like every other harness, ask before a
  command when `agy`'s own setting asks (Allow / Deny in the thread), and
  fill the context meter from `agy`'s own count. Threads started before
  resume their conversation as they were.

## [0.1.47] - 2026-11-13

- Agents reach the Backlog space connected in Settings: while it is
  connected, a thread on Claude, Codex, OpenCode or Grok Build can find
  issues, read one with its comments, comment on it and change its
  status and fields, as you, without a Backlog MCP server of its own.
  The API key stays in BenCode's data folder. Antigravity takes MCP
  servers only from its own config, so it does not get them.
- ⌘L puts the cursor back in the prompt of the thread in view (a Bot's
  too), from the transcript, a file, the terminal or the navigator.
- A title-bar tab holding a saved draft has a dashed outline, as its
  thread's card in the navigator does.
- A split pane's header has Split Right and Split Down. Dragging a divider
  snaps it to the middle of its two panes and to even spacing, lit in the
  accent while it rests there; a double-click evens out its two panes.
- Settings › General › Chat: Collapse tool groups keeps them closed even
  while they run; turning off Fold finished work keeps a finished reply's
  tool calls inline instead of under "worked for".
- Frosted dialogs, menus and tooltips fade their blur in with them instead
  of blurring at full strength from the first frame.
- A Bot can start its sessions on a model and effort of their own: Model
  and Effort under its settings' Sessions it starts, for any start that
  names none.
- A Bot on Claude keeps its standing rules in the system prompt, where
  every turn has them and compaction cannot fold them away; its messages
  carry only its soul and memory, and only when they changed. New Bot
  chats start at low effort and are told to answer quickly, handing long
  work to sessions they start.
- A long report from a session a Bot started keeps its end, where the
  answer is, and says how to read the rest: sessions.read now pages
  through a long message (charOffset, nextCharOffset, totalChars).
- Each Bot's details panel keeps its tab and the page open in it (a
  session, a document, a habit) while you look at another Bot.

## [0.1.46] - 2026-11-13

- Antigravity's usage shows again for Gemini models. Google's summary of
  the limits now lists only the Claude and GPT group, so a Gemini thread
  read "Antigravity usage response was unexpected"; Gemini's 5-hour
  window now comes from the per-model quotas (Google gives it no weekly
  one). A group that cannot be read no longer hides the others in the
  usage details.
- An Inbox item's properties use the room a wide window leaves on their
  right, so long branch names fit, and labels there show in full instead
  of being cut at a list row's width.
- A BenCode left open overnight hears of a new release in the morning.
  The 4-hour update check counted only the time the Mac was awake, so a
  night asleep added nothing; it now goes by the clock, and a check that
  fails (no network yet after a wake) is tried again in 15 minutes.
- A window that stopped repainting while it still took input (around a
  screenshot dropped onto it, say) draws again by itself. The watch for
  stalled frames gave up while macOS called the window covered; it now
  keeps trying until a frame is drawn.
- Asking Claude for its models no longer risks its sign-in: the CLI
  BenCode starts for the list is stopped gently, as a turn is, and asked
  again only every 6 hours (or after Claude Code updates), not each time
  the model picker opens.
- A usage limit from the background tasks Claude answers on resume is no
  longer reported as the prompt's own.
- The prompt outline shows once a thread is first drawn wide enough, or
  resized past the width it needs, without waiting for another redraw.
- Opening a thread shapes its text faster: fonts at each size are kept
  instead of copied for every run of text.

## [0.1.45] - 2026-11-12

- Claude no longer signs out after a stopped turn. Stopping an agent (or
  quitting) killed it outright, and a kill while Claude Code was saving a
  refreshed sign-in left the Keychain with a spent one. Agents now get two
  seconds to wrap up, and quitting waits for them.
- A Claude sign-in that Claude Code cleared from the Keychain shows
  Sign in again, instead of an old credentials file promising a renewal.
- Switching projects with colors of their own changes them at once: the
  fade repainted the whole window, the longest thread included, on every
  one of its frames.
- A long select's filter is a real text field: an input method (Telex)
  types into it, with a caret.
- A pinned tab's card shows its project's figure, so two pins of one agent
  are told apart.
- The composer says when the next message goes to another agent with a
  recap, before it is sent.
- A terminal moved to a tab is back in its tab after a restart.
- A pull request's hover card asks GitHub again 30 seconds after a failed
  lookup, instead of showing the error until BenCode restarts.
- `/commit` has an icon that reads at its size.
- The braille spinner sits centred in its box.
- GPU memory is given back only while BenCode is in the background, no
  longer after two minutes without typing: the first frame after it draws
  every glyph again, a hitch someone reading the window would see.

## [0.1.44] - 2026-11-06

- A site in the browser that asks for a user name and password (a dev
  server behind HTTP Basic Auth, say) opens a sign-in dialog instead of
  showing a white page. The password is kept until BenCode quits, never
  saved.
- A thread moved to another agent with the model picker carries on: its
  first turn there gets a recap of the conversation so far, and the
  transcript marks the switch with a rule, the new agent's mark and
  "Transferred from <model>". Before, the new agent started blind.
- A message that links a GitHub issue or pull request shows it as a
  "PR #12" or "Issue #7" chip; hovering it shows its state, title, a
  summary, its author, branches and labels. A click opens it beside the
  thread, ⌘-click on GitHub.
- Title-bar tabs can be pinned (Pin Tab in a tab's menu): they show as
  cards ahead of the strip in every project, come back pinned after a
  restart, and stay when the others close; ⌘W leaves them open.
- A dock terminal moves to a tab beside the chat: drag its tab onto the
  workspace, or Move to Tab (⇧⌘J or its menu). Closing that tab asks first
  while a job runs in it, as the dock does; Move to Terminal Panel takes it
  back.
- Projects move up and down their list on the navigator from their menu's
  Move, or with ⌥⇧⌘↑ / ⌥⇧⌘↓. Previous and Next Project follow the
  navigator's order, pinned first.
- A project can have colors of its own (Theme colors… in its menu): hue,
  saturation, dark-mode lightness and accent, shown while it is open and
  faded into when switching to it.
- A long list in a select (more than eight choices) filters as you type.
- The `/` commands each have their own icon and color.
- A terminal's right-click menu has Select All (⌘A), scrollback included.
- BenCode gives GPU memory back once it is quiet: 10 seconds after its
  windows go to the background, or two minutes without typing.
- A project on the navigator shows its pin while the pointer is over it,
  even while an agent works there.

## [0.1.43] - 2026-11-04

- Typing with an input method (Vietnamese Telex, for one) no longer quits
  BenCode now and then. A click or arrow key right after a text box's text
  got shorter could leave the caret past its end, and the input method
  asking where the caret was then crashed the app.
- A bot's Changes tab lists its files as the project's Changes does: the file's
  icon, its name, its folder beside it and its status letter.

## [0.1.42] - 2026-11-02

- Files and folders drag from the Explorer and from Changes into a thread's
  composer, as from the Finder. In a project on a machine they go in as an
  `@` mention, since the file is not on this computer to attach. A deleted
  file in Changes has nothing to attach and does not drag.
- The thread list shows a ticket's short key (`D-1147`) from launch. It
  showed the whole key until the Inbox's list landed, pushing the
  thread's name out of its row.
- The icon rail's divider no longer runs through the traffic lights in a
  bot's chat, Inbox, Notes or Automations. It starts under the title bar.
- Opening Notes after launch shows the newest note's text. It showed the
  note empty, and leaving Notes without picking a note then saved over
  it, losing its title, text and tags.
- A window whose display link stops no longer freezes with input still
  working until a resize: BenCode notices the silence and restarts it, after
  MonoCode's fix. Resizing a window also no longer fights its own redraws.
- Images pasted into a thread, and browser snapshots, are kept with the thread
  instead of in a temporary folder the system clears, and are deleted with it.
- Reading further up while a turn runs no longer drops you elsewhere when the
  answer arrives and the tool calls you were reading fold away. You stay in
  that turn.
- Right click in a text box, the code editor or the terminal opens an editing
  menu: Cut, Copy, Paste and Select All; Undo and Redo in the editor; Copy,
  Paste and Clear in the terminal.
- While an agent works, Enter still steers its turn and ⌘↩ now queues the
  message for after it. The send button's icon and tooltip say which one
  Enter will do.

## [0.1.41] - 2026-10-30

- Hiding the floating Bot chat, summoning a bot, or clicking a
  notification while BenCode is in the background no longer drops the
  frame of the window coming forward ("RefCell already borrowed" in the
  log), which could leave it stale.
- Projects and groups wear BenCode's figures, as bots do, in place of
  MonoCode's pixel mascots: on the navigator, the Agents section, notes,
  automations and the composer's runner. Their menu's "Look" row picks
  the body or shuffles; a mascot picked before becomes its figure.
- A thread picked on the navigator, in the Agents section or from a
  notification while Inbox, Notes or Automations is open now shows that
  thread, instead of opening it behind the view.
- What is selected has one quieter fill everywhere: the navigator, the
  title bar's tabs, the terminal's tabs, the Inbox, Notes and Automations
  lists, Changes, the commit graph and the Explorer. A selected terminal
  tab no longer changes colour under the pointer.

## [0.1.40] - 2026-10-30

- Automation edits are never lost: leaving an automation with unsaved
  changes keeps them, name and instructions included, and they come back
  when you open it again. A dot on its card says so. A new automation
  left half-written waits on the New automation page with Continue
  editing and Discard. Reset, Cancel and Discard ask first, and so does
  quitting while edits are unsaved. ⌘S saves the open automation.
- The editor's header shows Save only when there is something to save,
  with a quiet "Unsaved changes" beside it; nothing moves as you type.
- The Active switch in the editor is stored at once, as the card's is,
  without saving other edits. Turning an automation back on now waits for
  its next time instead of running, or counting as skipped, the run it
  missed while paused.
- Run now with unsaved edits becomes Test changes: it runs what is on
  screen without saving it.
- A trigger runs at any minute: the time and the minute are picked from
  columns or typed (0930), Up and Down stepping a minute, with Shift an
  hour.
- A weekly trigger can run on several days ("Mon, Wed, Fri at 09:00"),
  chosen with day toggles. New Monthly triggers run on a day of the
  month, or on its last day when the month is shorter.
- Skip next run passes over one run of an automation, for a holiday,
  without pausing it; the header names the skipped run with an Undo.
- Pause all, at the top of the list, holds every automation for a day,
  three days, a week or until a date you pick. Runs due meanwhile are
  recorded as skipped rather than piling up; Run now still works.
- Duplicate copies an automation as a new, paused one.
- Automations open on an overview of what they did and what needs you:
  runs going now, with Stop; a run that failed or was missed, or waits on
  your approval, with Open thread, Run now and Dismiss; the last week's
  results by day, those finished since you last looked marked New; and
  the runs due in the next day, a skipped one with its Undo. With no
  automations yet, it offers the popular templates.
- Each automation's card says at a glance how it is doing: running and
  for how long, paused, or when it runs next ("next in 18h"), with its
  last seven runs as coloured marks, when it last ran, and its project in
  full. A paused automation's card is quieter.
- The Automations icon on the navigator and the icon rail shows a dot
  when a run failed or was missed since you last looked, or a run waits
  on your approval.
- A trigger's own "Next run" now leaves out a skipped run and the runs
  Pause all holds, as the header does.
- A wheel over an open date or time picker scrolls its columns, not the
  page under it.
- Text boxes of several lines, such as an automation's instructions,
  scroll under the wheel, and the page around them only once they reach
  an end. A long text opens at its top rather than its last line.

## [0.1.39] - 2026-10-29

- Monos are Bots now, BenCode's own: the rail, Settings, menus, the menu
  bar and what a bot is told say bot, and a new bot goes by a name of its
  own (Pip, Juno, Rook…) until you name it. Your bots, their chats,
  souls, memories, habits and boards are all kept as they were.
- Bots wear figures of their own instead of MonoCode's mascots: a body,
  eyes and gear you pick (or shuffle) in a bot's settings, in its colour,
  with cheeks that glow. A figure shows its bot's mood: it hops while it
  works, raises a "!" when it needs you, sparkles for a moment when a turn
  finishes, smokes after one fails, and sleeps with a "z" until its next
  habit, the title bar saying when. The menu bar icon is BenCode's `›_`,
  with a dot while a bot needs you.
- ⌥Space opens a bot's floating chat over any app, ready to type, and
  hides it again; pick another shortcut or none in Settings › Bots.
- Ask Bot About This Thread (⇧⌘I, or Ask in the menu over selected text)
  opens the bot that works on the thread's project with the thread as a
  card in its composer: it reads which thread, its latest exchange and
  what you picked, then your question.
- A bot's chat lists its projects' threads that wait on you or finished
  while you were away, in either window: Allow or Deny a command in place,
  Answer a question, or open the thread; × sets them aside until
  something new comes.
- A bot's chat no longer shows the plan's usage under its composer: the
  usage at the navigator's foot is the bot's while it is in view, and
  switches its account there.
- The icon rail shows each agent at work as its project's mascot, with a
  dot while it waits on you or finished unseen; a click opens its thread.
  The project icon's popover lists the project's latest threads, with
  their state, New thread and Show all, above the projects.

## [0.1.38] - 2026-10-29

- The Inbox's rows read at a glance: a line of status, a short key
  (`C-289` where every Backlog project starts `ACME_SHOP_`, the
  whole key in its tooltip), the issue's type, a due mark when it is
  overdue or due within five days, an arrow for high priority and a short
  age, over a title of up to two lines. A pull request or issue from
  GitHub reads `#483 · repo` with one label. Only unread titles are bold.
- The Inbox works from the keyboard: opening it hands its list the
  keyboard and opens the first unread item, then J/K or ↑/↓ move, ⌘↩
  sends an issue to an agent, O opens it in its tracker, / filters (Esc
  goes back to the list), R refreshes, U marks it read or unread, A
  assigns a Backlog issue to you, C writes a comment, T translates into
  the language last picked (again for the original) and Y copies its key
  and title. Settings › Shortcuts lists them.
- Inbox translations are kept: refreshing, switching "Mine" or quitting
  no longer throws them away, so the same ticket or comment never costs a
  second turn. A translation shows again while the text it was made from
  is unchanged; when a description or comment is edited, its old
  translation steps aside and Translate offers a new one. The list shows
  translated titles, the original in their tooltip. The newest 2,000,
  none older than 90 days, are kept in the data folder.
- "Always translate into …", off by default, in Settings › Integrations
  and the item's Translate menu: opening an item whose title or
  description is not already in that language translates it, one turn on
  the picked model for each item opened (none when a kept translation
  still matches). Nothing is translated from the list or the background
  refresh, and comments stay on their own Translate.
- An Inbox item reads in two columns when there is room: the title,
  actions and description on the left, its properties on the right
  (a Backlog issue's assignee, priority, milestone, resolution, dates,
  hours, type and category; a GitHub item's assignees, labels, review
  and branches), so the description starts near the top. Properties are
  plain name and value rows that show their frame on hover, an empty one
  a quiet "—", and the due date says how far it is ("in 5d", "today",
  "2d overdue" in red). In a narrower window they wrap under the actions.
- A Backlog issue's status pill at the top is its status picker; the
  second status menu among the actions is gone.
- Translate sits in the description's header: "Translated from Japanese
  · Show original" and the language menu while a translation shows, a
  small Translate menu otherwise. The header no longer repeats the
  author.
- Scrolling down an Inbox item keeps a slim bar at the top with its
  status, key, title, Send to agent and Open in its tracker.
- A thread started from a Backlog issue is linked to it, as one from a
  GitHub issue is: "Send to agent" links the new thread at once, a first
  message holding an issue URL of the connected space links it, and the
  Link dialog takes Backlog URLs. Threads started from an issue before
  this are linked as they load, from the URL their first message holds.
- Send to agent titles the thread with the issue's title (its
  translation while that shows), without its key. Wherever a thread's
  title shows (the navigator, tabs, the Agents section, search,
  notifications), a key it starts with is left out when the thread is
  linked to that item; the badge beside it names the item instead, a
  Backlog issue by its short key (`C-289`). Its tooltip gives the whole
  key and the title; a click opens the item beside the thread, ⌘-click
  in its tracker.
- Inbox rows show their threads: a spinner while one works, an amber
  mark while one waits on an approval or a question, a check when one
  finished unseen, a quiet agent mark otherwise, with a count past one.
  Its tooltip names them, and a click opens the thread.
- An issue with a thread offers "Open thread" (its newest) where it
  offered "Send to agent", and ⌘↩ follows. The button's menu starts a new
  thread, one in a new worktree, or one in Plan mode, and holds the
  project threads start in, which no longer takes a dropdown of its own.
  The item's properties list its threads, with their state, harness,
  model and age; a click opens one.
- A pull request named after a Backlog ticket, in its title or its
  branch (`ACME_SHOP_D-1147 docs: …`,
  `feature/acme_shop_d-1147-sync`), is linked to it. The ticket's
  row shows the pull request's number, tinted as open, draft or merged,
  its tooltip listing them all; its properties hold a Pull requests
  section. The pull request's properties name its Ticket,
  with the ticket's status and title. A click on either opens the other.
- The Inbox pins what needs you on top: an item a tracker notified you
  about (Backlog's notifications to you; GitHub's review requests,
  mentions, assignments and replies on threads you take part in) since
  you last opened it, or one assigned to you that you have not read.
  The navigator's Inbox mark now means that, not "anything updated",
  since teammates update tickets all day; the unread dot on rows stays.
  BenCode only reads the notifications, never marks them read, and asks
  each tracker at most once a minute (GitHub's own pace when slower).
- The Inbox list groups by project, status (Backlog's workflow, then
  GitHub's Open, Draft, Merged, Closed) or due date (Overdue, Due this
  week, Later, No due date), and sorts by update, due date, priority or
  creation, from the menu beside the kinds. A group's header shows its
  count and folds it with a click. The choice and the folded groups are
  kept.
- The Inbox's kinds show their counts ("All 142 · Issues 120 · PRs 22")
  under the other filters. Under the search, Mine and a new Unread sit as
  toggles, M and ⇧U from the list, and each filter in force (the source,
  each status) shows as a chip that removes it.
- An Inbox item opens in a tab beside the chat, so the ticket stays in
  view while its thread works: from the item's "Open beside the chat"
  button (or B in the list), from a thread's badge, and with Send to
  agent or Open thread, which leave the ticket open beside the new
  thread as a preview tab. The tab shows the item as the Inbox does, in
  one column: its properties, description and conversation, translated
  as there. Comments are written in the Inbox, a click away. An item the
  Inbox has not listed is fetched for the tab.
- Pull request rows show their checks as one mark, green when they
  passed, red when one failed, a spinner while some run (the counts in
  its tooltip), and the review once settled: Approved or Changes. A
  ticket's Pull requests section reads the same for each.
- A pull request offers "Review with agent" (or "Open thread" once it
  has one), and ⌘↩ follows: a thread in its project, linked to it, asks
  the agent to read it with `gh pr view` and `gh pr diff`, review its
  correctness, risks and tests, and draft comments for you, posting
  nothing unasked. Once reviewers asked for changes, the menu's "Address
  review comments" starts a thread in a new worktree that checks the
  branch out, reads the review threads, fixes them and runs the tests,
  pushing only if you ask.
- Several issues go to agents at once: ⌘-click picks items in the Inbox
  list, ⇧-click picks a range, X picks the open one and Esc lets them go.
  With two or more picked, a bar under the list (or ⌘↩) sends them, in
  new worktrees or in Plan mode from its menu, after a confirmation that
  lists them and says how many turns start on which model. Each issue
  gets its own linked thread, started at once, so the agents run side by
  side under Agents. Issues that have a thread are skipped unless you
  tick them in; pull requests are left out.
- A thread with a turn in flight cannot be archived: its card keeps
  the spinner on hover instead of an Archive button drawn over it, and
  the thread and tab menus say to stop the turn first.
- A browser page's console, as agents read it, names the script,
  stylesheet or image that failed to load. A dev server's page left
  blank because one of its modules did not load now says so instead of
  logging nothing.
- The browser reloads a page ignoring its cache: ⌘⇧R (View › Reload
  Page Ignoring Cache), ⇧-click on Reload, or `hard_reload` for agents.
  A plain reload keeps the files a server marked as never changing, and
  a dev server may rebuild them under the same address (Vite's
  pre-bundled dependencies): the page then loaded the old ones and came
  up blank.

## [0.1.37] - 2026-10-28

- GPUI, which draws BenCode, is updated to 0.3.10, its Metal renderer
  vendored again with the frosted glass carried over. Fonts are resolved
  once and kept, sprites are drawn in fewer batches, and layout follows
  CSS more closely: the ⌘K search dialog opens at its full height instead
  of cutting off its sixth row, and a new thread's greeting sits in the
  middle of its pane.
- The bundled SQLite is 3.54 (rusqlite 0.41), and math reads `\slashed`
  and `\centernot` (RaTeX 0.1.15). BenCode no longer builds the
  deprecated `cocoa` crate.
- Selecting text works as on a web page across the transcript, reviews
  and the Inbox (gpui-kit's window selection, adapted): a selection paints
  as whole rows, a drag between paragraphs follows to the one above
  instead of stalling, a drag held at the list's edge keeps scrolling, and
  pressing a button or a floating control over text (Jump to latest)
  starts no selection. A selection still outlives its text scrolling out
  of view, and ⌘A / ⌘C take the whole thread.
- A folder in Changes can be discarded whole (↶ beside its Stage button,
  after a confirmation): its tracked files go back to what is staged and
  its untracked files are deleted. A worktree or other repository inside
  it is left alone.
- The branch chip under the composer shows a long branch name whole in
  its tooltip, and the branch picker opens scrolled to the current
  branch, highlighted, so ↑/↓ start from there.
- Dialogs in the dark theme show their frosted glass: the scrim behind
  them is lighter and the card's tint thinner.

## [0.1.36] - 2026-10-27

- A git pill under a settled thread whose own edits are still uncommitted
  asks its agent to Stage, Commit, or Commit & push only the files it
  changed, leaving other threads' and your work alone; once committed it
  offers Push. The action's message shows the commits the turn made, with
  their files, a link to each on GitHub, and where they were pushed.
  `/stage` and `/commit` (unless a skill has that name) and the File
  menu ask the same while the pill is hidden.
- Picking another account in the usage popover moves the current thread
  to it in place instead of opening a new thread. A Claude session
  resumes there; otherwise the composer holds a Handoff card, so the next
  message brings the conversation along. A running turn still opens a
  new thread.
- A thread's first message links it to the GitHub issue or pull request
  it names: a pasted URL, "PR #12" or "issue 7" in the project's
  repository, or "this PR" for the branch's pull request. A link already
  there is kept.
- The terminal hands the wheel to programs that track the mouse (vim,
  htop, tmux) instead of scrolling past them.

## [0.1.35] - 2026-10-27

- Opening a thread that runs in a worktree no longer narrows the thread
  list and the title bar's tabs to that worktree; only picking one in the
  thread list's switcher does. Git, the Explorer and the composer still
  follow the thread's worktree.
- Lists follow the keyboard: the highlighted row stays in view as ↑/↓
  move through Go to File (⌘P), the model picker and a question's
  options, and the thread list scrolls to the thread ⇧⌘↑/↓ opens.
- Tooltips are frosted glass like the other popups. Frosted cards no
  longer turn dark in the middle: a drop shadow is drawn only outside its
  element, as in CSS, instead of under the glass.
- A tooltip that says several things sets its first line above the rest,
  a step quieter (a thread's title over its model and branch, a tab's
  thread over its project). The usage chip's tooltip lines each limit up
  in columns: "5-hour limit · 71% used · Resets in 4h 18m".
- A picture (PNG, JPEG, GIF, WebP) opens in the file pane as a tab that
  shows it, with its size, instead of "Binary files cannot be edited"; a
  click shows it full-window.
- A review of changes, a commit or a thread's changes shows a changed
  picture's old and new versions side by side instead of "Binary file
  changed".

## [0.1.34] - 2026-10-26

- In the dark theme on macOS, popovers and menus are frosted glass, as in
  MonoCode: what lies behind them shows through blurred instead of being
  covered by an opaque card. GPUI's Metal renderer is vendored with
  MonoCode's backdrop blur to draw it.
- Every dialog is frosted too (the Mono settings, ⌘K search, confirmations,
  prompts and the command palette), so the window behind shows through
  blurred instead of the dialog sitting dark on the dimmed window; and so
  are the lists of menus, selects and date pickers, hover cards, and the
  reminder and harness update notices.
- A working thread's title shimmers in the navigator, as a busy
  project's name does.
- The interface uses the system's fonts, San Francisco and SF Mono.
- BenCode's components are its own code now, no longer a library it
  fetches: the app is smaller (27MB instead of 30MB) and builds faster.

## [0.1.33] - 2026-10-26

- BenCode has a layout of its own. The project rail and the Sessions
  sidebar are one column, the navigator (⌘B): Search with Inbox, Notes
  and Automations as icons, the Agents section, the projects, then the
  project's threads, with Settings and the focused thread's usage at
  its foot (Refresh always beside it). A width kept for the old rail of projects alone gives way to the
  navigator's default.
- The Agents section at the top of the navigator lists every turn in
  flight across projects, those waiting on you first: a command an agent
  asks to run is allowed or denied right there, a question opens its
  thread. While the navigator is collapsed, a badge on the icon rail or
  in the title bar counts them, amber while one waits. Go › Next Agent
  (⌥⌘A) steps through them, those waiting first.
- Changes and the Explorer open in the inspector at the window's right
  (⇧⌘B shows or hides it, ⌃⇧G and ⇧⌘E pick one), so the threads stay in
  view beside them. It remembers whether it shows, what and how wide.
- The footer is gone: the browser and the terminal (or its running jobs)
  sit at the title bar's right, beside the inspector's toggles, Changes
  with the working tree's diff stat. BenCode's CPU and memory readout is
  gone with it.
- A thread takes one line: its harness, title, badges and age (hours
  alone), Archive over the age on hover; the model and branch are in its
  tooltip, and a worktree's thread marks its branch. About twice as many
  fit, and the thread in view carries the accent at its edge. Title bar
  tabs keep to one line.
- The navigator's sections share one look: Agents, Monos, Projects and
  Threads, each with its count or button. The Monos fold into their faces
  in the section's header (a click on "Monos" lists them), the projects
  no longer scroll under them, and Threads names no project twice: it
  counts them, with the working copy switcher when the project has
  worktrees.
- A pane of a split names its harness (or what its run waits on) and its
  model in its header; the focused pane is underlined in the accent.
- Git hooks find the tools your terminal finds when `.zshrc` sets them
  up (nvm, pyenv, conda): BenCode reads PATH from an interactive login
  shell, not a login shell alone, so a husky hook no longer runs
  Volta's empty `pnpm` over nvm's. A slow `.zshrc` can skip work while
  `BENCODE_RESOLVING_ENVIRONMENT` is set; after 5s BenCode falls back.

## [0.1.32] - 2026-10-23

- In the dark theme, the row under the pointer or the keyboard in a
  select's list or a menu shows, as it does in the model picker; those
  lists sit on the same glass as BenCode's popovers.
- An Inbox item's description and comments can be selected and copied:
  a drag across them, a double or triple click, ⌘C, ⌘A and Esc, and a
  click on empty space clears, as in the transcript. They are drawn as
  the transcript draws a reply.
- A Backlog issue's Milestone field stays one row high with a long
  milestone: its name shortens and the chevron keeps its place.
- A copy button beside an Inbox item's key copies the key and title
  (`PROJ-1120 Fix the login`), as Backlog's clipboard button does.
- Translate on an Inbox item puts its title and description into
  Vietnamese, English or Japanese in place (one turn on your own
  sign-in); the same menu turns back to the original. Each comment and
  reply has its own Translate on hover, into the language last picked.
  Settings › Integrations › Translation model picks the model from any
  installed provider (Claude Haiku by default); the model and language
  are remembered.

## [0.1.31] - 2026-10-23

- Signing in to Claude or Codex (Add account, or the usage popover's
  Sign in) shows the link the CLI printed, with Open link and Copy link,
  for a browser that did not open or one on another device. For Claude,
  the code that page shows is pasted back in BenCode and sent to the CLI,
  like Claude Code's own "Paste code here" prompt. A sign-in that is
  waiting can be cancelled.
- Right-clicking a tab beside the chat opens a menu, as in an IDE:
  Close, Close Others, Close to the Right, Close Saved and Close All;
  Keep Open for a preview tab; Copy Path, Copy Relative Path and Reveal
  in Finder for a file, review or history tab; Copy Commit SHA for a
  commit. A file with unsaved edits stays open unless you discard them.
- Fixed: opening a Backlog issue in the Inbox quit BenCode when its
  project's milestones had not loaded yet or it had none. Settings ›
  Worktrees and the automation editor no longer risk the same with no
  project, or no local branch, to pick.

## [0.1.30] - 2026-10-23

- Settings › Providers › Import sessions brings the sessions you ran in
  Claude Code or Codex outside BenCode in as threads, one button per
  provider. Each lands in its project with its transcript, model, branch
  and account, and the next message resumes the same CLI session.
  Sessions BenCode has or once had (a deleted thread's, one a thread
  moved on from) are left as they are, and so are ones BenCode, MonoCode
  or a script started (`claude -p`, `codex exec`); ones whose folder is
  gone, or that ran in the home folder, are skipped.
- A lone `/clear` in the composer starts a fresh thread in place of the
  idle one, in the same project, worktree, model, settings and account;
  the next message opens a new CLI session and the old thread stays in
  history.
- A review's lines can be selected and copied: a drag, a double or
  triple click, ⌘C, ⌘A and Esc. Side by side, a selection stays on the
  side it started on, so a copy is that side's code. A reload that
  changed nothing keeps the selection.
- Settings, Mono settings and Automations share one row and group style.

## [0.1.29] - 2026-10-22

- Sync Changes, Pull, Commit and the other Changes actions keep running
  in their project when you switch to another: the other project's
  panel no longer shows them loading or locks its buttons, and what an
  action ends with (its next step, its message, a failure or a status)
  lands in the project it started in. Two folders of one repository
  share one action at a time; the commit message is kept per checkout.
- In a chat, a drag that starts beside the text (a margin, the gap
  between messages, past a short line) selects from the nearest
  character, as a drag on the text does. A drag from a button or a
  card selects nothing.
- The shimmer on busy labels no longer spreads the letters apart as it
  passes ("5.5").

## [0.1.28] - 2026-10-22

- A thread on another Claude account has the MCP servers of your own
  `~/.claude.json` (user, and this project's local ones), as a thread
  on the default account does; before, it started with none.
- A review's file header keeps its width as it sticks to the top while
  scrolling, with scroll bars always shown.
- Memory: a file whose preview tab another file took over is closed
  with it (unless it has unsaved edits), a Mono's background image is
  let go once you leave the Mono, and only the last three folders left
  keep their file lists.
- A Mono background that cannot be drawn is no longer retried on every
  frame, which kept the window redrawing.
- While agents run, the once-a-second redraw for "Working for 12s"
  reaches only the panes of the threads that run, not every pane.
- Go to Definition stops the previous search when another starts.
- Line blame reads a commit's details once the caret rests on its line,
  not on every line an arrow key passes; it keeps only what the card
  shows, for the last 64 commits.

## [0.1.27] - 2026-10-22

- A file open in the editor keeps the project it was opened from: after
  switching projects, saving, blame and Go to Definition still act on
  that file, and the same relative path in another project opens in a
  tab of its own instead of showing the first project's file.
- Changing a Backlog issue's milestones no longer removes its archived
  ones, or ones made after the Inbox listed them.
- A Backlog picture that cannot be downloaded keeps its original text
  instead of showing as broken.
- Deleting a thread together with its CLI session keeps that session
  when another thread, loaded or not, still resumes it.
- A thread's branch follows its agent's checkout even when the thread
  was in the background as its turn ended.
- The composer's runner no longer flickers in a Mono's view, and no
  longer keeps the window redrawing while it runs there.
- Search (⌘K) shows the project's files as soon as they are listed,
  without another keystroke.
- The Inbox's detail column is centred again.

## [0.1.26] - 2026-10-22

- View › Swap Chat and File Pane (⌥⌘S) puts the file pane left of the
  chat, or back to its right; the choice is kept.
- Right-click an image in the full-window preview to copy the image,
  copy its path, or reveal it in Finder.
- A Backlog issue in the Inbox shows its fields under its actions and
  edits them in place: assignee (with Assign to me), priority,
  milestones, resolution, start and due dates, estimated and actual
  hours.
- A Backlog issue's pictures show in the Inbox, in its description and
  comments: the attached files they name are fetched once and kept.
- Search (⌘K) no longer holds up typing in a long history: a query is
  matched in the background once typing pauses, and a word typed
  without its accents is found quickly in accented text (Vietnamese,
  French, …).
- Go to File and the `@` picker rank the project's files once per
  keystroke, not again on every redraw or hover.
- A running agent's thread is saved without copying its whole
  transcript each time, so long threads stream more smoothly.
- Adding a note to a chat keeps the note's project when it is on
  another machine.

## [0.1.25] - 2026-10-21

- Go to Definition in the editor: ⌘-click a name, or press F12, and the
  line that declares it opens with the name selected, in this file or
  another. BenCode searches the project for it (`fn`, `def`, `class`,
  `func`, `const … =`, C-style functions, `#define`, …) in files of the
  same language, new files included, so there is no language server to
  install or keep running, and it works in projects on another machine.
  When the name is declared in several places a picker lists them, best
  first; a body is preferred over its prototype and this file over
  others.
- The editor scrolls sideways: a line longer than the pane no longer
  ends at its edge. Swipe sideways (or Shift and the wheel) to read the
  rest while the line numbers stay put, and the caret, moved or typed
  past the edge, brings the view along.

## [0.1.24] - 2026-10-21

- A Claude Code edit shows what it changed under its row, as the CLI
  does: "Added 2 lines, removed 1 line", then the lines with their
  numbers, coloured as in a review. A long one shows its first lines
  until Show more. Codex and Grok Build edits show the row alone for now.
- Line blame in the editor, as in GitLens: the caret's line ends with
  who last changed it and when ("You, 3 weeks ago • subject"), and the
  toolbar names them too. Resting on that opens a card with the
  commit's message and date, its change to the line, its id to copy, and
  buttons to open the commit or the file's history.
- File History (⌥⌘H, the clock in the editor's toolbar, or the blame
  card) lists the commits that changed a file, across renames; a click
  opens the commit beside it.
- The footer's usage follows the agents: when a turn ends, the account
  it ran on (Claude, Codex, OpenCode, as Antigravity already did) is read
  again, so the meter no longer waits for Refresh. Agents ending together
  on one account read it once.
- A file a reply names opens even when the agent shortens its path
  (`antigravity.rs`, `app/usage.rs`): the project's file it means is
  found, an open one first. `usage.rs:42` opens at line 42.

## [0.1.23] - 2026-10-20

- Deleting a thread can delete the CLI's own session too: tick "Also
  delete the … session" in the delete dialog, and the choice is kept for
  next time. Works for Claude Code, Codex, Grok Build and Antigravity on
  this machine; the session can no longer be resumed from the CLI.
- View PR in Changes follows the project or branch you switch to at
  once, instead of showing the last one's pull request until GitHub
  answers.
- Display math written as `\[ … \]`, as agents often write it, is
  typeset like `$$ … $$`.
- The page tabs of an automation, a note and a pull request in the Inbox
  slide their line to the chosen tab and move with the arrow keys; the
  number of changed files sits on the Files changed tab.
- The permission prompt, a saved draft, the review card, the find bar,
  reminders, the usage-limit notice and the account popover use the
  same buttons as the rest of the app, with focus and disabled states.
- Split dividers draw a whole pixel, and formulas are as wide as they
  typeset.

## [0.1.22] - 2026-10-20

- Settings › External editors lets you pick the default editor: Make
  default beside an editor sends files and workspaces there. Antigravity
  IDE is found too, and VS Code, Cursor and Antigravity IDE open a file
  at its line even when their shell command is not installed.
- An automation picks its model and access with the composer's own
  pickers, a machine's models included. Its header sums it up: the
  project, the model and when it runs next. The project moved to the
  Session settings, and an automation with no trigger says it runs only
  when started by hand.
- Settings › Providers has a refresh button that looks for agent CLIs
  again, for one installed or removed since launch.
- A file link in a Mono's chat, in the floating window too, opens the
  file in the main window. `file://` links open as files.
- Dragging a split, the file pane or the terminal dock stops at a chat
  pane's minimum size, and the model and access chips shrink in a narrow
  pane instead of pushing Send out.
- A short empty thread scrolls instead of rising over its header.
- Closing a terminal tab shows its neighbour, not "No terminal".
- A file dropped on the floating Mono no longer leaves "Drop files to
  attach" up in the main window.
- Pickers mark the chosen row with a check, and a disabled commit
  message field no longer takes focus when clicked.

## [0.1.21] - 2026-10-19

- Search (⌘K) is redone, and opens as a dialog over what you were
  doing instead of replacing it. Before you type it lists your recent threads,
  files and projects. Results are ranked: a title match comes first, then
  the project or branch, then what was said, newest first within each.
  The text that matched is marked, and a match inside a conversation
  shows the line it is in. All shows a few of each kind under a heading,
  with counts on the tabs. ↑↓ move, ↵ opens (a file now opens in the
  editor), ⌘↵ mentions a file in the prompt, Tab / ⇧Tab switch the tab.
- A session a Mono started opens as a pane over its Overview, where you
  can read it and type into it; Open in workspace moves it to a pane of
  its own. It now streams and takes keys while shown there, and launch
  cards show the session's current title.
- A split pane with no message yet shows the greeting and its composer
  without being clicked first.
- The browser's toolbar has a + button that opens another tab (⌘⇧O
  still does too).
- A long prompt scrolls with the mouse wheel or trackpad, with a scroll
  bar, and still follows the caret as you type.
- After closing Web Inspector with its own Close button, the composer and
  the terminal take keys again.
- A right-click menu (on a tab, in the sidebar, the Explorer, Changes or
  the terminal) no longer opens under a browser page: the page hides
  while the menu is open.

## [0.1.20] - 2026-10-18

- Much less CPU while agents work. The window is now drawn in parts (the
  rail, the sidebar, each chat pane, the file pane, the terminal dock,
  the footer), and a change redraws only the part that shows it: a
  streamed token redraws its own pane, or nothing when the thread is off
  screen; a keystroke redraws its composer; terminal output, an edit in a
  file, hovering and scrolling redraw only where they happen.
- Spinners, shimmers and mascots step on a layer of their own instead of
  redrawing the window around them: a step of the clock while an agent
  runs costs under a millisecond where it took about seven.
- The Inbox poll redraws nothing when nothing changed, and a git refresh,
  the usage countdowns and the terminal dock's changes redraw only what
  shows them.

## [0.1.19] - 2026-10-18

- A new thread opens on a livelier screen: the harness' mark in a soft
  glow, a greeting for the time of day, the question in large type with
  the project in the harness' colour, and a glow around the composer
  that brightens while you type. Starter prompts under it (Explain this
  codebase, Find a bug, Write tests, and Review my changes when the
  project has uncommitted changes) fill in the prompt with one click.
  It all rises in once as the thread opens; with Reduce Motion it
  simply appears.
- A pull request in the Inbox has a Files changed tab: its diff, file by
  file, in the same review as working-tree changes. The tab you picked
  stays for the next pull request.
- OpenCode 2 works again: its models and agents are listed, variants are
  passed the way it now expects, and each turn runs in the thread's own
  folder.
- The composer's branch chip follows the branch the agent checked out.
- With the window's glass on, the terminal dock's frame is see-through
  too. The terminal itself still draws its own solid background.
- Monos: their files are read as their chat opens, so the first turn
  never waits on the disk, and again after every turn; a fresh session
  keeps the Mono's account; what its habits posted while you were away
  is handed over newest first, capped at 4,000 characters; a reaction
  after a session's report no longer hides the report.
- Faster redraws: stacks that only stack are laid out once, and every
  view draws its ink, fills and status colours from one set of tokens.

## [0.1.18] - 2026-10-16

- A Mono can plan bigger work on a board: it splits a request into
  tasks, starts each in a session of its own, and reviews the results
  when they come back. The Overview's Board tab (where Sessions was)
  shows the tasks under To do, Running, Review and Done, and the other
  sessions the Mono started below them. A task opens its session; Mark
  done, Reopen and Remove are on hover.
- A Mono's account can be switched from the usage chip under its
  composer, not only at a usage limit. Its next message starts a new
  session on that account, briefed on the recent conversation.
- A thread stopped by a usage limit can carry on as another account:
  Choose another account on the limit's tab switches it and resumes.
  A Claude session's files are copied to the new account, so the same
  session goes on with all of its context; when they cannot be, a new
  session starts with a Handoff recap of the conversation. A Mono's
  account switch carries its Claude session the same way.
- Moving a thread to another provider and back keeps the account picked
  for that provider in the project, instead of falling back to the
  default account.
- With the window's glass on, a dialog's backdrop is lighter, so the
  glass still shows around it.
- Releases are signed with BenCode's own certificate, so permissions
  granted to BenCode (Screen Recording, Accessibility, Keychain items…)
  stay granted after an update. This release asks for them one last time.

## [0.1.17] - 2026-10-16

- Monos do much more through `bencode app`, after MonoCode: they edit
  their own soul and memory, read and write your notes, list models,
  keep habits, and start sessions in your projects (in a worktree or a
  folder) that report back when they settle. Habits run on their
  schedule or on Run now and post in the Mono's chat; the Overview's
  Habits tab lists them under Today, with a page for each and New habit.
- A Monos icon in the macOS menu bar opens a Mono's floating chat; Settings
  › Monos can hide it. A Mono can have its own chat background, set from
  its rail menu.
- A Mono's conversation carries on in a fresh session, briefed on the
  recent exchanges, once it fills 80% of the context window.
- The rail shows unread counts on Monos, introduces them ("Meet Monos"),
  and lets you drag them into order.
- Replies draw Mermaid diagrams, as MonoCode does, and `$$` formulas.
  Both show in the transcript, the markdown Preview, Notes and artifacts.
- Resume at reset now survives a quit or restart: the usage-limit notice
  and its armed resume come back when BenCode opens again.
- Updating Grok Build no longer spins forever when its updater stays
  running after the install.

## [0.1.16] - 2026-10-16

- A Mono can save its work as artifacts, after MonoCode's: a document
  (Markdown) for a report, review or plan, or a visual (a self-contained
  HTML page, for a chart, table or diagram). A card under its reply opens
  it over the Overview, where Documents now lists everything it wrote;
  Copy and Delete are in the reader's header. Visuals run sandboxed, take
  the app's theme, and open links in your browser. The Mono reaches the
  app through `bencode app`, with a credential that works only while its
  turn runs. Artifacts stay out of your Notes.
- Markdown files open as a rendered Preview, with a Preview / Source
  switch in the editor's toolbar; the last choice is what the next file
  opens in. Frontmatter folds into Properties, and a search result opens
  the source at its line.
- BenCode checks for updates every 4 hours and when its window comes to
  the front, not only at launch.
- The Changes tab's pull request reads are cached for a few seconds, and
  a failed read keeps the last one instead of clearing it.
- The app is a fifth smaller (29MB to 24MB).

## [0.1.15] - 2026-10-16

- Remote machines, after MonoCode's remote access. Settings › Connections
  adds a Mac or Linux machine over SSH: BenCode installs its host there
  (`~/.bencode-host`, checked against the release's checksum) and keeps a
  connection open. A host key or a password is asked for in Settings.
- Rail **+** › **Open folder on a machine…** opens a folder there as a
  project, marked with the machine's name and its connection's dot. Its
  threads run on the machine, and keep running when the laptop sleeps or
  BenCode quits; reopening BenCode picks them up again. The Explorer,
  editor, Go to File, search, Changes, history, branches, worktrees, pull
  requests and terminal tabs work on the machine, and the model picker
  lists the machine's own CLIs and models.

## [0.1.14] - 2026-10-15

- A Mono's settings open in a dialog of their own: General (its face and
  colour, name, model and the model's settings, permissions, projects,
  Reset conversation and Delete), Soul (saved when you leave the field;
  Use theirs / Keep mine when the file changed on disk) and Memory (add,
  edit and forget facts, with the 200-line / 24KB gauge). Each turn now
  carries the Mono's memory, sent only when its session lacks that
  version.
- The Overview beside a Mono's chat, open by default and resizable:
  Sessions, Documents, Habits, Changes (commit and push per project) and
  Activity, which shows a turn's work when its signature pill is clicked.
  It replaces the Details panel.
- Settings › Monos: turn Monos off, pin them to the icon rail, Reset Mono.
  ⌘I toggles the last Mono, and the Mono in view at quit opens at launch.
- Mascots bob and blink while idle, hop while working, and show a bulb
  when the Mono needs you. Status lines use MonoCode's wording.
- BenCode starts faster: the window shows 10–20% sooner (more with a long
  history), and the branch, changes and history are filled in about 45%
  sooner (under 400ms, where they took about 700ms). Threads, settings and
  the database are read while the window is being set up, git starts
  reading as the app is built and runs its commands side by side, and the
  menu bar is built after the first frame.
- Every git command BenCode runs is quicker: it runs the developer tools'
  git directly instead of going through macOS's `/usr/bin/git`, which
  looked it up again on every call.
- A project with a long history lists its threads sooner: their
  transcripts are read side by side.

## [0.1.13] - 2026-10-15

- A Mono in BenCode's window looks like MonoCode's: its own title bar
  (the mascot moving with its status, Overview and settings buttons), a
  greeting centred in the chat, day pills and the Mono's signature pill
  in the transcript, reactions as a badge on your message, and
  MonoCode's composer, with the emoji picker, the plan's usage, the
  model and its settings, and the context ring. A usage limit offers
  another model or account, or resuming at reset.
- The floating chat follows MonoCode more closely: it opens at the top
  right of the screen under the pointer, with rounded corners, message
  bubbles that fold long text, photos above the bubble, approvals in the
  turn, a rolling status ticker, and the inline composer (no emoji
  button). A message that could not be sent keeps Retry.
- In the floating chat, a settled turn's Copy and Show activity buttons
  were dimmed under the bottom fade. They now sit clear of it.
- Claude: a background subagent that finished while Claude was still
  working no longer lets the turn end before Claude reads its report.
  The turn waits for the wake-up its notification brings.

## [0.1.12] - 2026-10-14

- A Mono's floating chat matches MonoCode: turn work rides on the identity
  line as a live ticker ("Reading file…", "Waiting for approval…") with its
  prose staying in the work until it settles, Copy and the finish time on hover,
  in-place questions, earlier turns ten at a time on reaching the top,
  pending and held messages ("Not sent" · Resume), day separators, "Try again"
  on usage limits, and a draft per Mono.
- Faster session lists, git polling and search: an index on `sessions` so the
  lists stop reading every transcript to reach late columns; the git state
  fingerprint skips `git diff --shortstat` when there are no unstaged changes;
  and Universal Search matches in place without allocating memory on every
  keystroke.
- Antigravity: tool steps are shown with their parameters and output, failed
  turns report the CLI's reason, and the context meter reads the last model
  call's usage rather than the sum of every step.

## [0.1.11] - 2026-10-14

- Claude's subagents and background commands: the turn stays open until
  they finish and Claude reports back. Each subagent shows as a row with
  its name, model and steps, and opens onto what it did.
- A terminal shown again after a restart looks as it did. Its output was
  replayed at the wrong width, so the prompt landed far to the right and
  broken copies of it piled up with every restart. Takes effect once the
  terminals left open by an earlier version have ended (⌘Q).

## [0.1.10] - 2026-10-14

- Closing a Mono's floating chat no longer quits BenCode.
- A thread opened from an automation's run history keeps its tab: the run
  works in a worktree of its own, and its tab left the title bar as soon
  as another tab was picked. Opening a thread now shows the worktree it
  runs in.
- A tab dragged onto a pane always lands beside it. Dropped on a new,
  empty thread, it took that thread's place, so dragging one new thread
  onto another seemed to do nothing.

## [0.1.9] - 2026-10-12

- Much less CPU while agents work: the busy marks (the rail's mascots,
  shimmer and pulse, a running tool's spinner) no longer redraw the whole
  window on every frame of the display, only a dozen times a second, and
  smoothly where you watch a running thread.
- A reply with a long code block no longer slows the window down: its
  colours took some 20ms to work out for a 200-line block, again on every
  redraw; now well under a millisecond, and once.
- After a scroll, the fading scroll bar no longer keeps the window busy
  for the second it stays.
- While BenCode's window is out of sight (minimized, covered or on another
  Space), it stops asking git for changes and fetching, and catches up as
  soon as it shows.

## [0.1.8] - 2026-10-12

- A Mono's floating chat stays on screen when switching to other apps,
  and closing the main window leaves the floating chat open.
- A Mono's floating chat resizes from its edges and corners, and opens at
  the size you left it.
- Deleting a project from the rail deletes only the conversations in that
  folder. It also took those of every project inside it, so deleting the
  home folder, which a Mono's chat put on the rail, deleted them all.
- The home folder is no longer listed as a project because a Mono's
  conversation ran there.
- A Mono's floating chat takes far less work while agents run elsewhere:
  it redraws when its own conversation or the Monos beside it change, not
  with every update to BenCode's window.

## [0.1.7] - 2026-10-12

- Monos (experimental), as in MonoCode: agents of your own that live on the
  rail above the projects. Each has a name, a mascot and a colour, one long
  conversation that is not tied to a project, the projects you give it, and
  standing instructions it always keeps in mind (its Details panel). A
  Mono's chat also opens in a small window that floats above your other
  windows (the button in its header, or its menu on the rail), with every
  Mono one click away; attach files there with +, by dropping them or by
  pasting an image, and pick an emoji from the composer's own picker. A
  Mono may answer a "thanks" with just an emoji on your message. Memory,
  habits and the sessions a Mono starts are not here yet.
- Esc cancels the browser's element picker, after any menu or dialog that
  is open.

## [0.1.6] - 2026-10-11

- Right-click a commit in the Changes graph to undo the last commit (its
  changes stay staged and its message returns to the commit box), revert a
  commit, or copy its id or message. Undoing a commit that is already
  pushed asks first.
- Faster redraws: the window is drawn in about half the time while an agent
  streams or a list scrolls. The session list and long replies were laid
  out many times over on each frame; now once.
- Settings with the project rail closed: the pages have their margins
  again, keep to a readable width, and scroll.

## [0.1.5] - 2026-10-10

- Grok Build joins the providers: with xAI's `grok` installed and signed in
  (`grok login`), its models show in the picker's Grok Build tab, with their
  reasoning effort. Approvals, questions, image attachments, resuming a chat
  and `/compact` work as with the other agents. A message sent while Grok is
  working goes into the turn it is on, without stopping it, and its todo
  list shows as a Tasks card that fills in as it works.
- Sounds and notifications, as in MonoCode: short cues when a turn
  finishes, the Inbox has new activity or an update is available, and
  (turned on in Settings › General) macOS notifications when an agent
  finishes, needs your approval or asks a question while you are looking
  elsewhere, and when a reminder is due. Click one to open that chat. A
  project muted on the rail stays quiet.
- The notice at launch for a CLI behind its latest release covers Grok
  Build too.
- A browser beside the chat (the Browser button in the status bar, View ›
  Open Browser, or ⌘⇧O): back, forward,
  reload and an address bar that takes `localhost:3000` as readily as a
  site. A `localhost` link in a reply opens there. Pick an element on the
  page or take a screenshot, and it goes to the composer with its markup.
  While a browser tab is open, Claude Code, Codex, Grok Build and OpenCode
  can drive it themselves: open an address, read the page, click, type,
  run a script, read the console and take screenshots, in the page you
  see. An address nothing answers at says so instead of staying blank.
  Each tab zooms its page from the toolbar, or with ⌘+ ⌘− ⌘0 after a click
  in the page. Web Inspector docks inside the tab, and its button closes it
  again.
- An Edit menu (Cut, Copy, Paste, Select All), which is also what makes
  those keys work inside a browser page.
- Reviews colour their code: keywords, strings, numbers and comments, in
  working-tree changes, commits and a chat's changes.
- Reviews side by side: the button at the top right of a review puts the old
  file beside the new one, a removed line next to the line that replaced
  it. The choice is kept. A pane too narrow for two columns shows the
  review unified until it is widened.

## [0.1.4] - 2026-10-09

- Chats cut off by a quit, an update's restart or a crash can carry on: the
  next launch lists them and resumes the ones you pick, asking each agent to
  check its last step first. Settings › General can resume them without
  asking.
- Terminals survive an update's restart or a crash: their shells keep
  running in a small host process, and the dock shows them again with their
  recent output. ⌘Q still ends them.
- When Claude Code, Codex or OpenCode is behind its latest release, a notice
  at launch offers to update it; the model picker then lists the new
  version's models. For Codex that is the copy BenCode runs; one that came
  with the ChatGPT or Codex app is left to that app to update.
- Opening or closing work while an agent runs no longer flashes: a step
  fades in once, as it lands, and a reply that comes back into view is shown
  as it stands rather than typed out again.
- Much less memory with screenshots in a thread: image attachments, note
  images and project logos are kept as small thumbnails rather than the
  full picture, and the image preview lets the full one go when it closes.
- Codex runs the newest copy installed. With an old CLI on PATH (say, from
  Volta) beside the one the ChatGPT or Codex app bundles, BenCode used the
  old one, which only listed models a ChatGPT account can no longer run.
  BenCode also finds Codex installed through Volta, Bun or `n`.
- A web address written bare in a reply or a note (`https://…`, `www.…`)
  is a link you can click, as one written in Markdown already was.
- Selecting text in a chat follows the pointer. The highlight used to lag
  behind a drag and often only appeared once the button was released; ⌘A
  and Esc on a selection show at once too.
- A file open beside the chat costs much less to draw: the editor's
  minimap is gone. It was redrawn in full on every streamed token, key and
  hover, which took longer the longer the file.

## [0.1.3] - 2026-10-09

- GitHub: each project can run as its own `gh` account (Settings ›
  Integrations). Automatic uses the active account, or another signed-in one
  when the active one cannot see the repository.
- Settings: every page redesigned as titled groups of cards, with the page
  shown in the title bar (`Settings / Appearance`).
- The context ring shows the window Claude Code reports (1M where the model
  has it) and what the context holds now, rather than the turn's summed
  usage.
- Clicking a menu or popover no longer also clicks the session or row
  underneath it.
- Opening or closing a turn's work no longer makes the chat jump.
- A new thread's branch chip shows its own project's branch after switching
  projects, and follows the checkout until the first prompt.

## [0.1.2] - 2026-10-08

- Downloads are now one disk image per architecture, `BenCode-arm64.dmg`
  (Apple Silicon) and `BenCode-x86_64.dmg` (Intel), each about half the size
  of the universal build. Installed copies update to the right one on their
  own.
- Terminals side by side: drag a terminal's tab onto an edge of another
  terminal to split the dock.
- Review: a file's long lines scroll sideways.
- More database work moved off the UI thread, so the window stays
  responsive.

## [0.1.1] - 2026-10-08

The first public build: a native macOS port of MonoCode.

### Agents and chat

- Run Claude Code, Codex, Antigravity (`agy`) and OpenCode over stdio, one
  turn per thread at a time, with a message queue, Stop, and tool permission
  prompts in the transcript.
- Composer with model, permission-mode and branch pickers, `@` file mentions,
  `/` skills and `/mcp`, attachments, handoff to another agent, and editing
  and resending the last prompt.
- Split chat panes, find in conversation (⌘F) and a prompt outline.
- Provider accounts: threads pinned to an account, and 5-hour, weekly and
  monthly usage in the footer.

### Around the chat

- Session review after every turn that edited files: Undo, Keep, or Review
  just that thread's changes.
- Files: Explorer, a native code editor with atomic saves and disk-change
  detection, Go to File (⌘P), opening in an external editor.
- Git: staged and unstaged changes, commit, fetch / pull / push, pull
  requests, the commit graph and worktrees.
- A terminal per project (⌘J).
- Inbox: GitHub issues and pull requests through `gh`, Nulab Backlog issues.
- Notes, Automations (scheduled prompts), search (⌘K) and reminders.

### App

- On first launch, a MonoCode install's threads, checkpoints and accounts are
  copied into BenCode's own data folder; MonoCode's files are only read.
- Logs go to `~/Library/Logs/BenCode` when BenCode is not started from a
  terminal (Help › Show Logs), panics included.
- The window's close button hides BenCode, as ⌘H does, so running agents
  keep going; the Dock icon brings the window back and ⌘Q quits.
- On macOS 26 and later the dark theme's window glass is Liquid Glass
  (`NSGlassEffectView`); earlier macOS keeps the blur.
- Updates: BenCode checks the latest GitHub Release at launch and from
  BenCode › Check for Updates… or Settings › About. "Update to X" on the
  rail downloads it, checks its signature, puts it in place and restarts;
  the next launch shows "Updated to X" and What's new.
