# AGENTS.md — BenCode

Native Rust + GPUI control plane for coding-agent CLIs (`bencode`, `bencode-core`, `bencode-host`, `bencode-ui`).

## Principles

1. Native and fast (GPUI-drawn; measure launch/frame impact for hot-path changes).
2. Many agents, one person.
3. Keyboard-first (`src/app/commands.rs` + `src/app/command_catalog.rs`).
4. Harness-neutral.
5. Local-first, no token cost of its own.

## Verify

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
# Windows, from a Mac (rustup target add x86_64-pc-windows-gnu; brew install mingw-w64):
cargo clippy --target x86_64-pc-windows-gnu --all-targets --locked -- -D warnings
```

OS-specific code goes through `bencode_core::platform` (processes, private files, symlinks, `canonicalize`); `clippy.toml` bans `Command::new` for it.

Tests never touch the user's real DB or repos (`cargo run` opens real user data). Executable architectural rules live in `clippy.toml` and `tests/repo_invariants.rs`.
