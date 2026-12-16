// Adapted from coppice server/src/providers/acp_cli.rs @1f2dc7e0.
// Kept verbatim: the `AcpCliSpec` table (COPILOT, QWEN_CODE, KIMI, GROK),
// `descriptor`, `temp_roots`, `in_temp_dir`, `launch_args`, `env_for`.
// Dropped: the async `AgentProvider`, attachments (`add_dir`), the model
// catalog, and console prefixes.
//
//! Connectors that are an ACP agent CLI and nothing else: GitHub Copilot CLI,
//! Qwen Code, Kimi Code, and Grok. The run contract gives their flags; this file
//! gives the few things that differ between them.

use crate::acp::ToolPolicy;
use crate::acp_connector::{self, AcpRun};
use crate::error::ConnectorError;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What differs between the ACP CLI connectors.
#[derive(Debug, Clone, Copy)]
pub struct AcpCliSpec {
    pub id: &'static str,
    pub sign_in_hint: &'static str,
    /// Session `mode` option to set, for a CLI with no permission flags.
    pub session_mode: Option<&'static str>,
    /// Whether the CLI takes `--add-dir` for staged ticket attachments.
    pub add_dir: bool,
    /// Environment for read-only runs.
    pub read_only_env: &'static [(&'static str, &'static str)],
    /// Read-only holds only outside temp folders, so a read-only run in one is
    /// refused rather than started unprotected.
    pub read_only_needs_non_temp_dir: bool,
}

pub const COPILOT: AcpCliSpec = AcpCliSpec {
    id: crate::COPILOT,
    sign_in_hint: "Run `copilot login`, then try again.",
    session_mode: None,
    add_dir: true,
    read_only_env: &[],
    read_only_needs_non_temp_dir: false,
};

pub const QWEN_CODE: AcpCliSpec = AcpCliSpec {
    id: crate::QWEN_CODE,
    sign_in_hint: "Run `qwen` and sign in, then try again.",
    session_mode: None,
    add_dir: true,
    read_only_env: &[],
    read_only_needs_non_temp_dir: false,
};

/// `kimi acp` has no permission flags; yolo keeps a headless run from waiting
/// on approvals, and read-only runs refuse writes and commands themselves.
/// It takes no `--add-dir` either (only `--login` and `--region`).
pub const KIMI: AcpCliSpec = AcpCliSpec {
    id: crate::KIMI,
    sign_in_hint: "Run `kimi login`, then try again.",
    session_mode: Some("yolo"),
    add_dir: false,
    read_only_env: &[],
    read_only_needs_non_temp_dir: false,
};

/// `grok agent stdio` takes no permission flags beyond `--always-approve`.
/// Read-only runs use its kernel sandbox, which still lets the agent write to
/// temp folders, and Pith refuses the shell commands Grok routes to it.
/// It takes no `--add-dir`; the sandbox lets it read staged files anyway.
pub const GROK: AcpCliSpec = AcpCliSpec {
    id: crate::GROK,
    sign_in_hint: "Run `grok login`, then try again.",
    session_mode: None,
    add_dir: false,
    read_only_env: &[("GROK_SANDBOX", "read-only")],
    read_only_needs_non_temp_dir: true,
};

pub const ALL: [&AcpCliSpec; 4] = [&COPILOT, &QWEN_CODE, &KIMI, &GROK];

pub fn spec_for(id: &str) -> Option<&'static AcpCliSpec> {
    ALL.iter().copied().find(|spec| spec.id == id)
}

pub fn descriptor(spec: &AcpCliSpec) -> &'static crate::ConnectorDescriptor {
    crate::get(spec.id).expect("ACP CLI connector has a descriptor")
}

/// Folders a sandbox that keeps the agent read-only still lets it write to:
/// `/tmp`, `/var/tmp`, and the OS temp folder (`$TMPDIR` on macOS).
pub fn temp_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = vec!["/tmp".into(), "/var/tmp".into(), std::env::temp_dir()];
    for root in roots.clone() {
        if let Ok(real) = std::fs::canonicalize(&root) {
            roots.push(real);
        }
    }
    roots
}

pub fn in_temp_dir(dir: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| dir.starts_with(root))
}

/// The CLI's arguments for a run: the pinned flags and the permission flags
/// for its policy.
pub fn launch_args(spec: &AcpCliSpec, read_only: bool, version: Option<&str>) -> Vec<String> {
    descriptor(spec).run_contract.argv(&crate::LaunchSubst {
        read_only,
        plan: false,
        worktree: "",
        hostname: "",
        port: "",
        version,
    })
}

