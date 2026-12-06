//! `bencode-host`: BenCode on another machine (MonoCode Host, `host/` in
//! MonoCode, which is Node; this is Rust and shares BenCode's harnesses).
//! The app reaches it over SSH, `ssh <machine> bencode-host connect`, and
//! the connection's stdio carries `bencode_core::remote::protocol`.
//!
//! `connect` relays to the daemon, one per account (`daemon.lock`), over a
//! Unix socket in `~/.bencode-host`, and starts it when none answers. The
//! daemon runs the agents and keeps each run's events on disk, so a turn
//! goes on when SSH drops or the app quits, and the app picks it up again.

//!
//! The daemon's socket, locks and sessions are Unix's; a Windows machine
//! is reached from the app, not served as a host, so there the binary only
//! says so.

#[cfg(unix)]
mod daemon;
#[cfg(unix)]
mod dirs;
#[cfg(unix)]
mod ops;
#[cfg(unix)]
mod proxy;
#[cfg(unix)]
mod runs;
#[cfg(unix)]
mod session;

use std::process::ExitCode;

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!(
        "bencode-host runs on Linux and macOS; install it on the machine BenCode connects to"
    );
    ExitCode::FAILURE
}

#[cfg(unix)]
const USAGE: &str = "usage: bencode-host <connect | daemon | status | stop | --version>";

#[cfg(unix)]
fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let code = match args.next().as_deref() {
        Some("--version" | "-V" | "version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("connect") => proxy::run(),
        Some("daemon") => daemon::run(),
        Some("status") => proxy::status(),
        Some("stop") => proxy::stop(),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    ExitCode::from(code)
}
