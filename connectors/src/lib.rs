//! Static descriptors for every agent connector Coppice knows about.

use serde::Serialize;

pub mod acp;
pub mod acp_cli;
pub mod acp_connector;
pub mod claude_code;
pub mod cli_runner;
pub mod cli_version;
pub mod codex;
pub mod cursor;
pub mod env_hygiene;
pub mod error;
pub mod kilo_code;
pub mod line_reader;
pub mod memory_adapter;
pub mod model;
pub mod model_flag;
pub mod opencode;
pub mod opencode_acp;
pub mod opencode_cli;
pub mod probe;
pub mod run_contract;
pub mod sign_in;

pub use error::ConnectorError;
pub use model::ConnectorModel;

pub use memory_adapter::{
    native_launch_available, retry_other_transport, transport_for, verified as native_memory_verified,
    Transport as MemoryTransport,
};
pub use run_contract::{
    version_at_least, version_token, LaunchSubst, PermissionMode, PinnedFlag, PromptPlace,
    RunContract, ThinkingFlag,
};

pub const MOCK: &str = "mock";
pub const CURSOR: &str = "cursor";
pub const CLAUDE_CODE: &str = "claude-code";
pub const CODEX: &str = "codex";
pub const KILO_CODE: &str = "kilo-code";
pub const OPENCODE: &str = "opencode";
pub const COPILOT: &str = "copilot";
pub const QWEN_CODE: &str = "qwen-code";
pub const KIMI: &str = "kimi";
pub const GROK: &str = "grok";

/// How chat treats one connector. Change an arm to flip a CLI later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatReadOnlyStatus {
    /// A live write test blocked writes. Chat still uses a per-chat copy.
    Passed,
    /// Not shown to block writes. Chat stays on, in a per-chat copy.
    Untested,
    /// Chat does not start.
    Unavailable,
}

pub fn chat_read_only_status(connector: &str) -> ChatReadOnlyStatus {
    match connector {
        // Copilot: deny rules (real model). Qwen Code: tools removed. Kimi:
        // writes and commands refused by Coppice. The last two were checked
        // against a scripted model; enforcement is the CLI's, not the model's.
        // Grok: its read-only sandbox plus commands refused by Coppice (real
        // model). Codex: OS `--sandbox read-only` (real model, 0.163.0).
        // Cursor: per-run cli-config deny plus project `.cursor/cli.json`,
        // empty `.cursor/hooks.json`, and empty `.claude` settings overlays
        // (real model, cursor-agent 2026.10.22-27dcf5f).
        OPENCODE | MOCK | COPILOT | QWEN_CODE | KIMI | GROK | CODEX | CURSOR => {
            ChatReadOnlyStatus::Passed
        }
        CLAUDE_CODE | KILO_CODE => ChatReadOnlyStatus::Untested,
        _ => ChatReadOnlyStatus::Unavailable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectorDescriptor {
    /// Matches `[agent.connectors.<id>]` in config and `agents.connector`.
    pub id: &'static str,
    pub display_name: &'static str,
    /// `"mock"` for the built-in.
    pub binary: &'static str,
    pub install: InstallInfo,
    pub default_model_providers: &'static [&'static str],
    pub mcp_wiring: McpWiring,
    pub mcp_tool_names: ToolNameStyle,
    pub console: ConsoleKind,
    /// Format the connector's token usage arrives in.
    pub usage: UsageFormat,
    pub caps: Capabilities,
    /// Pinned flags, permission mode, and the minimum CLI version each flag needs.
    pub run_contract: RunContract,
    /// Oldest CLI version Coppice runs. Older versions fail at run start.
    pub min_version: Option<MinVersion>,
}

impl ConnectorDescriptor {
    /// The connector maps the agent's thinking level to a CLI flag.
    pub fn takes_thinking_level(&self) -> bool {
        self.run_contract.thinking_level.is_some()
    }

    /// Coppice can read token usage from this connector's output.
    pub fn reports_usage(&self) -> bool {
        self.usage != UsageFormat::None
    }
}

/// A version floor and why it exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinVersion {
    pub version: &'static str,
    pub reason: &'static str,
}

