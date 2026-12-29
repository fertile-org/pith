//! Pinned launch flags for one connector.
//!
//! Launch code reads [`RunContract`] and does not hardcode these flags.
//! [`PermissionMode`] is its own field so a later milestone can replace it
//! with a sandbox flag. A version floor for the whole contract belongs here
//! too; this slice only gates individual flags.

/// Where the ticket prompt goes, if it is an argv token at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptPlace {
    /// Insert the prompt immediately after the first `-p`.
    AfterDashP,
    /// Append the prompt after the pinned flags (dynamic flags come after).
    Append,
    /// The prompt is not an argv token (stdin or an HTTP session).
    None,
}

/// One pinned flag (one or more argv tokens) and the CLI version it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedFlag {
    pub args: &'static [&'static str],
    /// Documentary minimum. Used to omit the flag only when [`Self::gate`] is set.
    pub min_version: Option<&'static str>,
    /// When true, pass the flag only if the detected version is at least
    /// [`Self::min_version`]. An unknown version omits a gated flag.
    pub gate: bool,
    pub reason: &'static str,
}

/// How a CLI takes the agent's thinking level: `<flag> <level>`, with the
/// level under its own name (`low`, `medium`, `high`, `max`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingFlag {
    pub flag: &'static str,
    /// Older or unknown versions get no flag and run at the CLI's default.
    pub min_version: &'static str,
    pub reason: &'static str,
}

/// Approval / permission mode. Separate from [`RunContract::leading`] and
/// [`RunContract::trailing`] so a later milestone can swap it for a sandbox flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionMode {
    /// Argv for a write-capable run. Empty means this CLI has no such flag.
    pub write: &'static [&'static str],
    /// Argv for a read-only run. `None` means use [`Self::write`].
    pub read_only: Option<&'static [&'static str]>,
    /// When set, [`Self::read_only`] is passed only from this CLI version on.
    /// Older or unknown versions run read-only work with no permission flag.
    pub read_only_min_version: Option<&'static str>,
    pub min_version: Option<&'static str>,
    pub gate: bool,
    pub reason: &'static str,
}

impl PermissionMode {
    fn args(self, read_only: bool) -> &'static [&'static str] {
        if read_only {
            self.read_only.unwrap_or(self.write)
        } else {
            self.write
        }
    }
}

/// Flags Coppice passes explicitly, plus how the process relates to the worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunContract {
    pub permission_mode: PermissionMode,
    /// Flags before [`Self::permission_mode`].
    pub leading: &'static [PinnedFlag],
    /// Flags after [`Self::permission_mode`].
    pub trailing: &'static [PinnedFlag],
    /// When true, the child process cwd is the ticket worktree.
    pub process_cwd_is_worktree: bool,
    /// When true, a terminal result ends the run before process exit. A short
    /// grace period then stops a process that stays alive.
    pub result_before_exit: bool,
    pub prompt: PromptPlace,
    /// Argv for a read-only plan run. Replaces [`PermissionMode`] when
    /// [`LaunchSubst::plan`] is set. `None` means this CLI has no plan or ask
    /// mode, so planning stays prompt-only and must not invent a flag.
    /// A later milestone can tighten this field.
    pub plan_mode: Option<&'static [&'static str]>,
    /// `None` means the connector does not take a thinking level, and the
    /// agent form hides the picker.
    pub thinking_level: Option<ThinkingFlag>,
}

/// Values substituted into `{worktree}`, `{hostname}`, and `{port}` tokens.
#[derive(Debug, Clone, Copy)]
pub struct LaunchSubst<'a> {
    pub read_only: bool,
    /// When true, use [`RunContract::plan_mode`] for the permission argv when
    /// that mode is pinned. Otherwise the prompt carries the plan.
    pub plan: bool,
    pub worktree: &'a str,
    pub hostname: &'a str,
    pub port: &'a str,
    /// Detected CLI version. `None` means unknown, which omits gated flags.
    pub version: Option<&'a str>,
}

