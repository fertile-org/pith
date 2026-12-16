//! Replays recorded connector output through a fake CLI and checks the launch.
//!
//! Fixtures under `tests/fixtures/` are Coppice's recordings (copied from
//! coppice `fixtures/` @1f2dc7e0). The fake CLI answers `--version`, records its
//! argv, env, cwd and stdin, and then prints the fixture.
//!
//! Coppice has no recording for copilot, qwen-code or kimi. Those get argv/env
//! tests from `AcpCliSpec` and one replay through the shared ACP path using the
//! Grok recording; no wire format is invented for them.
#![cfg(unix)]

use coppice_connectors::{ConnectorError, ConnectorModel};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(rel)
}

/// A directory with one fake CLI and the files it records.
struct Fake {
    dir: tempfile::TempDir,
    bin: PathBuf,
}

impl Fake {
    fn new(version_line: &str, body: &str) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-cli");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version_line}'; exit 0; fi\n\
             REC='{rec}'\nprintf '%s\\n' \"$@\" > \"$REC/argv\"\npwd > \"$REC/cwd\"\nenv > \"$REC/env\"\n{body}\n",
            rec = dir.path().display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fake { dir, bin }
    }

    /// Prints a fixture after recording stdin (for CLIs that take the prompt there).
    fn replay(version_line: &str, fixture_path: &Path, reads_stdin: bool) -> Fake {
        let stdin = if reads_stdin { "cat > \"$REC/stdin\"\n" } else { "" };
        Fake::new(version_line, &format!("{stdin}cat '{}'", fixture_path.display()))
    }

    fn rec(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    fn argv(&self) -> Vec<String> {
        self.rec("argv").lines().map(str::to_string).collect()
    }

    fn env(&self, key: &str) -> Option<String> {
        let prefix = format!("{key}=");
        self.rec("env").lines().find_map(|l| l.strip_prefix(&prefix).map(str::to_string))
    }

    fn model(&self, id: &str, model: Option<&str>) -> ConnectorModel {
        ConnectorModel::with_binary(id, self.bin.clone(), model.map(str::to_string), TIMEOUT).unwrap()
    }
}

fn json(text: &str) -> Value {
    let a = text.find('{').unwrap_or_else(|| panic!("no JSON in {text:?}"));
    let b = text.rfind('}').unwrap();
    serde_json::from_str(&text[a..=b]).unwrap_or_else(|e| panic!("{e}: {text:?}"))
}

fn has_pair(argv: &[String], a: &str, b: &str) -> bool {
    argv.windows(2).any(|w| w[0] == a && w[1] == b)
}

fn assert_scratch_gone(fake: &Fake) {
    let cwd = PathBuf::from(fake.rec("cwd").trim());
    assert!(!cwd.as_os_str().is_empty());
    assert!(!cwd.exists(), "scratch dir left behind: {cwd:?}");
}

// ---- CLI JSON connectors -------------------------------------------------

#[test]
fn claude_code_replays_every_fixture() {
    for (name, status) in [("done", "done"), ("blocked", "blocked"), ("agentic", "done")] {
        let fake = Fake::replay("2.1.300 (Claude Code)", &fixture(&format!("claude-code/{name}.jsonl")), true);
        let text = fake.model("claude-code", Some("sonnet")).complete("the prompt").unwrap();
        assert_eq!(json(&text)["status"], status, "{name}");
        let argv = fake.argv();
        assert!(has_pair(&argv, "--permission-mode", "dontAsk"), "{argv:?}");
        assert!(has_pair(&argv, "--disallowedTools", "Bash,Write,Edit"), "{argv:?}");
        assert!(has_pair(&argv, "--model", "sonnet"));
        assert_eq!(fake.rec("stdin"), "the prompt");
        assert_scratch_gone(&fake);
    }
}