/// `Err` with a sentence for a detected version below the floor. An unknown
/// version is allowed: the run itself will show what goes wrong.
pub fn check_min_version(
    descriptor: &ConnectorDescriptor,
    detected: Option<&str>,
) -> Result<(), String> {
    let (Some(floor), Some(found)) = (descriptor.min_version, detected) else {
        return Ok(());
    };
    if version_at_least(found, floor.version) {
        return Ok(());
    }
    Err(format!(
        "Coppice needs {} {} or later, and this computer has {found}. {} Update it, then try again.",
        descriptor.display_name, floor.version, floor.reason
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallInfo {
    pub auth_hint: &'static str,
    /// Relative paths under $HOME that suggest auth is present.
    pub auth_paths: &'static [&'static str],
    /// Optional env vars that count as authenticated.
    pub auth_env: &'static [&'static str],
    /// Cheap local command run against the binary; empty means no probe.
    pub probe_args: &'static [&'static str],
    /// A successful probe proves auth (it needs credentials to succeed).
    pub probe_proves_auth: bool,
    /// Vendor install docs; empty for the built-in.
    pub docs_url: &'static str,
    /// Copy-ready terminal command when this CLI can report FoundNotSignedIn.
    pub sign_in_command: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum McpWiring {
    ClaudeJson,
    CursorHome,
    /// Passed in the ACP `session/new` request; nothing is written to disk.
    AcpSession,
    OpenCodeJson,
    KiloJson,
    CodexFlags,
    MockHttp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolNameStyle {
    /// `mcp__coppice__<tool>`
    McpDoubleUnderscore,
    /// `coppice-<tool>`
    Dash,
    /// `coppice_<tool>`
    Underscore,
    /// Separate `server` and `tool` fields.
    ServerToolFields,
    None,
}

/// A tool call routed through the Coppice gateway: a core tool (`plugin: None`)
/// or a plugin tool exposed as `<plugin>__<tool>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayTool {
    pub plugin: Option<String>,
    pub tool: String,
}

impl GatewayTool {
    /// Console label: `coppice · ticket_get` or `github · create_issue`.
    pub fn title(&self, server: &str) -> String {
        format!(
            "{} · {}",
            self.plugin.as_deref().unwrap_or(server),
            self.tool
        )
    }

    /// Core tool names never contain `__`, so the first one separates the plugin.
    fn from_exposed(exposed: &str) -> Option<Self> {
        if exposed.is_empty() {
            return None;
        }
        Some(match exposed.split_once("__") {
            Some((plugin, tool)) if !plugin.is_empty() && !tool.is_empty() => Self {
                plugin: Some(plugin.to_string()),
                tool: tool.to_string(),
            },
            _ => Self {
                plugin: None,
                tool: exposed.to_string(),
            },
        })
    }
}

/// Parse a connector's tool name for gateway `server` according to its style.
/// `ServerToolFields` connectors use [`gateway_tool_from_fields`] instead.
pub fn gateway_tool(style: ToolNameStyle, server: &str, name: &str) -> Option<GatewayTool> {
    let exposed = match style {
        ToolNameStyle::McpDoubleUnderscore => name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.strip_prefix(server))
            .and_then(|rest| rest.strip_prefix("__")),
        ToolNameStyle::Dash => name
            .strip_prefix(server)
            .and_then(|rest| rest.strip_prefix('-')),
        ToolNameStyle::Underscore => name
            .strip_prefix(server)
            .and_then(|rest| rest.strip_prefix('_')),
        ToolNameStyle::ServerToolFields | ToolNameStyle::None => None,
    }?;
    GatewayTool::from_exposed(exposed)
}