pub fn env_for(spec: &AcpCliSpec, read_only: bool) -> Vec<(String, String)> {
    if !read_only {
        return Vec::new();
    }
    spec.read_only_env
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// One read-only ask through an ACP CLI. `worktree` is the scratch directory the
/// agent runs in; the caller has already made sure it satisfies
/// `read_only_needs_non_temp_dir`.
pub fn run(
    spec: &AcpCliSpec,
    binary: &Path,
    version: Option<&str>,
    model: Option<&str>,
    worktree: &Path,
    prompt: &str,
    timeout: Duration,
) -> Result<String, ConnectorError> {
    acp_connector::run(AcpRun {
        display_name: descriptor(spec).display_name,
        program: binary,
        args: launch_args(spec, true, version),
        env: env_for(spec, true),
        worktree,
        prompt,
        run_timeout: timeout,
        model: model.map(str::trim).filter(|m| !m.is_empty()).map(str::to_string),
        sign_in_hint: Some(spec.sign_in_hint.to_string()),
        session_mode: spec.session_mode,
        policy: ToolPolicy::ReadOnly,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_pair(args: &[String], a: &str, b: &str) -> bool {
        args.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    #[test]
    fn copilot_read_only_denies_shell_and_write_and_built_in_mcp() {
        let ro = launch_args(&COPILOT, true, None);
        assert_eq!(ro.first().map(String::as_str), Some("--acp"));
        assert!(has_pair(&ro, "--deny-tool", "shell"));
        assert!(has_pair(&ro, "--deny-tool", "write"));
        assert!(ro.iter().any(|a| a == "--disable-builtin-mcps"));
        assert!(ro.iter().any(|a| a == "--no-ask-user"));
        let write = launch_args(&COPILOT, false, None);
        assert!(write.iter().any(|a| a == "--allow-all-tools"));
        assert!(!write.iter().any(|a| a == "--deny-tool"));
    }

    #[test]
    fn qwen_never_uses_plan_mode_and_read_only_drops_writing_tools() {
        for read_only in [true, false] {
            let args = launch_args(&QWEN_CODE, read_only, None);
            assert!(has_pair(&args, "--approval-mode", "yolo"), "{args:?}");
            assert!(!args.iter().any(|a| a == "plan"));
            let excluded = args[args.iter().position(|a| a == "--exclude-tools").unwrap() + 1].clone();
            assert!(excluded.contains("enter_plan_mode"));
            assert_eq!(excluded.contains("run_shell_command"), read_only, "{excluded}");
            assert_eq!(excluded.contains("write_file"), read_only, "{excluded}");
        }
    }

    #[test]
    fn grok_puts_agent_options_before_stdio_and_sandboxes_read_only() {
        for read_only in [true, false] {
            assert_eq!(
                launch_args(&GROK, read_only, None),
                ["agent", "--always-approve", "--no-leader", "stdio"]
            );
        }
        assert_eq!(
            env_for(&GROK, true),
            [("GROK_SANDBOX".to_string(), "read-only".to_string())]
        );
        assert!(env_for(&GROK, false).is_empty());
        assert!(env_for(&KIMI, true).is_empty());
    }

    #[test]
    fn temp_folders_are_spotted_after_resolving_links() {
        let roots = vec![PathBuf::from("/tmp"), PathBuf::from("/private/var/folders/x/T")];
        assert!(in_temp_dir(Path::new("/tmp/wt"), &roots));
        assert!(in_temp_dir(Path::new("/private/var/folders/x/T/pith/wt"), &roots));
        assert!(!in_temp_dir(Path::new("/home/me/.local/share/pith/scratch/a"), &roots));
        assert!(!in_temp_dir(Path::new("/tmpfoo/wt"), &roots));
        let real = temp_roots();
        assert!(real.iter().any(|r| r == &std::env::temp_dir()));
    }

    #[test]
    fn kimi_is_just_acp_and_sets_yolo_in_the_session() {
        assert_eq!(launch_args(&KIMI, true, None), ["acp"]);
        assert_eq!(launch_args(&KIMI, false, None), ["acp"]);
        assert_eq!(KIMI.session_mode, Some("yolo"));
    }

    #[test]
    fn every_spec_has_a_descriptor_and_a_read_only_story() {
        for spec in ALL {
            assert_eq!(descriptor(spec).id, spec.id);
            // Read-only comes from flags, a session mode that makes the agent
            // route writes to Pith (which refuses them), or the sandbox env.
            let flags = launch_args(spec, true, None);
            let write_flags = launch_args(spec, false, None);
            assert!(
                flags != write_flags || spec.session_mode.is_some() || !spec.read_only_env.is_empty(),
                "{}: nothing marks the run read-only",
                spec.id
            );
        }
    }
}