#[test]
fn claude_code_prompt_goes_over_stdin_not_argv() {
    let fake = Fake::new(
        "9.9.9 (Claude Code)",
        "cat > \"$REC/stdin\"\necho '{\"type\":\"result\",\"result\":\"{\\\"ok\\\":true}\",\"is_error\":false}'",
    );
    // 300 KB prompt: far past the 128 KiB single-argument cap.
    let big = format!("SYSTEM-MARK{}", "x".repeat(300_000));
    let text = fake.model("claude-code", None).complete(&big).unwrap();
    assert_eq!(json(&text), serde_json::json!({"ok": true}));
    let got = fake.rec("stdin");
    assert!(got.contains("SYSTEM-MARK") && got.len() > 300_000, "{}", got.len());
    let argv = fake.rec("argv");
    assert!(argv.lines().any(|l| l == "-p"), "{argv}");
    assert!(!argv.contains("SYSTEM-MARK") && !argv.contains("xxxx"), "prompt leaked into argv");
}

#[test]
fn claude_code_child_scratch_files_do_not_outlive_the_call() {
    let fake = Fake::new(
        "9.9.9 (Claude Code)",
        "printf '%s' \"$TMPDIR\" > \"$REC/tmpdir\"\nmkdir -p \"$TMPDIR/scratch-from-child\"\ncat > /dev/null\n\
         echo '{\"type\":\"result\",\"result\":\"{}\",\"is_error\":false}'",
    );
    fake.model("claude-code", None).complete("p").unwrap();
    let tmp = PathBuf::from(fake.rec("tmpdir"));
    assert!(!tmp.as_os_str().is_empty() && tmp != std::env::temp_dir(), "{tmp:?}");
    assert!(!tmp.exists(), "child scratch dir left behind: {tmp:?}");
}

#[test]
fn claude_code_errors_are_unavailable_and_a_slow_cli_times_out() {
    let fail = Fake::new("9.9.9", "echo boom >&2\nexit 1");
    match fail.model("claude-code", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("boom"), "{msg}"),
        other => panic!("{other:?}"),
    }
    let logged_out = Fake::new("9.9.9", "echo '{\"type\":\"result\",\"result\":\"Not logged in\",\"is_error\":true}'");
    assert!(matches!(logged_out.model("claude-code", None).complete("p"), Err(ConnectorError::Unavailable(_))));

    let slow = Fake::new("9.9.9", "sleep 30");
    let m = ConnectorModel::with_binary("claude-code", slow.bin.clone(), None, Duration::from_secs(1)).unwrap();
    let t = Instant::now();
    assert!(matches!(m.complete("p"), Err(ConnectorError::Timeout)));
    assert!(t.elapsed() < Duration::from_secs(10));
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success()
}

#[test]
fn a_timeout_kills_the_whole_process_group() {
    // A grandchild (like an MCP server or a shell the CLI started) must not outlive the call.
    let fake = Fake::new("9.9.9", "sleep 300 &\necho $! > \"$REC/grandchild\"\nwait");
    let m = ConnectorModel::with_binary("claude-code", fake.bin.clone(), None, Duration::from_secs(1)).unwrap();
    assert!(matches!(m.complete("p"), Err(ConnectorError::Timeout)));
    let pid = fake.rec("grandchild").trim().to_string();
    assert!(!pid.is_empty());
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&pid), "grandchild {pid} survived the timeout");
}

#[test]
fn a_finished_run_does_not_leave_grandchildren_behind() {
    let fake = Fake::new(
        "9.9.9",
        "cat > /dev/null\nsleep 300 >/dev/null 2>&1 &\necho $! > \"$REC/grandchild\"\n\
         echo '{\"type\":\"result\",\"result\":\"{}\",\"is_error\":false}'",
    );
    fake.model("claude-code", None).complete("p").unwrap();
    let pid = fake.rec("grandchild").trim().to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&pid), "grandchild {pid} outlived the call");
}