/// Gateway tool for connectors that report `server` and `tool` separately.
pub fn gateway_tool_from_fields(
    server: &str,
    field_server: &str,
    tool: &str,
) -> Option<GatewayTool> {
    if field_server != server {
        return None;
    }
    GatewayTool::from_exposed(tool)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleKind {
    OpenCodeSession,
    Structured,
    Plain,
}

/// Where a connector's output reports token usage. This names a wire format,
/// not a connector: connectors that speak the same protocol share one reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageFormat {
    /// Claude Code `--output-format stream-json` with `--include-partial-messages`.
    ClaudeStreamJson,
    /// Cursor `cursor-agent --output-format stream-json` terminal `result.usage`.
    CursorStreamJson,
    /// Codex `codex exec --json` `turn.completed.usage`.
    CodexJson,
    /// OpenCode ACP: `session/prompt` result `usage` plus `usage_update`.
    /// OpenCode-scoped until other ACP connectors opt in with their own captures.
    OpenCodeAcp,
    /// OpenCode `run --format json` `step_finish.part.tokens`.
    OpenCodeCliJson,
    /// Events already in Coppice's own usage shape (MockProvider fixtures).
    Normalized,
    /// No reader yet. Runs record no usage.
    None,
}

impl UsageFormat {
    /// What this format can report, or `None` when Coppice does not read it.
    /// These are facts about the wire format: one run may still leave out a
    /// count its format can report ("not reported"), while a count the
    /// coverage leaves out is never reported by any run of this format ("—").
    pub const fn coverage(self) -> Option<UsageCoverage> {
        match self {
            UsageFormat::ClaudeStreamJson => Some(UsageCoverage {
                granularity: CoverageGranularity::Request,
                model: ModelSource::PerRequest,
                fields: TokenFields::ALL,
                // The Agent tool result gives a subagent's total, never a breakdown.
                subagents: SubagentSource::TotalOnly,
                // Derived from each request's prompt; the size is never stated.
                context_window: ContextWindowSource::UsedOnly,
            }),
            // One `result.usage` per process, without a model. Its
            // `reasoningTokens` is not read: whether it sits inside
            // `outputTokens` is not established yet.
            UsageFormat::CursorStreamJson => Some(UsageCoverage {
                granularity: CoverageGranularity::RunTotalOnly,
                model: ModelSource::None,
                fields: TokenFields {
                    input: true,
                    cache_read: true,
                    cache_write: true,
                    output: true,
                    reasoning: false,
                },
                subagents: SubagentSource::None,
                context_window: ContextWindowSource::None,
            }),
            // One `turn.completed.usage` per turn. `input_tokens` includes
            // cached reads (checked on 0.163.0); the stream names no model
            // and no subagent usage.
            UsageFormat::CodexJson => Some(UsageCoverage {
                granularity: CoverageGranularity::Turn,
                model: ModelSource::None,
                fields: TokenFields::ALL,
                subagents: SubagentSource::None,
                context_window: ContextWindowSource::None,
            }),
            // One prompt-result `usage` per turn. `inputTokens` excludes
            // cache; optional `thoughtTokens` sit outside `outputTokens`.
            // `usage_update` carries used/size. No cache write, model, or
            // subagent token block (checked on OpenCode 2.0.20).
            UsageFormat::OpenCodeAcp => Some(UsageCoverage {
                granularity: CoverageGranularity::Turn,
                model: ModelSource::None,
                fields: TokenFields {
                    input: true,
                    cache_read: true,
                    cache_write: false,
                    output: true,
                    reasoning: true,
                },
                subagents: SubagentSource::None,
                context_window: ContextWindowSource::WithSize,
            }),
            // One `step_finish.part.tokens` per step. Cache is separate from
            // input; reasoning sits outside output. No model, context window,
            // or subagent tokens (checked on OpenCode 2.0.20).
            UsageFormat::OpenCodeCliJson => Some(UsageCoverage {
                granularity: CoverageGranularity::Turn,
                model: ModelSource::None,
                fields: TokenFields::ALL,
                subagents: SubagentSource::None,
                context_window: ContextWindowSource::None,
            }),
            // MockProvider fixtures may carry any normalized event.
            UsageFormat::Normalized => Some(UsageCoverage {
                granularity: CoverageGranularity::Request,
                model: ModelSource::PerRequest,
                fields: TokenFields::ALL,
                subagents: SubagentSource::Breakdown,
                context_window: ContextWindowSource::WithSize,
            }),
            UsageFormat::None => None,
        }
    }
}

/// What a usage format can report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCoverage {
    pub granularity: CoverageGranularity,
    pub model: ModelSource,
    pub fields: TokenFields,
    pub subagents: SubagentSource,
    pub context_window: ContextWindowSource,
}

