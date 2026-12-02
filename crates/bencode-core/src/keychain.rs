//! The macOS `security` tool, which every Keychain read and write goes
//! through (Claude's usage token, Antigravity's sign-in). Blocking, for up
//! to five seconds: call it on a background executor.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT: u64 = 256 * 1024;

/// What `security` printed, and whether it succeeded.
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `security args…`. Fails when it cannot start or outlives the
/// timeout (a locked Keychain waiting on a prompt).
pub fn run(args: &[&str]) -> Result<Output, String> {
    run_with_input(args, None)
}

/// A pipe's text, or `None` when it ran past `MAX_OUTPUT` (never half an
/// answer: a cut token or JSON would read as a different one).
type Reader = std::thread::JoinHandle<Option<String>>;

fn spawn_reader(pipe: Option<impl Read + Send + 'static>, label: &'static str) -> Option<Reader> {
    let mut pipe = pipe?;
    Some(std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Err(err) = pipe.by_ref().take(MAX_OUTPUT + 1).read_to_end(&mut buf) {
            log::debug!("keychain {label}: {err}");
        }
        // Drain any remaining bytes so the child never stalls on a full pipe.
        if let Err(err) = std::io::copy(&mut pipe, &mut std::io::sink()) {
            log::debug!("keychain {label} drain: {err}");
        }
        (buf.len() as u64 <= MAX_OUTPUT).then(|| String::from_utf8_lossy(&buf).into_owned())
    }))
}

fn finish_reader(handle: Option<Reader>, label: &'static str) -> Result<String, String> {
    let Some(handle) = handle else {
        return Ok(String::new());
    };
    match handle.join() {
        Ok(Some(text)) => Ok(text),
        Ok(None) => Err(format!("security's {label} ran past {MAX_OUTPUT} bytes")),
        Err(_) => {
            log::debug!("keychain {label} reader panicked");
            Ok(String::new())
        }
    }
}

fn reap_child(child: &mut std::process::Child) {
    if let Err(err) = child.kill() {
        log::debug!("security already exited: {err}");
    }
    if let Err(err) = child.wait() {
        log::debug!("security wait: {err}");
    }
}

/// Runs `security` with `input` on its stdin: `security -i` reads its
/// commands there, so a secret it writes never shows on an argv.
pub fn run_with_input(args: &[&str], input: Option<&str>) -> Result<Output, String> {
    run_command_with_input("security", args, input, TIMEOUT)
}

fn run_command_with_input(
    program: &str,
    args: &[&str],
    input: Option<&str>,
    timeout: Duration,
) -> Result<Output, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    let stdout_reader = spawn_reader(child.stdout.take(), "stdout");
    let stderr_reader = spawn_reader(child.stderr.take(), "stderr");
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take())
        && let Err(err) = stdin.write_all(input.as_bytes())
    {
        drop(stdin);
        reap_child(&mut child);
        let _ = finish_reader(stdout_reader, "stdout");
        let _ = finish_reader(stderr_reader, "stderr");
        return Err(format!("could not write to security: {err}"));
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = finish_reader(stdout_reader, "stdout");
                let stderr = finish_reader(stderr_reader, "stderr");
                let (stdout, stderr) = (stdout?, stderr?);
                return Ok(Output {
                    ok: status.success(),
                    stdout: stdout.trim().to_string(),
                    stderr: stderr.trim().to_string(),
                });
            }
            Ok(None) if started.elapsed() > timeout => {
                reap_child(&mut child);
                let _ = finish_reader(stdout_reader, "stdout");
                let _ = finish_reader(stderr_reader, "stderr");
                return Err("the Keychain did not answer".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(err) => {
                reap_child(&mut child);
                let _ = finish_reader(stdout_reader, "stdout");
                let _ = finish_reader(stderr_reader, "stderr");
                return Err(err.to_string());
            }
        }
    }
}

/// `security`'s answer for an item that does not exist.
pub fn not_found(output: &Output) -> bool {
    output.stderr.contains("could not be found")
}

/// Claude Code's Keychain item for the sign-in: `config_dir` is an account
/// profile's directory, `None` the default one. Claude Code hashes the exact
/// config dir string (NFC-normalized; BenCode's profile paths are ASCII
/// under an ASCII home, where that changes nothing) and suffixes the first
/// eight hex characters.
pub fn claude_service(config_dir: Option<&std::path::Path>) -> String {
    use sha2::{Digest, Sha256};
    const SERVICE: &str = "Claude Code-credentials";
    let Some(config_dir) = config_dir else {
        return SERVICE.into();
    };
    let digest = Sha256::digest(config_dir.to_string_lossy().as_bytes());
    let suffix: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{SERVICE}-{suffix}")
}

/// Deletes the Claude sign-in an account profile keeps in the Keychain
/// (MonoCode `delete_claude_keychain_credentials`); one already gone is
/// fine. Elsewhere it is `.credentials.json`, which goes with the
/// directory. Blocking.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn delete_claude_credentials(config_dir: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let service = claude_service(Some(config_dir));
        let failed = |detail: String| {
            format!("Could not remove the Claude credentials from Keychain ({service}): {detail}")
        };
        let output = run(&["delete-generic-password", "-s", service.as_str()]).map_err(failed)?;
        if !(output.ok || not_found(&output)) {
            return Err(failed(output.stderr));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn large_output_drains_without_deadlock_and_timeouts_reap() {
        // Output > 64 KiB (larger than macOS pipe buffer) must drain cleanly.
        let out = run_command_with_input(
            "sh",
            &[
                "-c",
                "dd if=/dev/zero bs=1024 count=128 2>/dev/null | tr '\\0' 'x'",
            ],
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.ok);
        assert_eq!(out.stdout.len(), 128 * 1024);

        // Past the limit is an error, never a cut answer.
        let over = run_command_with_input(
            "sh",
            &[
                "-c",
                "dd if=/dev/zero bs=1024 count=300 2>/dev/null | tr '\\0' 'x'",
            ],
            None,
            Duration::from_secs(5),
        );
        assert!(over.is_err());

        // Broken stdin pipe when child exits before reading must fail cleanly and reap child.
        let big_input = "a".repeat(512 * 1024);
        let err = run_command_with_input("true", &[], Some(&big_input), Duration::from_secs(2));
        assert!(err.is_err());
    }
}