#[test]
fn codex_replays_every_fixture() {
    for (name, status) in [("done", "done"), ("blocked", "blocked")] {
        let fake = Fake::replay("codex-cli 0.163.0", &fixture(&format!("codex/{name}.jsonl")), true);
        let text = fake.model("codex", Some("gpt-5")).complete("the prompt").unwrap();
        assert_eq!(json(&text)["status"], status, "{name}");
        let argv = fake.argv();
        assert!(has_pair(&argv, "--sandbox", "read-only"), "{argv:?}");
        assert!(!argv.iter().any(|a| a == "--dangerously-bypass-approvals-and-sandbox"));
        assert!(has_pair(&argv, "-m", "gpt-5"));
        assert!(argv.iter().any(|a| a == "--no-daemon"));
        assert_eq!(fake.rec("stdin"), "the prompt");
        assert_scratch_gone(&fake);
    }
}

#[test]
fn cursor_replays_every_fixture() {
    for (name, status) in [("done", "done"), ("blocked", "blocked")] {
        let fake = Fake::replay("2026.10.22-27dcf5f", &fixture(&format!("cursor/{name}.jsonl")), false);
        let text = fake.model("cursor", Some("auto")).complete("the prompt").unwrap();
        assert_eq!(json(&text)["status"], status, "{name}");
        let argv = fake.argv();
        assert!(has_pair(&argv, "--mode", "ask"), "{argv:?}");
        assert!(!argv.iter().any(|a| a == "--force"));
        assert!(has_pair(&argv, "-p", "the prompt"));
        assert!(has_pair(&argv, "--model", "auto"));
        // The per-run config that denies shell and writes is what the CLI is pointed at.
        let config_dir = fake.env("CURSOR_CONFIG_DIR").expect("CURSOR_CONFIG_DIR");
        assert!(config_dir.contains("cursor-config"), "{config_dir}");
        assert_scratch_gone(&fake);
    }
}

#[test]
fn cursor_read_only_config_is_on_disk_while_the_cli_runs() {
    let fake = Fake::new(
        "2026.10.22",
        "cat \"$CURSOR_CONFIG_DIR/cli-config.json\" > \"$REC/cli-config\"\ncat .cursor/cli.json > \"$REC/cli-json\"\n\
         echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{}\"}'",
    );
    fake.model("cursor", None).complete("p").unwrap();
    for (file, expect_version) in [("cli-config", true), ("cli-json", false)] {
        let v: Value = serde_json::from_str(&fake.rec(file)).unwrap();
        assert_eq!(v["permissions"]["deny"], serde_json::json!(["Shell(*)", "Write(**)"]), "{file}");
        assert_eq!(v.get("version").is_some(), expect_version, "{file}");
    }
}

#[test]
fn cursor_error_fixture_is_unavailable() {
    let fake = Fake::replay("2026.10.22", &fixture("cursor/error.jsonl"), false);
    match fake.model("cursor", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("Authentication required"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn kilo_code_replays_every_fixture() {
    for (name, status) in [("done", "done"), ("blocked", "blocked")] {
        let fake = Fake::replay("7.0.0", &fixture(&format!("kilo-code/{name}.jsonl")), false);
        let text = fake.model("kilo-code", Some("anthropic/claude")).complete("the prompt").unwrap();
        assert_eq!(json(&text)["status"], status, "{name}");
        let argv = fake.argv();
        assert!(has_pair(&argv, "--agent", "ask"), "{argv:?}");
        assert!(has_pair(&argv, "--model", "anthropic/claude"));
        assert_eq!(argv.last().unwrap(), "the prompt");
        assert_scratch_gone(&fake);
    }
}

#[test]
fn argv_prompts_too_big_for_one_argument_are_refused_not_truncated() {
    let fake = Fake::replay("7.0.0", &fixture("kilo-code/done.jsonl"), false);
    let big = "x".repeat(150_000);
    for id in ["kilo-code", "cursor"] {
        match fake.model(id, None).complete(&big) {
            Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("too large"), "{id}: {msg}"),
            other => panic!("{id}: {other:?}"),
        }
    }
    assert!(fake.rec("argv").is_empty(), "the CLI must not have started");
}

// ---- ACP family ----------------------------------------------------------

const DEFAULT_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{}}"#;
const DEFAULT_NEW: &str = r#"{"sessionId":"s1"}"#;
const END_TURN: &str = r#"{"stopReason":"end_turn"}"#;

/// The `session/update` notifications of a recording, as one JSON per line.
fn recorded_updates(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|m| m["method"] == "session/update")
        .map(|m| serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": m["params"]}).to_string())
        .collect()
}

/// The `result` of the recorded response with this id.
fn recorded_result(path: &Path, id: u64) -> Option<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|m| m["id"] == id && m.get("result").is_some())
        .map(|m| m["result"].to_string())
}