impl RunContract {
    /// Pinned argv only. Dynamic flags (model, resume, MCP) stay in the launcher.
    pub fn argv(&self, subst: &LaunchSubst<'_>) -> Vec<String> {
        let mut out = Vec::new();
        for flag in self.leading {
            push_flag(&mut out, flag, subst);
        }
        let (permission_args, min_version, gate) = self.permission_args(subst);
        push_tokens(&mut out, permission_args, subst, min_version, gate);
        for flag in self.trailing {
            push_flag(&mut out, flag, subst);
        }
        out
    }

    fn permission_args(
        self,
        subst: &LaunchSubst<'_>,
    ) -> (&'static [&'static str], Option<&'static str>, bool) {
        if subst.plan {
            if let Some(plan) = self.plan_mode {
                return (plan, None, false);
            }
        }
        if subst.read_only && self.permission_mode.read_only.is_some() {
            if let Some(min) = self.permission_mode.read_only_min_version {
                return (self.permission_mode.args(true), Some(min), true);
            }
        }
        (
            self.permission_mode.args(subst.read_only),
            self.permission_mode.min_version,
            self.permission_mode.gate,
        )
    }

    /// Argv for the agent's thinking level. `None` when the connector takes no
    /// level or `version` is older than (or not known to meet) the flag's floor.
    pub fn thinking_args(&self, level: &str, version: Option<&str>) -> Option<Vec<String>> {
        let thinking = self.thinking_level?;
        if !version.is_some_and(|found| version_at_least(found, thinking.min_version)) {
            return None;
        }
        Some(vec![thinking.flag.to_string(), level.to_string()])
    }

    /// Place the prompt according to [`RunContract::prompt`].
    pub fn with_prompt(&self, argv: Vec<String>, prompt: &str) -> Vec<String> {
        match self.prompt {
            PromptPlace::None => argv,
            PromptPlace::Append => {
                let mut argv = argv;
                argv.push(prompt.to_string());
                argv
            }
            PromptPlace::AfterDashP => insert_after_dash_p(argv, prompt),
        }
    }
}

const fn flag(args: &'static [&'static str], reason: &'static str) -> PinnedFlag {
    PinnedFlag {
        args,
        min_version: None,
        gate: false,
        reason,
    }
}

const fn gated(
    args: &'static [&'static str],
    min_version: &'static str,
    reason: &'static str,
) -> PinnedFlag {
    PinnedFlag {
        args,
        min_version: Some(min_version),
        gate: true,
        reason,
    }
}

pub const MOCK: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &[],
        read_only: None,
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Built-in fixture connector; no CLI flags.",
    },
    leading: &[],
    trailing: &[],
    process_cwd_is_worktree: false,
    result_before_exit: false,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

pub const CLAUDE_CODE: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--permission-mode", "bypassPermissions"],
        // dontAsk refuses every tool the launcher's --allowedTools does not
        // list, and --disallowedTools denies Write, Edit, and Bash outright.
        // Plan mode is not used: from 2.1.290 it refuses MCP tools that are
        // not read-only, including result_submit, so the reply is lost.
        read_only: Some(&["--permission-mode", "dontAsk"]),
        // Present by 2.1.285. Older or unknown versions get no flag: headless
        // default mode cannot ask, so unlisted tools are refused there too.
        read_only_min_version: Some("2.1.285"),
        min_version: None,
        gate: false,
        reason: "Write runs pin bypassPermissions so ticket work stays non-interactive. Chat and planning use dontAsk, which refuses every tool not on the allow list. The launcher also denies Bash, Write, and Edit.",
    },
    leading: &[
        flag(&["-p"], "Headless print mode."),
        flag(
            &["--output-format", "stream-json"],
            "Structured stdout the runner parses.",
        ),
        flag(
            &["--verbose"],
            "Already passed with stream-json. Kept so the output shape does not depend on a CLI default.",
        ),
        flag(
            &["--include-partial-messages"],
            "Streams message_start and message_delta, the only events with each request's final token usage.",
        ),
    ],
    trailing: &[],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::AfterDashP,
    // Planning is a read-only run and uses the read-only flags above.
    plan_mode: None,
    thinking_level: Some(ThinkingFlag {
        flag: "--effort",
        // 2.1.72 dropped `max` and 2.1.111 added `xhigh`. From 2.1.111
        // `--effort` takes `low, medium, high, xhigh, max`, and the CLI
        // matches the level to the model itself: a model without that level
        // falls back to one it has. Checked on 2.1.318: `haiku` at `max` runs.
        min_version: "2.1.111",
        reason: "Sets the agent's thinking level. Older builds lack the flag or some levels.",
    }),
};

