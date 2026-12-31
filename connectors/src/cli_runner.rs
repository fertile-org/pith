//! One-shot CLI launcher shared by every connector.
//!
//! Not copied from Coppice: its `cli_runner.rs` is async and tied to the server's
//! process tree, run registry and usage hooks. This is the sync helper Pith had in
//! `core/src/llm/claude_code.rs` (stdin writer thread, reader threads, deadline
//! kill, ETXTBSY retry), moved here and extended to put each CLI in its own
//! process group and kill the whole group, so grandchildren (MCP servers, shells)
//! do not outlive the call.

use crate::error::ConnectorError;
use crate::probe;
use std::cell::Cell;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Longest CLI stdout or stderr kept for one call. Extra bytes are discarded
/// after the process is stopped, so a runaway reply cannot grow without bound.
pub const MAX_CLI_OUTPUT_BYTES: usize = 128 * 1024;

thread_local! {
    static CALL_CANCEL: Cell<*const AtomicBool> = const { Cell::new(std::ptr::null()) };
}

struct CancelGuard;

impl Drop for CancelGuard {
    fn drop(&mut self) {
        CALL_CANCEL.with(|slot| slot.set(std::ptr::null()));
    }
}

/// Observe `cancel` on this thread until the returned guard drops.
pub fn arm_cancel(cancel: Option<&AtomicBool>) -> impl Drop {
    CALL_CANCEL.with(|slot| {
        slot.set(
            cancel
                .map(|flag| flag as *const AtomicBool)
                .unwrap_or(std::ptr::null()),
        );
    });
    CancelGuard
}

fn cancelled() -> bool {
    CALL_CANCEL.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            return false;
        }
        // SAFETY: `arm_cancel` stores a live borrow for the current call and
        // clears it before that borrow ends. Only this thread reads the pointer.
        unsafe { (*ptr).load(Ordering::Relaxed) }
    })
}

fn read_capped(mut reader: impl Read, cap: usize) -> (String, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut oversized = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < cap {
                    let take = n.min(cap - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        oversized = true;
                    }
                } else {
                    oversized = true;
                }
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&buf).into_owned(), oversized)
}

pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

/// The `PATH` a CLI should run with: the caller's, plus the usual install dirs
/// (a GUI app starts with a thin `PATH`, and node-based CLIs need `node` on it).
pub fn cli_path() -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    match dirs_home() {
        Some(home) => probe::augment_path(&home, &current),
        None => current,
    }
}

pub fn dirs_home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
}

/// Makes `cmd` an agent CLI launch: scrubbed env, `PATH` augmented, own
/// process group, and `PWD` matching the working directory.
pub fn prepare(cmd: &mut Command, cwd: &Path) {
    crate::env_hygiene::scrub(cmd);
    crate::env_hygiene::work_in(cmd, cwd);
    cmd.env("PATH", cli_path());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

/// Kills the process group `pid` leads. Only meaningful for a child started
/// through [`prepare`], which makes it a group leader.
pub fn kill_group(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: plain syscall. A negative pid addresses the process group.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Catalog dumps (Codex `debug models` is ~1 MiB of JSON) are larger than a
/// model reply. Listing uses this cap; ask/filing stays on [`MAX_CLI_OUTPUT_BYTES`].
pub const MAX_MODEL_LIST_BYTES: usize = 16 * 1024 * 1024;

/// Runs a prepared command, feeding `input` on stdin (null stdin when `None`);
/// kills the process group when the deadline passes.
pub fn run(
    cmd: Command,
    input: Option<String>,
    timeout: Duration,
    name: &str,
) -> Result<Output, ConnectorError> {
    run_limited(cmd, input, timeout, name, MAX_CLI_OUTPUT_BYTES)
}

/// Same as [`run`], with a caller-chosen stdout/stderr cap.
pub fn run_limited(
    mut cmd: Command,
    input: Option<String>,
    timeout: Duration,
    name: &str,
    cap: usize,
) -> Result<Output, ConnectorError> {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = spawn_retrying(&mut cmd, name)?;
    let pid = child.id();
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // A writer thread, so a child that stops reading cannot block the deadline.
        thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let mut out = child.stdout.take().expect("piped stdout");
    let mut err = child.stderr.take().expect("piped stderr");
    let out_t = thread::spawn(move || read_capped(&mut out, cap));
    let err_t = thread::spawn(move || read_capped(&mut err, cap));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if cancelled() => {
                stop(&mut child, pid);
                return Err(ConnectorError::Cancelled);
            }
            Ok(None) if Instant::now() >= deadline => {
                // A grandchild in another session may still hold the pipes, so
                // the readers are not joined.
                stop(&mut child, pid);
                return Err(ConnectorError::Timeout);
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                return Err(ConnectorError::Unavailable(format!(
                    "waiting for {name}: {e}"
                )))
            }
        }
    };
    // The CLI is done; anything it left running in its group goes too.
    kill_group(pid);
    let (stdout, stdout_over) = out_t.join().unwrap_or_default();
    let (stderr, _) = err_t.join().unwrap_or_default();
    if stdout_over {
        return Err(ConnectorError::BadOutput(format!(
            "{name} reply exceeds {cap} bytes"
        )));
    }
    Ok(Output {
        stdout,
        stderr,
        success: status.success(),
    })
}

fn stop(child: &mut Child, pid: u32) {
    kill_group(pid);
    let _ = child.kill();
    let _ = child.wait();
}

/// A freshly written script can briefly report "text file busy" (ETXTBSY) while
/// another thread's fork still holds its write handle; retry for a moment.
fn spawn_retrying(cmd: &mut Command, name: &str) -> Result<Child, ConnectorError> {
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            Ok(c) => return Ok(c),
            Err(e) if tries < 20 && e.raw_os_error() == Some(26) && cfg!(unix) => {
                tries += 1;
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                return Err(ConnectorError::Unavailable(format!(
                    "cannot start {name}: {e}"
                )))
            }
        }
    }
}

/// The last ~500 characters, for error messages.
pub fn tail(s: &str) -> String {
    let t = s.trim();
    let skip = t.chars().count().saturating_sub(500);
    t.chars().skip(skip).collect()
}

/// What every argv/stdin CLI connector needs for one read-only ask.
pub struct CliSpec<'a> {
    pub binary: &'a Path,
    /// Detected `--version` token; `None` omits version-gated flags.
    pub version: Option<&'a str>,
    pub model: Option<&'a str>,
    /// A fresh scratch directory. The CLI runs in it and it is removed by the caller.
    pub scratch: &'a Path,
    pub prompt: &'a str,
    pub timeout: Duration,
}

/// Longest prompt passed as one argv token. Linux caps a single argument at
/// 128 KiB (`MAX_ARG_STRLEN`); stay under it.
pub const MAX_ARGV_PROMPT_BYTES: usize = 100_000;

pub fn check_argv_prompt(name: &str, prompt: &str) -> Result<(), ConnectorError> {
    if prompt.len() > MAX_ARGV_PROMPT_BYTES {
        return Err(ConnectorError::Unavailable(format!(
            "The prompt is too large for {name}'s command line ({} bytes, limit {MAX_ARGV_PROMPT_BYTES}). Use a connector that takes the prompt on stdin (Claude Code, Codex) or ACP.",
            prompt.len()
        )));
    }
    Ok(())
}