fn message_chunk(text: &str) -> String {
    serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})
    .to_string()
}

struct AcpScript<'a> {
    init: &'a str,
    new: &'a str,
    updates: Vec<String>,
    prompt: &'a str,
}

impl Default for AcpScript<'_> {
    fn default() -> Self {
        AcpScript { init: DEFAULT_INIT, new: DEFAULT_NEW, updates: Vec::new(), prompt: END_TURN }
    }
}

/// A shell loop that plays an ACP agent: answers each request in order (ids are
/// the client's own 1, 2, ...) and, on `session/prompt`, replays the updates.
const ACP_LOOP: &str = r#"n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$REC/acp-log"
  case "$line" in *'"method":'*) n=$((n+1));; *) continue;; esac
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$n" "$(cat "$REC/acp-init")";;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$n" "$(cat "$REC/acp-new")";;
    *'"method":"session/set_config_option"'* | *'"method":"session/set_model"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$n";;
    *'"method":"session/prompt"'*) cat "$REC/acp-updates"; printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$n" "$(cat "$REC/acp-prompt")";;
  esac
done"#;

fn acp_fake(version_line: &str, script: &AcpScript, prefix: &str) -> Fake {
    let fake = Fake::new(version_line, &format!("{prefix}\n{ACP_LOOP}"));
    for (name, body) in [
        ("acp-init", script.init.to_string()),
        ("acp-new", script.new.to_string()),
        ("acp-updates", script.updates.join("\n") + "\n"),
        ("acp-prompt", script.prompt.to_string()),
    ] {
        std::fs::write(fake.dir.path().join(name), body).unwrap();
    }
    fake
}

fn acp_log(fake: &Fake) -> Vec<Value> {
    fake.rec("acp-log").lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

const GROK_FIXTURE: &str = "grok-acp/grok-1.0.62-turn.jsonl";
const ANSWER: &str = r#"{"status":"done","summary":"answered over ACP"}"#;

/// The Grok recording ends mid-turn (it has tool calls and no final message), so
/// the replay adds one standard `agent_message_chunk` carrying the answer. That
/// frame is the same shape the OpenCode recording has; everything else is verbatim.
fn grok_turn() -> Vec<String> {
    let mut updates = recorded_updates(&fixture(GROK_FIXTURE));
    assert!(!updates.is_empty());
    updates.push(message_chunk(ANSWER));
    updates
}

#[test]
fn grok_replays_its_recording_through_acp_and_runs_in_a_sandboxed_non_temp_dir() {
    let fake = acp_fake("1.0.62", &AcpScript { updates: grok_turn(), ..AcpScript::default() }, "");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("grok-scratch");
    let m = fake.model("grok", None).with_scratch_root(root.clone());
    let text = m.complete("the prompt").unwrap();
    assert_eq!(json(&text)["summary"], "answered over ACP");

    assert_eq!(fake.argv(), ["agent", "--always-approve", "--no-leader", "stdio"]);
    assert_eq!(fake.env("GROK_SANDBOX").as_deref(), Some("read-only"));
    let cwd = PathBuf::from(fake.rec("cwd").trim());
    assert!(cwd.starts_with(std::fs::canonicalize(&root).unwrap()), "{cwd:?} not under {root:?}");
    assert!(!cwd.exists(), "scratch dir left behind");
    // The client declared it handles writes and commands, so it can refuse them.
    let init = &acp_log(&fake)[0];
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], true);
    assert_eq!(init["params"]["clientCapabilities"]["fs"]["writeTextFile"], true);
    // No MCP servers are offered to the agent.
    assert_eq!(acp_log(&fake)[1]["params"]["mcpServers"], serde_json::json!([]));
}