pub const CODEX: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--dangerously-bypass-approvals-and-sandbox"],
        read_only: Some(&["--sandbox", "read-only"]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Ticket runs bypass approvals and the sandbox. Chat passes --sandbox read-only and never the bypass flag. On codex-cli 0.163.0 (Linux, signed in) that blocked a shell write and a file write (tests/real_codex.rs).",
    },
    leading: &[
        gated(
            &["--no-daemon"],
            "0.156",
            "Skip the shared local background server. Added in Codex 0.156. Omitted when the detected version is unknown or older.",
        ),
        flag(&["exec"], "Non-interactive exec."),
        flag(&["--json"], "Structured stdout."),
        flag(
            &["--skip-git-repo-check"],
            "Chat folders and connection-check folders are not git repositories, and without this Codex exits with \"Not inside a trusted directory\" before doing anything (checked on codex-cli 0.163.0).",
        ),
    ],
    trailing: &[flag(
        &["-C", "{worktree}"],
        "Ticket worktree. The process cwd stays the server cwd; Codex takes its root from -C.",
    )],
    process_cwd_is_worktree: false,
    result_before_exit: true,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

/// GitHub Copilot CLI over ACP (`copilot --acp`). Deny rules win over
/// `--allow-all-tools` (Copilot's own permission docs), so a read-only run
/// gets no prompts and no shell or file writes. Checked on 1.0.98: a denied
/// shell command and file write did not run and the turn went on.
pub const COPILOT: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--allow-all-tools"],
        read_only: Some(&[
            "--allow-all-tools",
            "--deny-tool",
            "shell",
            "--deny-tool",
            "write",
            "--disable-builtin-mcps",
        ]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Write runs allow every tool so the run never waits on a prompt. Read-only runs also deny shell and write, which beats the allow, and turn off the built-in GitHub MCP server, which can act on GitHub with the user's account.",
    },
    leading: &[
        flag(&["--acp"], "Agent Client Protocol on stdin and stdout."),
        flag(&["--no-ask-user"], "No one is there to answer a question in a headless run."),
    ],
    trailing: &[],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

/// Qwen Code over ACP (`qwen --acp`). Its plan mode refuses MCP tool calls
/// (checked on 0.25.2), so planning never uses it: read-only runs remove the
/// shell and write tools instead, which also keeps the `tool_call` bridge from
/// reaching them.
pub const QWEN_CODE: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &[
            "--approval-mode",
            "yolo",
            "--exclude-tools",
            "ask_user_question,enter_plan_mode,exit_plan_mode",
        ],
        read_only: Some(&[
            "--approval-mode",
            "yolo",
            "--exclude-tools",
            "ask_user_question,enter_plan_mode,exit_plan_mode,run_shell_command,write_file,edit,notebook_edit",
        ]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "yolo so a headless run never waits; asking the user and plan mode are removed in every run. Read-only runs also remove run_shell_command, write_file, edit, and notebook_edit.",
    },
    leading: &[flag(&["--acp"], "Agent Client Protocol on stdin and stdout.")],
    trailing: &[],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