/// The smallest unit a format reports usage for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CoverageGranularity {
    /// One LLM request.
    Request,
    /// One agent turn, which may span several requests.
    Turn,
    /// Only a total for the run.
    RunTotalOnly,
}

/// Where a format names the model that spent the tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelSource {
    /// On every request or turn.
    PerRequest,
    /// In a run total broken down by model.
    PerModelTotal,
    /// Once for the whole run.
    RunOnly,
    None,
}

/// Which token counts a format reports, in Coppice's meanings
/// (`TokenCounts`: input excludes cache; output includes reasoning).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenFields {
    pub input: bool,
    pub cache_read: bool,
    pub cache_write: bool,
    pub output: bool,
    pub reasoning: bool,
}

impl TokenFields {
    pub const ALL: TokenFields = TokenFields {
        input: true,
        cache_read: true,
        cache_write: true,
        output: true,
        reasoning: true,
    };
}

/// How a format reports subagents the connector spawned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentSource {
    /// Each subagent with its token counts.
    Breakdown,
    /// Each subagent with one total and no breakdown.
    TotalOnly,
    None,
}

/// Whether a format reports how full the model's context window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextWindowSource {
    /// Tokens in use and the window's size.
    WithSize,
    /// Tokens in use only.
    UsedOnly,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Adapter enforces a read-only allowlist when asked.
    pub read_only_tools: bool,
    /// Chat turns may resume the CLI session.
    pub chat_resume: bool,
    /// Adapter reports a session id while running.
    pub session_events: bool,
    /// `work_on_ticket` runs may resume a prior session id.
    pub run_resume: bool,
    /// Keeps a per-run server process the watchdog tracks.
    pub run_server: bool,
}