#[test]
fn grok_fails_closed_when_its_scratch_dir_would_be_in_a_temp_folder() {
    let fake = acp_fake("1.0.62", &AcpScript::default(), "");
    let in_tmp = tempfile::tempdir().unwrap();
    let m = fake.model("grok", None).with_scratch_root(in_tmp.path().to_path_buf());
    match m.complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("temp folder"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert!(fake.rec("argv").is_empty(), "Grok must not have started unprotected");
}

#[test]
fn opencode_acp_replays_its_recording() {
    // The recording is a turn with a chosen model: initialize, session/new,
    // session/set_config_option, session/prompt (ids 1 to 4).
    let path = fixture("opencode-acp/opencode-2.0.20-read-only-turn.jsonl");
    let init = recorded_result(&path, 1).unwrap();
    let new = recorded_result(&path, 2).unwrap();
    let prompt = recorded_result(&path, 4).unwrap();
    let script = AcpScript { init: &init, new: &new, updates: recorded_updates(&path), prompt: &prompt };
    let fake = acp_fake("2.0.20", &script, "case \"$1\" in acp) ;; *) exit 2;; esac");
    let text = fake.model("opencode", Some("opencode/big-pickle")).complete("the prompt").unwrap();
    assert_eq!(json(&text), serde_json::json!({"status": "done", "summary": "first line of readme"}));

    assert_eq!(fake.argv(), ["acp"]);
    // Read-only is deny rules in the agent's own config, plus no project config.
    assert_eq!(fake.env("OPENCODE_DISABLE_PROJECT_CONFIG").as_deref(), Some("1"));
    assert!(fake.env("OPENCODE_CONFIG").unwrap().ends_with("opencode.json"));
    let log = acp_log(&fake);
    let methods: Vec<&str> = log.iter().map(|m| m["method"].as_str().unwrap()).collect();
    // The first handshake lists the models the session offers (no prompt); the
    // model is on offer, so the turn itself stays on ACP.
    assert_eq!(
        methods,
        ["initialize", "session/new", "initialize", "session/new", "session/set_config_option", "session/prompt"]
    );
    assert_eq!(log[4]["params"]["value"], "opencode/big-pickle");
    assert_scratch_gone(&fake);
}

#[test]
fn opencode_runs_a_model_acp_does_not_offer_through_the_cli_json_path() {
    let acp_path = fixture("opencode-acp/opencode-2.0.20-read-only-turn.jsonl");
    let init = recorded_result(&acp_path, 1).unwrap();
    let new = recorded_result(&acp_path, 2).unwrap();
    let script = AcpScript { init: &init, new: &new, ..AcpScript::default() };
    let cli = fixture("opencode-cli/opencode-2.0.20-usage.jsonl");
    let prefix = format!(
        "case \"$1\" in run) cat \"$OPENCODE_CONFIG\" > \"$REC/config\"; cat '{}'; exit 0;; acp) ;; *) exit 2;; esac",
        cli.display()
    );
    let fake = acp_fake("2.0.20", &script, &prefix);
    let text = fake.model("opencode", Some("opencode-go/kimi-k2.7-code")).complete("-the prompt").unwrap();
    assert_eq!(text, "DONE");

    // The run is the last launch; the first was the model listing.
    let argv = fake.argv();
    assert_eq!(&argv[..2], ["run", "--standalone"], "{argv:?}");
    assert!(has_pair(&argv, "--model", "opencode-go/kimi-k2.7-code"));
    assert_eq!(&argv[argv.len() - 2..], ["--", "-the prompt"]);
    let config: Value = serde_json::from_str(&fake.rec("config")).unwrap();
    for tool in ["edit", "bash", "write"] {
        assert_eq!(config["permission"][tool], "deny");
    }
    assert_eq!(fake.env("OPENCODE_DISABLE_PROJECT_CONFIG").as_deref(), Some("1"));
    // The model listing was a look at the session only: no prompt was sent.
    let methods: Vec<String> = acp_log(&fake).iter().map(|m| m["method"].as_str().unwrap().to_string()).collect();
    assert_eq!(methods, ["initialize", "session/new"]);
}

#[test]
fn opencode_1_x_is_refused_with_an_update_message() {
    let old = Fake::new("1.19.0", "exit 2");
    match old.model("opencode", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("2.0"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn copilot_argv_denies_shell_write_and_builtin_mcp() {
    let fake = acp_fake("1.0.98", &AcpScript { updates: grok_turn(), ..AcpScript::default() }, "");
    let text = fake.model("copilot", Some("gpt-5")).complete("the prompt").unwrap();
    assert_eq!(json(&text)["summary"], "answered over ACP");
    // This session offers no model option, so the older `session/set_model` is used.
    let set = acp_log(&fake).into_iter().find(|m| m["method"] == "session/set_model").expect("model set");
    assert_eq!(set["params"]["modelId"], "gpt-5");
    let argv = fake.argv();
    assert_eq!(argv.first().map(String::as_str), Some("--acp"));
    assert!(has_pair(&argv, "--deny-tool", "shell") && has_pair(&argv, "--deny-tool", "write"), "{argv:?}");
    assert!(argv.iter().any(|a| a == "--disable-builtin-mcps"));
    assert!(argv.iter().any(|a| a == "--no-ask-user"));
    assert_scratch_gone(&fake);
}

#[test]
fn qwen_code_argv_drops_the_writing_tools() {
    let fake = acp_fake("0.25.2", &AcpScript { updates: grok_turn(), ..AcpScript::default() }, "");
    fake.model("qwen-code", None).complete("p").unwrap();
    let argv = fake.argv();
    assert!(has_pair(&argv, "--approval-mode", "yolo"), "{argv:?}");
    let excluded = &argv[argv.iter().position(|a| a == "--exclude-tools").unwrap() + 1];
    for tool in ["run_shell_command", "write_file", "edit", "notebook_edit", "enter_plan_mode"] {
        assert!(excluded.contains(tool), "{tool} missing from {excluded}");
    }
}

#[test]
fn kimi_sets_yolo_in_the_session_and_runs_acp_with_no_flags() {
    let new = r#"{"sessionId":"s1","configOptions":[{"id":"mode","category":"mode","currentValue":"default","options":[{"value":"default"},{"value":"yolo"}]}]}"#;
    let fake = acp_fake("2.2.0", &AcpScript { new, updates: grok_turn(), ..AcpScript::default() }, "");
    fake.model("kimi", None).complete("p").unwrap();
    assert_eq!(fake.argv(), ["acp"]);
    let set = acp_log(&fake).into_iter().find(|m| m["method"] == "session/set_config_option").expect("mode set");
    assert_eq!(set["params"]["configId"], "mode");
    assert_eq!(set["params"]["value"], "yolo");
}

#[test]
fn a_write_or_command_request_in_a_read_only_run_is_refused() {
    // Kimi routes writes and commands to the client; Pith must refuse them.
    let ask = |id: u64, method: &str, params: Value| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
    };
    let updates = vec![
        ask(90, "session/request_permission", serde_json::json!({"sessionId": "s1",
            "toolCall": {"toolCallId": "t", "kind": "execute", "title": "touch x"},
            "options": [{"optionId": "a1", "kind": "allow_once"}, {"optionId": "r1", "kind": "reject_once"}]})),
        ask(91, "terminal/create", serde_json::json!({"sessionId": "s1", "command": "touch", "args": ["x"]})),
        ask(92, "fs/write_text_file", serde_json::json!({"sessionId": "s1", "path": "/x", "content": "c"})),
    ];
    let prompt = r#"{"stopReason":"cancelled"}"#;
    let fake = acp_fake("2.2.0", &AcpScript { updates, prompt, ..AcpScript::default() }, "");
    match fake.model("kimi", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => {
            assert!(msg.contains("touch x") && msg.contains("only allows tools that read"), "{msg}")
        }
        other => panic!("{other:?}"),
    }
    let log = acp_log(&fake);
    let reply = |id: u64| log.iter().find(|m| m["id"] == id && m.get("method").is_none()).cloned().unwrap();
    assert_eq!(reply(90)["result"]["outcome"], serde_json::json!({"outcome": "selected", "optionId": "r1"}));
    assert!(reply(91)["error"]["message"].as_str().unwrap().contains("only allows reading"));
    assert!(reply(92)["error"]["message"].as_str().unwrap().contains("only allows reading"));
}

#[test]
fn an_acp_agent_that_says_authentication_required_names_the_sign_in_command() {
    let fake = Fake::new(
        "1.0.62",
        "IFS= read -r line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32000,\"message\":\"Authentication required\"}}\\n'\nsleep 1",
    );
    match fake.model("grok", None).with_scratch_root(PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("grok-scratch")).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("grok login"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_dead_acp_agent_surfaces_stderr_instead_of_hanging() {
    let fake = Fake::new("2.2.0", "echo 'kimi: no config' >&2\nexit 3");
    match fake.model("kimi", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("kimi: no config"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_acp_turn_that_runs_past_the_deadline_times_out_and_kills_the_agent() {
    let fake = Fake::new(
        "2.2.0",
        "sleep 300 &\necho $! > \"$REC/grandchild\"\nIFS= read -r line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\\n'\n\
         IFS= read -r line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"s\"}}\\n'\nIFS= read -r line\nwait",
    );
    let m = ConnectorModel::with_binary("kimi", fake.bin.clone(), None, Duration::from_secs(2)).unwrap();
    let t = Instant::now();
    assert!(matches!(m.complete("p"), Err(ConnectorError::Timeout)));
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    let pid = fake.rec("grandchild").trim().to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&pid), "grandchild {pid} survived");
}

// ---- Model plumbing --------------------------------------------------------

#[test]
fn unknown_connector_ids_are_rejected_and_the_mock_cannot_answer() {
    let bin = Path::new("/bin/true").to_path_buf();
    assert!(ConnectorModel::with_binary("nope", bin.clone(), None, TIMEOUT).is_err());
    assert!(ConnectorModel::new("nope", None, TIMEOUT).is_err());
    if coppice_connectors::get("mock").is_some() {
        let m = ConnectorModel::with_binary("mock", bin, None, TIMEOUT).unwrap();
        assert!(m.complete("p").is_err());
    }
}

#[test]
fn the_label_carries_the_detected_version() {
    let fake = Fake::new("claude 2.1.300 (Claude Code)", "exit 0");
    let m = fake.model("claude-code", None);
    assert_eq!(m.label(), "claude-code 2.1.300");
    assert_eq!(m.version(), Some("2.1.300"));
}

#[test]
fn a_cli_older_than_the_floor_is_refused_before_it_runs() {
    let fake = Fake::new("1.0.0 (Claude Code)", "echo ran > \"$REC/ran\"");
    match fake.model("claude-code", None).complete("p") {
        Err(ConnectorError::Unavailable(msg)) => assert!(msg.contains("2.0.0"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert!(fake.rec("ran").is_empty());
}