/// Kimi Code over ACP (`kimi acp`). Its mode is a session option, set to
/// `yolo` by the connector. Read-only comes from Coppice: the client offers to
/// handle file writes and commands, Kimi routes them there, and Coppice
/// refuses (checked on 2.2.0).
pub const KIMI: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &[],
        read_only: None,
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "kimi acp takes no permission flags. The session runs in yolo mode, and read-only runs refuse the file writes and commands Kimi routes to Coppice.",
    },
    leading: &[flag(&["acp"], "Agent Client Protocol on stdin and stdout.")],
    trailing: &[],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

/// Grok over ACP (`grok agent stdio`). Agent options go between `agent` and
/// the transport. Refusing a permission prompt cancels the turn, so every run
/// approves prompts, and read-only runs are kept read-only another way: the
/// connector sets `GROK_SANDBOX=read-only` (kernel-enforced, writes only to
/// `~/.grok` and temp folders), and Grok routes shell commands to Coppice,
/// which refuses them. File edits are not routed, so the sandbox is what stops
/// them (checked on 1.0.62).
pub const GROK: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--always-approve"],
        read_only: Some(&["--always-approve"]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Refusing a Grok permission prompt cancels the turn, so runs approve prompts. Read-only runs add GROK_SANDBOX=read-only, and Coppice refuses the shell commands Grok routes to it.",
    },
    leading: &[flag(&["agent"], "Run Grok without the interactive UI.")],
    trailing: &[
        flag(
            &["--no-leader"],
            "A process of its own: Grok refuses a sandbox in leader mode, and a shared leader would outlive the run.",
        ),
        flag(&["stdio"], "Agent Client Protocol on stdin and stdout."),
    ],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

pub const CURSOR: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--force"],
        read_only: Some(&["--mode", "ask"]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Write runs use --force, which Coppice already passed. Read-only runs, including planning, use --mode ask and omit --force. Native plan mode often finishes on createPlan without calling Coppice result_submit, so planning does not use it. --sandbox exists and is left for a later milestone.",
    },
    leading: &[
        flag(&["-p"], "Headless print mode."),
        flag(
            &["--trust"],
            "Workspace trust. Headless runs fail on an untrusted worktree without --trust or --force. This is not the permission-mode flag.",
        ),
    ],
    trailing: &[
        flag(
            &["--output-format", "stream-json"],
            "Structured stdout the runner parses.",
        ),
        flag(
            &["--workspace", "{worktree}"],
            "Ticket worktree. The process cwd is the worktree as well.",
        ),
    ],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::AfterDashP,
    // Planning uses read-only `--mode ask`, like chat. Native `--mode plan`
    // often ends on createPlan without `result_submit`.
    plan_mode: None,
    thinking_level: None,
};

pub const KILO_CODE: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &["--auto"],
        // Ask denies writes. `--auto` stays so a headless run can approve MCP
        // calls, which ask mode marks as approval rather than deny.
        read_only: Some(&["--auto", "--agent", "ask"]),
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "Ticket runs pass --auto so a headless run is not stuck on a prompt. Chat keeps --auto and selects the ask agent. Plan runs select the plan agent. A live write was not shown to be blocked.",
    },
    leading: &[
        flag(&["run"], "Non-interactive run."),
        flag(&["--format", "json"], "Structured stdout."),
    ],
    trailing: &[flag(
        &["--dir", "{worktree}"],
        "Documented working directory for kilo run. The process cwd is the worktree as well. The version that added --dir is not published, so the flag is not gated.",
    )],
    process_cwd_is_worktree: true,
    result_before_exit: true,
    prompt: PromptPlace::Append,
    plan_mode: Some(&["--auto", "--agent", "plan"]),
    thinking_level: None,
};

