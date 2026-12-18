# Frame and UX audit

## Reproduce on macOS

Run from the repository root. Each case uses a new temporary home and working directory. The Markdown case creates a table in memory. The transcript case creates a thread in the temporary profile. The Explorer case seeds the tree and project search results in memory. These cases run without a project, a copy of the user's database, or a live agent.

```sh
cargo build --locked --bin bencode
python3 - <<'PY'
import os
import subprocess
import tempfile
from pathlib import Path

binary = Path("target/debug/bencode").resolve()
for case in ("commands", "shimmer", "markdown", "transcript", "explorer", "explorer-edit"):
    with tempfile.TemporaryDirectory(prefix="bencode-bench-") as home:
        env = dict(os.environ, HOME=home, CFFIXED_USER_HOME=home,
                   BENCODE_FRAME_BENCH="120", BENCODE_FRAME_BENCH_CASE=case,
                   BENCODE_STARTUP_TRACE="1")
        subprocess.run([binary], cwd=home, env=env, check=True)
PY
```

Check the output for command navigation, the running thread, both Markdown rows, all three transcript flings, both Explorer cases and Project search. The app logs benchmark errors before quitting. The general benchmark without a case filter also opens a file and commit from the build checkout and starts a terminal.

## What the timings cover

The hidden GPUI window is 1600 × 1000. Scroll timings include dispatch of a pointer scroll event and a CPU draw. Resize timings include updating the split ratio and drawing the window. GPU presentation, physical input latency, and pointer drag handling are outside these measurements. Compare the same build profile and machine under similar load. The 8.3 ms count is a reference for 120 Hz displays.

- **Commands** opens the catalog in an empty workspace and moves the highlighted command down once per draw. The case checks that selection moves. It never dispatches a command.
- **Shimmer** stages a running thread and verifies that a label reached the animation layer before timing draws.
- **Markdown** uses 1,765 source lines, 11 columns, Japanese text, inline code, and HTML wrappers. The case checks the row count, scroll movement, and viewport width change. The first parse occurs before the timed frames.
- **Transcript** uses 2,000 alternating user and assistant blocks. Find must return 1,000 hits. Redraws use a settled query. Three flings exercise newly visible and previously drawn rows with Find closed.
- **Explorer** scrolls a flat directory of 20,000 files and then 500 matches grouped under 167 paths. Each case checks for a laid-out viewport and actual scroll movement. Timings cover steady scrolling after the initial layout. Directory enumeration, text search and index construction happen outside the timed frames.
- **Explorer edit** uses 1,500 synthetic files, a rename on the first file and a wrapping operation error. Scrolling moves the editor outside the viewport.

## UX findings

- A same-length edit could leave conversation Find results stale. The cache now compares block identities and searches from the first changed block. Checking an unchanged thread still takes one pointer comparison per block.
- Markdown table cells now interpret line breaks and omit layout wrappers in Preview. Code spans and chat preserve literal markup. CSS is never evaluated.
- Wide tables still need horizontal navigation. At the initial 651 px pane width, 11 columns at the 64 px minimum already require 704 px before padding. A follow-up should keep the header and visible rows aligned while scrolling horizontally and allow the last column to be reached with the keyboard.
- The diff viewer already uses a GPUI list. The file tree, inbox and commit graph draw a window of visible rows.
- Quick Open already includes recent files. Double-clicking a split divider equalizes adjacent panes. The Markdown Preview toolbar has no dedicated Find action. A focused Preview search should preserve the conversation's query and restore focus on Escape.

## Local sample on 2026-12-14

One macOS development build run using the commands above. All measurements are in milliseconds. Across 12,348 timed draws, none exceeded the 8.3 ms budget. This sample does not establish a speedup over an earlier build.

| Case | Frames | Median | p95 | Max |
| --- | ---: | ---: | ---: | ---: |
| Markdown scroll | 120 | 1.12 | 3.00 | 4.55 |
| Markdown resize | 120 | 1.50 | 2.17 | 3.69 |
| Chat redraw | 120 | 1.43 | 2.06 | 2.82 |
| Chat redraw with Find | 120 | 1.67 | 3.27 | 7.96 |
| Scroll to first message | 3,956 | 1.54 | 1.66 | 8.00 |
| Scroll to last message | 3,956 | 1.53 | 1.62 | 1.98 |
| Scroll to first message again | 3,956 | 1.57 | 1.72 | 2.85 |

Startup traces reached the first frame in 532 ms and 98 ms respectively, before either fixture was created. Two launches with this much variation are insufficient to assess startup regressions. Further coverage should include large diffs, multiple live agents, memory after closing many tabs, and repeated launches under controlled conditions.

## Explorer comparison on 2026-12-15

On macOS, three runs per development build used fresh temporary profiles. The order was before, after, after, before, before, after. Each cell is the median of three per-run statistics. Each run scrolled each pane for 120 frames.

| Pane | Median before | Median after | p95 before | p95 after |
| --- | ---: | ---: | ---: | ---: |
| Explorer, 20,000 files | 0.88 ms | 0.71 ms | 0.99 ms | 0.85 ms |
| Project search, 500 matches | 0.85 ms | 0.84 ms | 0.98 ms | 0.99 ms |

Median scroll frame time in Explorer fell by about 19%. Project search timings were effectively unchanged. All 1,440 draws stayed below 8.3 ms. The tree reuses its flattened rows until the listing, expansion, visibility or edit state changes. Project search builds its groups once per result set. Both panes locate visible rows by binary search over cumulative heights.

For process-level measurements, prefix the binary with `/usr/bin/time -l` in the reproduction script. Median user plus system CPU time was 0.73 s before and 0.58 s after. Median peak RSS was 121.9 MiB before and 112.2 MiB after. First-frame medians were 185 ms and 156 ms. These whole-process measurements include startup, varied between launches and overlapped with other builds. Use them as diagnostics only. The scroll comparison covers the normal view.

## Explorer inline editing on 2026-12-15

For `explorer-edit`, set `BENCODE_FRAME_BENCH` to `40` in the script above. Three alternating pairs of development builds used fresh temporary profiles. The table gives the median of the three per-run statistics and the total count over budget.

| 1,500 files with rename and wrapping error | Median | p95 | Frames over 8.3 ms |
| --- | ---: | ---: | ---: |
| All rows mounted | 16.35 ms | 17.59 ms | 120/120 |
| Visible rows plus mounted editor | 0.79 ms | 1.23 ms | 0/120 |

A separate 120-frame check of the normal Explorer recorded 0.69 ms median and 0.81 ms p95 for 20,000 files. Project search recorded 0.87 ms median and 0.98 ms p95 for 500 matches. Both remained below budget. Other UI work and compilation overlapped these measurements. First-frame timings varied widely and do not establish a startup improvement. These results cover scrolling only.

### Sibling-name validation follow-up

Three additional alternating pairs of 40-frame `explorer-edit` runs compared the virtualized editor before and after the validation change. Median frame time across runs went from 0.82 to 0.77 ms and median p95 from 1.19 to 1.15 ms. Neither build exceeded 8.3 ms in 120 frames. The ranges overlap, and the synthetic editor starts empty, so this is a scrolling regression check.

A separate optimized Rust microbenchmark used 20,000 synthetic module names and cycled through a new name, a case-insensitive collision, the current name and a nested path. Two runs averaged 696–818 µs per validation with sibling cloning and scanning (400 calls per run), and 119–128 ns with a warm lowercase index (40,000 calls per run). Building the index took 0.74–1.72 ms once per listing and edit. These timings exclude UI work.
