# Frame and UX audit

## Reproduce on macOS

Run from the repository root. Each case uses a new temporary home and working directory. The Markdown case creates a table in memory. The transcript case creates a thread in the temporary profile. Neither needs a project, a copy of the user's database, or a live agent.

```sh
cargo build --locked --bin bencode
python3 - <<'PY'
import os
import subprocess
import tempfile
from pathlib import Path

binary = Path("target/debug/bencode").resolve()
for case in ("markdown", "transcript"):
    with tempfile.TemporaryDirectory(prefix="bencode-bench-") as home:
        env = dict(os.environ, HOME=home, CFFIXED_USER_HOME=home,
                   BENCODE_FRAME_BENCH="120", BENCODE_FRAME_BENCH_CASE=case,
                   BENCODE_STARTUP_TRACE="1")
        subprocess.run([binary], cwd=home, env=env, check=True)
PY
```

Check that both Markdown rows and all three transcript flings appear in the output. The app logs benchmark errors before quitting. The general benchmark without a case filter also opens a file and commit from the build checkout and starts a terminal.

## What the timings cover

The hidden GPUI window is 1600 × 1000. Scroll timings include dispatch of a pointer scroll event and a CPU draw. Resize timings include updating the split ratio and drawing the window. GPU presentation, physical input latency, and pointer drag handling are outside these measurements. Compare the same build profile and machine under similar load. The 8.3 ms count is a reference for 120 Hz displays.

- **Markdown** uses 1,765 source lines, 11 columns, Japanese text, inline code, and HTML wrappers. The case checks the row count, scroll movement, and viewport width change. The first parse occurs before the timed frames.
- **Transcript** uses 2,000 alternating user and assistant blocks. Find must return 1,000 hits. Redraws use a settled query. Three flings exercise newly visible and previously drawn rows with Find closed.

## UX findings

- A same-length edit could leave conversation Find results stale. The cache now compares block identities and searches from the first changed block. Checking an unchanged thread still takes one pointer comparison per block.
- Markdown table cells now interpret line breaks and omit layout wrappers in Preview. Code spans and chat preserve literal markup. CSS is never evaluated.
- Wide tables still need horizontal navigation. At the initial 651 px pane width, 11 columns at the 64 px minimum already require 704 px before padding. A follow-up should keep the header and visible rows aligned while scrolling horizontally and allow the last column to be reached with the keyboard.
- The diff viewer already uses a GPUI list. The file tree, inbox and commit graph draw a window of visible rows. The file tree falls back to all rows while an error with unknown height is shown. Profile that path with a large expanded tree before changing its layout.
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