pub const OPENCODE: RunContract = RunContract {
    permission_mode: PermissionMode {
        write: &[],
        read_only: None,
        read_only_min_version: None,
        min_version: None,
        gate: false,
        reason: "opencode serve has no permission-mode argv. Read-only chat denies edit and bash in OPENCODE_CONFIG and sets OPENCODE_DISABLE_PROJECT_CONFIG so a project config cannot allow those tools.",
    },
    leading: &[
        flag(
            &["serve"],
            "Dedicated foreground server for this run, instead of the shared background client.",
        ),
        flag(
            &["--hostname", "{hostname}"],
            "Bind address for the per-run server.",
        ),
        flag(&["--port", "{port}"], "Free port chosen for this run."),
    ],
    trailing: &[],
    process_cwd_is_worktree: false,
    result_before_exit: false,
    prompt: PromptPlace::None,
    plan_mode: None,
    thinking_level: None,
};

fn push_flag(out: &mut Vec<String>, flag: &PinnedFlag, subst: &LaunchSubst<'_>) {
    push_tokens(out, flag.args, subst, flag.min_version, flag.gate);
}

fn push_tokens(
    out: &mut Vec<String>,
    args: &[&str],
    subst: &LaunchSubst<'_>,
    min_version: Option<&str>,
    gate: bool,
) {
    if args.is_empty() || !include_flag(min_version, gate, subst.version) {
        return;
    }
    for arg in args {
        out.push(expand(arg, subst));
    }
}

fn include_flag(min_version: Option<&str>, gate: bool, detected: Option<&str>) -> bool {
    if !gate {
        return true;
    }
    match (min_version, detected) {
        (Some(min), Some(found)) => version_at_least(found, min),
        _ => false,
    }
}

fn expand(arg: &str, subst: &LaunchSubst<'_>) -> String {
    arg.replace("{worktree}", subst.worktree)
        .replace("{hostname}", subst.hostname)
        .replace("{port}", subst.port)
}

fn insert_after_dash_p(argv: Vec<String>, prompt: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len() + 1);
    let mut inserted = false;
    for arg in argv {
        let is_p = arg == "-p";
        out.push(arg);
        if is_p && !inserted {
            out.push(prompt.to_string());
            inserted = true;
        }
    }
    if !inserted {
        out.push(prompt.to_string());
    }
    out
}

/// Native memory MCP never adds a public listener or global config flags.
/// Unverified connectors keep an empty native argv and stay on JSON.
pub fn native_memory_launch_args() -> &'static [&'static str] {
    &[]
}

/// First version-shaped token in a `--version` line, such as `2.1.292`.
pub fn version_token(raw: &str) -> Option<&str> {
    for token in raw.split_whitespace() {
        let token = token.trim_matches(|c: char| matches!(c, ',' | '(' | ')' | '[' | ']'));
        let token = token
            .strip_prefix('v')
            .or_else(|| token.strip_prefix('V'))
            .unwrap_or(token);
        if !token.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let end = token
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
            .unwrap_or(token.len());
        let ver = token[..end].trim_end_matches('.');
        if ver.chars().any(|c| c.is_ascii_digit()) {
            return Some(ver);
        }
    }
    None
}