const CONNECTORS: &[ConnectorDescriptor] = &[
    #[cfg(feature = "mock")]
    ConnectorDescriptor {
        id: MOCK,
        display_name: "Mock",
        binary: "mock",
        install: InstallInfo {
            auth_hint: "built-in; no setup",
            auth_paths: &[],
            auth_env: &[],
            probe_args: &[],
            probe_proves_auth: false,
            docs_url: "",
            sign_in_command: None,
        },
        default_model_providers: &[],
        mcp_wiring: McpWiring::MockHttp,
        mcp_tool_names: ToolNameStyle::None,
        console: ConsoleKind::Plain,
        usage: UsageFormat::Normalized,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: false,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::MOCK,
        min_version: None,
    },
    ConnectorDescriptor {
        id: CURSOR,
        display_name: "Cursor",
        binary: "cursor-agent",
        install: InstallInfo {
            auth_hint: "cursor-agent login (copy URL)",
            auth_paths: &[".config/cursor/auth.json", ".cursor/auth.json"],
            auth_env: &[],
            probe_args: &["models"],
            probe_proves_auth: true,
            docs_url: "https://cursor.com/docs/cli/installation",
            sign_in_command: Some("cursor-agent login"),
        },
        default_model_providers: &["cursor"],
        mcp_wiring: McpWiring::CursorHome,
        mcp_tool_names: ToolNameStyle::Dash,
        console: ConsoleKind::Structured,
        usage: UsageFormat::CursorStreamJson,
        caps: Capabilities {
            // `--mode ask` blocks edit/apply, not shell writes. Read-only runs
            // write a per-run deny for Shell(*) and Write(**) and overlay
            // project `.cursor/cli.json`, empty `.cursor/hooks.json`, and
            // empty `.claude` settings so a repo allow or hook cannot
            // replace it.
            // Live probe passed on cursor-agent 2026.10.22-27dcf5f
            // (`server/tests/real_cursor.rs`).
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: true,
            run_server: false,
        },
        run_contract: run_contract::CURSOR,
        min_version: None,
    },
    ConnectorDescriptor {
        id: CLAUDE_CODE,
        display_name: "Claude Code",
        binary: "claude",
        install: InstallInfo {
            auth_hint: "ANTHROPIC_API_KEY or claude setup-token",
            auth_paths: &[".claude", ".config/claude"],
            auth_env: &["ANTHROPIC_API_KEY"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://docs.anthropic.com/en/docs/claude-code/setup",
            sign_in_command: Some("claude login"),
        },
        default_model_providers: &["sonnet", "opus", "haiku", "fable"],
        mcp_wiring: McpWiring::ClaudeJson,
        mcp_tool_names: ToolNameStyle::McpDoubleUnderscore,
        console: ConsoleKind::Structured,
        usage: UsageFormat::ClaudeStreamJson,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: true,
            run_server: false,
        },
        run_contract: run_contract::CLAUDE_CODE,
        min_version: Some(MinVersion {
            version: "2.0.0",
            reason: "Coppice uses Claude Code 2's settings and MCP flags (--setting-sources, --strict-mcp-config).",
        }),
    },
    ConnectorDescriptor {
        id: CODEX,
        display_name: "Codex",
        binary: "codex",
        install: InstallInfo {
            auth_hint: "codex login --device-auth",
            auth_paths: &[".codex"],
            auth_env: &["OPENAI_API_KEY"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://developers.openai.com/codex/cli",
            sign_in_command: Some("codex login --device-auth"),
        },
        default_model_providers: &["openai"],
        mcp_wiring: McpWiring::CodexFlags,
        mcp_tool_names: ToolNameStyle::ServerToolFields,
        console: ConsoleKind::Structured,
        usage: UsageFormat::CodexJson,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::CODEX,
        min_version: None,
    },
    ConnectorDescriptor {
        id: KILO_CODE,
        display_name: "Kilo Code",
        binary: "kilo",
        install: InstallInfo {
            auth_hint: "kilo auth / TUI /connect",
            auth_paths: &[".local/share/opencode", ".kilocode"],
            auth_env: &[],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://kilo.ai/docs/cli",
            sign_in_command: None,
        },
        default_model_providers: &[],
        mcp_wiring: McpWiring::KiloJson,
        // Unverified (no live CLI); follows its OpenCode fork. Only affects console labels.
        mcp_tool_names: ToolNameStyle::Underscore,
        console: ConsoleKind::Structured,
        usage: UsageFormat::None,
        caps: Capabilities {
            read_only_tools: false,
            // `kilo run --session <id>` continues that session and still takes
            // a message. `--format json` events include `sessionID`. Ticket
            // runs stay fresh (`run_resume` is off). Not checked against a
            // live `kilo` binary.
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::KILO_CODE,
        min_version: None,
    },
    ConnectorDescriptor {
        id: OPENCODE,
        display_name: "OpenCode",
        binary: "opencode",
        install: InstallInfo {
            auth_hint: "opencode auth login",
            // After login; do NOT list `.opencode` (install tree).
            auth_paths: &[".local/share/opencode"],
            auth_env: &[],
            probe_args: &["auth", "list"],
            probe_proves_auth: true,
            docs_url: "https://opencode.ai/docs/",
            sign_in_command: Some("opencode auth login"),
        },
        default_model_providers: &[],
        mcp_wiring: McpWiring::OpenCodeJson,
        mcp_tool_names: ToolNameStyle::Underscore,
        console: ConsoleKind::OpenCodeSession,
        // ACP coverage (descriptor default). CLI JSON runs override the hook
        // at the launch site with OpenCodeCliJson.
        usage: UsageFormat::OpenCodeAcp,
        caps: Capabilities {
            // Chat denies `edit`, `write`, and `bash` in the per-run config
            // and sets OPENCODE_DISABLE_PROJECT_CONFIG. Verified with OpenCode
            // 1.19.0: a project file that allows edit and bash could not create
            // a file or run a writing shell command. Without that env var, the
            // project file overrode the deny and both writes succeeded.
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: true,
        },
        run_contract: run_contract::OPENCODE,
        min_version: Some(MinVersion {
            version: "1.1.54",
            reason: "Earlier versions leave a copy of a native module in the shared temp folder on every start and never remove it.",
        }),
    },
    ConnectorDescriptor {
        id: COPILOT,
        display_name: "GitHub Copilot",
        binary: "copilot",
        install: InstallInfo {
            auth_hint: "Run copilot login, or set COPILOT_GITHUB_TOKEN",
            auth_paths: &[".copilot/config.json"],
            auth_env: &["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://docs.github.com/en/copilot/how-tos/copilot-cli",
            sign_in_command: None,
        },
        default_model_providers: &["copilot"],
        mcp_wiring: McpWiring::AcpSession,
        mcp_tool_names: ToolNameStyle::Dash,
        console: ConsoleKind::Structured,
        usage: UsageFormat::None,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::COPILOT,
        min_version: None,
    },
    ConnectorDescriptor {
        id: QWEN_CODE,
        display_name: "Qwen Code",
        binary: "qwen",
        install: InstallInfo {
            auth_hint: "Run qwen and sign in, or set OPENAI_API_KEY",
            auth_paths: &[".qwen/oauth_creds.json", ".qwen/settings.json"],
            auth_env: &["OPENAI_API_KEY", "DASHSCOPE_API_KEY"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://github.com/QwenLM/qwen-code",
            sign_in_command: None,
        },
        default_model_providers: &["qwen"],
        mcp_wiring: McpWiring::AcpSession,
        mcp_tool_names: ToolNameStyle::McpDoubleUnderscore,
        console: ConsoleKind::Structured,
        usage: UsageFormat::None,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::QWEN_CODE,
        min_version: None,
    },
    ConnectorDescriptor {
        id: KIMI,
        display_name: "Kimi Code",
        binary: "kimi",
        install: InstallInfo {
            auth_hint: "Run kimi login",
            auth_paths: &[],
            auth_env: &["KIMI_API_KEY"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://moonshotai.github.io/kimi-code/",
            sign_in_command: None,
        },
        default_model_providers: &["kimi"],
        mcp_wiring: McpWiring::AcpSession,
        mcp_tool_names: ToolNameStyle::McpDoubleUnderscore,
        console: ConsoleKind::Structured,
        usage: UsageFormat::None,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::KIMI,
        min_version: None,
    },
    ConnectorDescriptor {
        id: GROK,
        display_name: "Grok",
        binary: "grok",
        install: InstallInfo {
            auth_hint: "Run grok login",
            auth_paths: &[".grok/auth.json"],
            auth_env: &["XAI_API_KEY"],
            probe_args: &["--version"],
            probe_proves_auth: false,
            docs_url: "https://x.ai/cli",
            sign_in_command: Some("grok login"),
        },
        default_model_providers: &["grok"],
        mcp_wiring: McpWiring::AcpSession,
        mcp_tool_names: ToolNameStyle::McpDoubleUnderscore,
        console: ConsoleKind::Structured,
        usage: UsageFormat::None,
        caps: Capabilities {
            read_only_tools: true,
            chat_resume: true,
            session_events: true,
            run_resume: false,
            run_server: false,
        },
        run_contract: run_contract::GROK,
        min_version: None,
    },
];

/// Every known connector, in display order.
pub fn all() -> &'static [ConnectorDescriptor] {
    CONNECTORS
}

pub fn get(id: &str) -> Option<&'static ConnectorDescriptor> {
    CONNECTORS.iter().find(|d| d.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_not_signed_in_connectors_have_copy_ready_sign_in_commands() {
        assert_eq!(
            get(CURSOR).unwrap().install.sign_in_command,
            Some("cursor-agent login")
        );
        assert_eq!(
            get(CLAUDE_CODE).unwrap().install.sign_in_command,
            Some("claude login")
        );
        assert_eq!(
            get(CODEX).unwrap().install.sign_in_command,
            Some("codex login --device-auth")
        );
        assert_eq!(
            get(OPENCODE).unwrap().install.sign_in_command,
            Some("opencode auth login")
        );
        assert_eq!(get(GROK).unwrap().install.sign_in_command, Some("grok login"));
        assert_eq!(get(KILO_CODE).unwrap().install.sign_in_command, None);
    }

    #[test]
    fn version_floors_refuse_only_known_older_versions() {
        let claude = get(CLAUDE_CODE).unwrap();
        assert!(check_min_version(claude, Some("2.1.302")).is_ok());
        assert!(check_min_version(claude, Some("2.0.0")).is_ok());
        assert!(check_min_version(claude, None).is_ok());
        let err = check_min_version(claude, Some("1.0.88")).unwrap_err();
        assert!(err.starts_with("Coppice needs Claude Code 2.0.0 or later, and this computer has 1.0.88."), "{err}");
        let opencode = get(OPENCODE).unwrap();
        assert!(check_min_version(opencode, Some("1.1.53")).is_err());
        assert!(check_min_version(opencode, Some("2.0.20")).is_ok());
        assert!(check_min_version(get(CURSOR).unwrap(), Some("0.0.1")).is_ok());
    }
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_match_constants() {
        let ids: Vec<&str> = all().iter().map(|d| d.id).collect();
        let unique: HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate connector ids: {ids:?}");
        #[cfg(feature = "mock")]
        let expected = vec![
            MOCK, CURSOR, CLAUDE_CODE, CODEX, KILO_CODE, OPENCODE, COPILOT, QWEN_CODE, KIMI, GROK,
        ];
        #[cfg(not(feature = "mock"))]
        let expected = vec![
            CURSOR, CLAUDE_CODE, CODEX, KILO_CODE, OPENCODE, COPILOT, QWEN_CODE, KIMI, GROK,
        ];
        assert_eq!(ids, expected);
        assert_eq!(
            [MOCK, CLAUDE_CODE, CURSOR, CODEX, KILO_CODE, OPENCODE, COPILOT, QWEN_CODE, KIMI, GROK],
            [
                "mock",
                "claude-code",
                "cursor",
                "codex",
                "kilo-code",
                "opencode",
                "copilot",
                "qwen-code",
                "kimi",
                "grok"
            ]
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn assert_row(
        id: &str,
        wiring: McpWiring,
        names: ToolNameStyle,
        console: ConsoleKind,
        read_only_tools: bool,
        chat_resume: bool,
        session_events: bool,
        run_resume: bool,
        run_server: bool,
    ) {
        let d = get(id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(d.mcp_wiring, wiring, "{id} mcp_wiring");
        assert_eq!(d.mcp_tool_names, names, "{id} mcp_tool_names");
        assert_eq!(d.console, console, "{id} console");
        assert_eq!(
            d.caps,
            Capabilities {
                read_only_tools,
                chat_resume,
                session_events,
                run_resume,
                run_server,
            },
            "{id} caps"
        );
        // Only Claude Code maps the thinking level to a flag so far.
        assert_eq!(
            d.takes_thinking_level(),
            id == CLAUDE_CODE,
            "{id} thinking level"
        );
        // Claude Code, Cursor, Codex and OpenCode (ACP) have usage readers;
        // the mock replays normalized events. OpenCode CLI JSON overrides
        // the hook at its launch site.
        let usage = match id {
            CLAUDE_CODE => UsageFormat::ClaudeStreamJson,
            CURSOR => UsageFormat::CursorStreamJson,
            CODEX => UsageFormat::CodexJson,
            OPENCODE => UsageFormat::OpenCodeAcp,
            MOCK => UsageFormat::Normalized,
            _ => UsageFormat::None,
        };
        assert_eq!(d.usage, usage, "{id} usage");
        assert_eq!(
            d.reports_usage(),
            usage != UsageFormat::None,
            "{id} reports usage"
        );
    }

    #[test]
    fn baseline_capabilities() {
        use ConsoleKind::*;
        use McpWiring::*;
        use ToolNameStyle::*;
        #[cfg(feature = "mock")]
        assert_row(
            MOCK,
            MockHttp,
            ToolNameStyle::None,
            Plain,
            true,
            true,
            false,
            false,
            false,
        );
        assert_row(
            CLAUDE_CODE,
            ClaudeJson,
            McpDoubleUnderscore,
            Structured,
            true,
            true,
            true,
            true,
            false,
        );
        assert_row(
            CURSOR, CursorHome, Dash, Structured, true, true, true, true, false,
        );
        assert_row(
            CODEX,
            CodexFlags,
            ServerToolFields,
            Structured,
            true,
            true,
            true,
            false,
            false,
        );
        assert_row(
            KILO_CODE, KiloJson, Underscore, Structured, false, true, true, false, false,
        );
        assert_row(
            OPENCODE,
            OpenCodeJson,
            Underscore,
            OpenCodeSession,
            true,
            true,
            true,
            false,
            true,
        );
    }

    /// `web/src/lib/schemas/connector.ts` parses these exact strings.
    fn core(tool: &str) -> Option<GatewayTool> {
        Some(GatewayTool {
            plugin: None,
            tool: tool.to_string(),
        })
    }

    fn plugin(plugin: &str, tool: &str) -> Option<GatewayTool> {
        Some(GatewayTool {
            plugin: Some(plugin.to_string()),
            tool: tool.to_string(),
        })
    }

    #[test]
    fn gateway_tool_per_style() {
        use ToolNameStyle::*;
        assert_eq!(
            gateway_tool(McpDoubleUnderscore, "coppice", "mcp__coppice__ticket_get"),
            core("ticket_get")
        );
        assert_eq!(
            gateway_tool(
                McpDoubleUnderscore,
                "coppice",
                "mcp__coppice__github__create_issue"
            ),
            plugin("github", "create_issue")
        );
        assert_eq!(
            gateway_tool(McpDoubleUnderscore, "coppice", "mcp__other__x"),
            Option::None
        );
        assert_eq!(
            gateway_tool(Dash, "coppice", "coppice-ticket_get"),
            core("ticket_get")
        );
        assert_eq!(
            gateway_tool(Underscore, "coppice", "coppice_github__create_issue"),
            plugin("github", "create_issue")
        );
        assert_eq!(
            gateway_tool(Underscore, "coppice", "coppice_"),
            Option::None
        );
        for name in [
            "mcp__coppice__ticket_get",
            "coppice-ticket_get",
            "coppice_ticket_get",
        ] {
            assert_eq!(gateway_tool(None, "coppice", name), Option::None);
            assert_eq!(
                gateway_tool(ServerToolFields, "coppice", name),
                Option::None
            );
        }
        for style in [
            McpDoubleUnderscore,
            Dash,
            Underscore,
            ServerToolFields,
            None,
        ] {
            assert_eq!(gateway_tool(style, "coppice", "Bash"), Option::None);
        }
    }

    #[test]
    fn gateway_tool_from_fields_codex() {
        assert_eq!(
            gateway_tool_from_fields("coppice", "coppice", "github__create_issue"),
            plugin("github", "create_issue")
        );
        assert_eq!(
            gateway_tool_from_fields("coppice", "coppice", "ticket_get"),
            core("ticket_get")
        );
        assert_eq!(
            gateway_tool_from_fields("coppice", "other", "github__create_issue"),
            Option::None
        );
    }

    #[test]
    fn title_format() {
        assert_eq!(
            core("ticket_get").unwrap().title("coppice"),
            "coppice · ticket_get"
        );
        assert_eq!(
            plugin("github", "create_issue").unwrap().title("coppice"),
            "github · create_issue"
        );
    }

    #[test]
    fn get_unknown_is_none() {
        assert!(get("nope").is_none());
        assert!(get("").is_none());
        assert!(get("Cursor").is_none());
    }

    /// Streaming CLIs reap a leftover process after the result. OpenCode stops
    /// its serve process itself. Mock does not spawn one. Codex keeps the
    /// server cwd and passes the worktree with `-C`.
    #[test]
    fn run_contract_follows_the_descriptor() {
        for id in [CLAUDE_CODE, CODEX, CURSOR, KILO_CODE] {
            let contract = get(id).unwrap().run_contract;
            assert!(contract.result_before_exit, "{id}");
        }
        for id in [CLAUDE_CODE, CURSOR, KILO_CODE] {
            assert!(
                get(id).unwrap().run_contract.process_cwd_is_worktree,
                "{id}"
            );
        }
        assert!(!get(CODEX).unwrap().run_contract.process_cwd_is_worktree);
        let opencode = get(OPENCODE).unwrap().run_contract;
        assert!(!opencode.result_before_exit);
        assert!(!opencode.process_cwd_is_worktree);
        assert!(opencode.permission_mode.write.is_empty());
        #[cfg(feature = "mock")]
        {
            let mock = get(MOCK).unwrap().run_contract;
            assert!(!mock.result_before_exit);
            assert!(mock.leading.is_empty());
        }
    }
}
