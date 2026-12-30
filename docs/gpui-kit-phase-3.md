# GPUI Kit 1.0 in BenCode

The empty Inbox shows Skeleton and a shimmering label on MarkLayer throughout loading
so `Region::Surface` stays cached. With reduced motion, it shows only the static
loading label. Existing rows stay visible on refresh.

Agent status, subagent names and floating chat use `src/ui/shimmer.rs` with a
synchronized 1.8-second sweep. Sidebar cards and rail labels use a 3.5-second
cycle. BenCode's clock steps both: Kit's ShimmerText draws every display frame
for as long as an agent runs. Cached regions
measure the static label and paint the animation on MarkLayer. Floating chat
paints it inline. Reduced motion keeps the same text without the sweep.

Run the isolated benchmark in [performance.md](performance.md) with
`BENCODE_FRAME_BENCH_CASE=shimmer` to measure a running thread. It checks
that a busy label reached the layer before timing draws.

Both copy actions share one in-app Notification ID. Load errors stay inline
as Alerts so a toast timeout cannot hide a failure. Expanded CI jobs keep
BenCode's glass step rows and use Kit's BarChart to compare steps with usable
timestamps in execution order, including zero durations. It needs two
measurements and at least one positive value. Hover a bar for the step name and
seconds.

## Larger components

| Kit component | Decision | What to verify before replacing the current view |
| --- | --- | --- |
| Command | [Phase 4](gpui-kit-phase-4.md) uses Command for results from `src/app/command_catalog.rs`. | Preserve action dispatch, key hints, ranking and focus restoration. Keep path ranking and line suffixes in `src/ui/quick_open.rs` separate. |
| Tree | Keep the Explorer for now. TreeState owns expansion and selection. | Test lazy folder loads during inline rename, Git tints, multi-selection and Finder drops against `src/ui/file_tree`. Measure a large expanded tree. |
| Diff | Try DiffState with a saved read-only patch first. | Compare sticky file headers, folded context, selection and switching between paired and unified rows against `src/ui/diff_viewer.rs` on a large multi-file review. |
| Dock | Defer replacing the workspace layout. DockArea brings its own persisted layout and drag handling. | Round-trip existing LayoutNode trees, pane IDs and split ratios. Test edge drops, keyboard focus and reopening a workspace before changing persistence. |
