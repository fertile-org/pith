//! Claude Code CLI backend, launched through the connector run contract.

use super::{extract_json, schema_instruction, JsonRequest, Model, ModelError};
use coppice_connectors::{get, probe, version_token, LaunchSubst, CLAUDE_CODE};
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub struct ClaudeCode {
    binary: PathBuf,
    model: Option<String>,
    timeout: Duration,
    version: Option<String>,
}

struct Output {
    stdout: String,
    stderr: String,
    success: bool,
}

/// Run a command, feeding `input` on stdin (null stdin when `None`); kill it
/// when the deadline passes.
fn run(mut cmd: Command, input: Option<String>, timeout: Duration) -> Result<Output, ModelError> {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_retrying(&mut cmd)?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // A writer thread, so a child that stops reading cannot block the deadline.
        thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let mut out = child.stdout.take().expect("piped stdout");
    let mut err = child.stderr.take().expect("piped stderr");
    let out_t = thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_t = thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                // A grandchild may still hold the pipes, so the readers are not joined.
                let _ = child.kill();
                let _ = child.wait();
                return Err(ModelError::Timeout);
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(ModelError::Unavailable(format!("waiting for claude: {e}"))),
        }
    };
    Ok(Output {
        stdout: out_t.join().unwrap_or_default(),
        stderr: err_t.join().unwrap_or_default(),
        success: status.success(),
    })
}

/// A freshly written script can briefly report "text file busy" (ETXTBSY) while
/// another thread's fork still holds its write handle; retry for a moment.
fn spawn_retrying(cmd: &mut Command) -> Result<std::process::Child, ModelError> {
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            Ok(c) => return Ok(c),
            Err(e) if tries < 20 && e.raw_os_error() == Some(26) && cfg!(unix) => {
                tries += 1;
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(ModelError::Unavailable(format!("cannot start claude: {e}"))),
        }
    }
}

fn tail(s: &str) -> String {
    let t = s.trim();
    let skip = t.chars().count().saturating_sub(500);
    t.chars().skip(skip).collect()
}

impl ClaudeCode {
    pub fn new(model: Option<String>, timeout: Duration) -> Result<ClaudeCode, ModelError> {
        let current = std::env::var_os("PATH").unwrap_or_default();
        let path = match dirs::home_dir() {
            Some(home) => probe::augment_path(&home, &current),
            None => current,
        };
        let binary = probe::resolve_binary("claude", &path)
            .ok_or_else(|| ModelError::Unavailable("`claude` not found on PATH; install Claude Code".into()))?;
        Ok(ClaudeCode::with_binary(binary, model, timeout))
    }

    pub fn with_binary(binary: PathBuf, model: Option<String>, timeout: Duration) -> ClaudeCode {
        let mut cmd = Command::new(&binary);
        cmd.arg("--version");
        let version = run(cmd, None, Duration::from_secs(10))
            .ok()
            .filter(|o| o.success)
            .and_then(|o| version_token(&o.stdout).map(str::to_string));
        ClaudeCode { binary, model, timeout, version }
    }
}

impl Model for ClaudeCode {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        let cwd = tempfile::TempDir::new().map_err(|e| ModelError::Unavailable(format!("temp dir: {e}")))?;
        let contract = get(CLAUDE_CODE).expect("claude-code connector").run_contract;
        let worktree = cwd.path().to_string_lossy().to_string();
        let argv = contract.argv(&LaunchSubst {
            read_only: true,
            plan: false,
            worktree: &worktree,
            hostname: "",
            port: "",
            version: self.version.as_deref(),
        });
        let prompt = format!("{}\n\n{}\n\n{}", req.system, req.user, schema_instruction(req));
        let mut argv = argv;
        argv.extend(["--disallowedTools".to_string(), "Bash,Write,Edit".to_string()]);
        if let Some(m) = &self.model {
            argv.extend(["--model".to_string(), m.clone()]);
        }
        let mut cmd = Command::new(&self.binary);
        // The CLI litters its temp dir with plugin scaffolding on every call; point
        // it inside the per-call directory so it is removed with it.
        let scratch = cwd.path().join("tmp");
        std::fs::create_dir_all(&scratch).map_err(|e| ModelError::Unavailable(format!("temp dir: {e}")))?;
        cmd.args(&argv).current_dir(cwd.path()).env("TMPDIR", &scratch).env("TEMP", &scratch).env("TMP", &scratch);
        let out = run(cmd, Some(prompt), self.timeout)?;

        let mut result: Option<(String, bool)> = None;
        for line in out.stdout.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v["type"] == "result" {
                    let is_err = v["is_error"].as_bool().unwrap_or(false);
                    result = Some((v["result"].as_str().unwrap_or_default().to_string(), is_err));
                }
            }
        }
        match result {
            Some((text, false)) => extract_json(&text),
            Some((text, true)) => Err(ModelError::Unavailable(format!("claude reported an error: {}", tail(&text)))),
            None => Err(ModelError::Unavailable(format!(
                "claude produced no result (exit ok: {}): {}",
                out.success,
                tail(&out.stderr)
            ))),
        }
    }

    fn label(&self) -> String {
        match &self.version {
            Some(v) => format!("claude-code {v}"),
            None => "claude-code".into(),
        }
    }
}