/// Numeric compare. Missing components count as zero. Non-numeric text is ignored.
pub fn version_at_least(detected: &str, minimum: &str) -> bool {
    let found = version_parts(detected);
    let min = version_parts(minimum);
    let n = found.len().max(min.len());
    for i in 0..n {
        let left = found.get(i).copied().unwrap_or(0);
        let right = min.get(i).copied().unwrap_or(0);
        if left > right {
            return true;
        }
        if left < right {
            return false;
        }
    }
    true
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subst<'a>(version: Option<&'a str>, read_only: bool) -> LaunchSubst<'a> {
        LaunchSubst {
            read_only,
            plan: false,
            worktree: "/wt",
            hostname: "127.0.0.1",
            port: "4096",
            version,
        }
    }

    #[test]
    fn thinking_args_follow_the_version_floor() {
        let args = |version| CLAUDE_CODE.thinking_args("high", version);
        assert_eq!(args(Some("2.1.111")).unwrap(), ["--effort", "high"]);
        assert_eq!(args(Some("2.1.318")).unwrap(), ["--effort", "high"]);
        assert_eq!(args(Some("2.1.110")), None);
        assert_eq!(args(None), None);
        assert_eq!(CODEX.thinking_args("high", Some("9.9.9")), None);
    }

    #[test]
    fn version_token_reads_the_first_number() {
        assert_eq!(
            version_token("claude 2.1.292 (Claude Code)"),
            Some("2.1.292")
        );
        assert_eq!(version_token("codex-cli 0.156.0"), Some("0.156.0"));
        assert_eq!(version_token("v2.1.81"), Some("2.1.81"));
        assert_eq!(version_token("no version here"), None);
    }

    #[test]
    fn version_compare_is_numeric() {
        assert!(version_at_least("0.156.0", "0.156"));
        assert!(version_at_least("0.156", "0.156"));
        assert!(!version_at_least("0.155.9", "0.156"));
        assert!(version_at_least("2.1.292", "2.1.81"));
        assert!(!version_at_least("2.1.80", "2.1.81"));
        assert!(version_at_least("1", "0.156"));
    }

    #[test]
    fn claude_read_only_uses_dont_ask_not_plan_or_bypass() {
        let argv = CLAUDE_CODE.argv(&subst(Some("2.1.292"), true));
        assert!(argv
            .windows(2)
            .any(|w| w == ["--permission-mode", "dontAsk"]));
        assert!(!argv.iter().any(|arg| arg == "bypassPermissions"));
        assert!(!argv.iter().any(|arg| arg == "plan"));
    }

    #[test]
    fn claude_read_only_omits_the_mode_on_old_or_unknown_versions() {
        for version in [Some("2.1.284"), None] {
            let argv = CLAUDE_CODE.argv(&subst(version, true));
            assert!(!argv.iter().any(|arg| arg == "--permission-mode"), "{version:?}");
        }
        // Write runs keep bypassPermissions whatever the version.
        let argv = CLAUDE_CODE.argv(&subst(None, false));
        assert!(argv.iter().any(|arg| arg == "bypassPermissions"));
    }

    #[test]
    fn claude_planning_uses_the_read_only_mode() {
        let argv = CLAUDE_CODE.argv(&LaunchSubst {
            plan: true,
            ..subst(Some("2.1.302"), true)
        });
        assert!(argv
            .windows(2)
            .any(|w| w == ["--permission-mode", "dontAsk"]));
    }

    #[test]
    fn claude_pins_permission_after_output_flags() {
        let argv =
            CLAUDE_CODE.with_prompt(CLAUDE_CODE.argv(&subst(Some("2.1.292"), false)), "PROMPT");
        assert_eq!(
            argv,
            [
                "-p",
                "PROMPT",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-mode",
                "bypassPermissions",
            ]
        );
    }

    #[test]
    fn codex_gates_no_daemon_on_0_156() {
        let old = CODEX.argv(&subst(None, false));
        assert!(!old.iter().any(|a| a == "--no-daemon"));
        assert_eq!(
            old,
            [
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--dangerously-bypass-approvals-and-sandbox",
                "-C",
                "/wt",
            ]
        );

        let older = CODEX.argv(&subst(Some("0.155.0"), false));
        assert!(!older.iter().any(|a| a == "--no-daemon"));

        let current = CODEX.argv(&subst(Some("0.156.0"), false));
        assert_eq!(current.first().map(String::as_str), Some("--no-daemon"));
        assert_eq!(current.get(1).map(String::as_str), Some("exec"));
        assert_eq!(
            CODEX
                .with_prompt(current, "PROMPT")
                .last()
                .map(String::as_str),
            Some("/wt")
        );
    }

    #[test]
    fn codex_read_only_uses_sandbox_not_bypass() {
        let argv = CODEX.argv(&subst(Some("0.162.0"), true));
        assert!(argv.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(!argv.iter().any(|arg| arg.contains("dangerously-bypass")));
    }

    #[test]
    fn cursor_permission_mode_is_separate_from_trust() {
        let write = CURSOR.with_prompt(CURSOR.argv(&subst(None, false)), "PROMPT");
        assert_eq!(
            write,
            [
                "-p",
                "PROMPT",
                "--trust",
                "--force",
                "--output-format",
                "stream-json",
                "--workspace",
                "/wt",
            ]
        );
        let read_only = CURSOR.argv(&subst(None, true));
        assert!(read_only.windows(2).any(|w| w == ["--mode", "ask"]));
        assert!(!read_only.iter().any(|a| a == "--force"));
        assert!(read_only.iter().any(|a| a == "--trust"));
        assert!(!CURSOR.leading.iter().any(|f| f.args.contains(&"--force")));
        assert!(!CURSOR.trailing.iter().any(|f| f.args.contains(&"--force")));
    }

    #[test]
    fn kilo_appends_prompt_and_pins_dir() {
        let argv = KILO_CODE.with_prompt(KILO_CODE.argv(&subst(None, false)), "PROMPT");
        assert_eq!(
            argv,
            ["run", "--format", "json", "--auto", "--dir", "/wt", "PROMPT"]
        );
    }

    #[test]
    fn opencode_serve_has_no_permission_flag() {
        let argv = OPENCODE.argv(&subst(Some("1.2.3"), false));
        assert_eq!(argv, ["serve", "--hostname", "127.0.0.1", "--port", "4096"]);
        assert!(OPENCODE.permission_mode.write.is_empty());
    }

    #[test]
    fn read_only_plan_invocation_is_pinned_per_connector() {
        assert!(CLAUDE_CODE.plan_mode.is_none());
        assert!(CURSOR.plan_mode.is_none());
        assert!(CODEX.plan_mode.is_none());
        assert_eq!(
            KILO_CODE.plan_mode,
            Some(&["--auto", "--agent", "plan"][..])
        );
        assert!(OPENCODE.plan_mode.is_none());
        assert!(MOCK.plan_mode.is_none());

        let mut planned = subst(None, false);
        planned.plan = true;
        // The Claude Code launcher always marks planning read-only.
        let claude = CLAUDE_CODE.argv(&LaunchSubst {
            read_only: true,
            ..planned
        });
        assert!(!claude.iter().any(|arg| arg == "plan"));
        assert!(!claude.iter().any(|arg| arg == "bypassPermissions"));

        let cursor = CURSOR.argv(&LaunchSubst {
            read_only: true,
            ..planned
        });
        assert!(cursor.windows(2).any(|w| w == ["--mode", "ask"]));
        assert!(!cursor.windows(2).any(|w| w == ["--mode", "plan"]));
        assert!(!cursor.iter().any(|arg| arg == "--force"));

        let write = CLAUDE_CODE.argv(&subst(None, false));
        assert!(write
            .windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"]));
        assert!(!write.iter().any(|arg| arg == "plan"));

        let codex = CODEX.argv(&planned);
        assert!(codex
            .iter()
            .any(|arg| arg == "--dangerously-bypass-approvals-and-sandbox"));
        let kilo = KILO_CODE.argv(&planned);
        assert!(kilo.windows(2).any(|w| w == ["--agent", "plan"]));
        assert!(kilo.iter().any(|arg| arg == "--auto"));
        assert!(!kilo.windows(2).any(|w| w == ["--agent", "ask"]));

        let kilo_chat = KILO_CODE.argv(&subst(None, true));
        assert!(kilo_chat.windows(2).any(|w| w == ["--agent", "ask"]));
        assert!(kilo_chat.iter().any(|arg| arg == "--auto"));
        assert!(!kilo_chat.windows(2).any(|w| w == ["--agent", "plan"]));
    }
}
