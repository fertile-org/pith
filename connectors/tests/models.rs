//! Model listing against captured CLI catalogs.
//!
//! The Codex fixture is `codex debug models --bundled` from codex-cli 0.179.0.
//! That catalog is about 1 MiB because every entry carries its instruction
//! template; listing must keep the whole JSON, not the 128 KiB ask-reply cap.
#![cfg(unix)]

use coppice_connectors::ConnectorModel;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel)
}

struct Fake {
    _dir: tempfile::TempDir,
    bin: PathBuf,
}

impl Fake {
    fn catalog(version_line: &str, match_args: &str, fixture_path: &Path) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-cli");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo '{version_line}'; exit 0; fi\n\
             if {match_args}; then cat '{path}'; exit 0; fi\n\
             echo \"unexpected args: $*\" >&2; exit 1\n",
            path = fixture_path.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fake { _dir: dir, bin }
    }

    fn model(&self, id: &str) -> ConnectorModel {
        ConnectorModel::with_binary(id, self.bin.clone(), None, TIMEOUT).unwrap()
    }
}

#[test]
fn lists_codex_models_from_the_captured_0_179_catalog() {
    let path = fixture("models/codex-0.179.0-debug-models.json");
    let bytes = std::fs::metadata(&path).unwrap().len();
    assert!(
        bytes > 128 * 1024,
        "fixture must exceed the ask-reply cap so this stays a regression: {bytes}"
    );
    let fake = Fake::catalog(
        "codex-cli 0.179.0",
        "[ \"$1\" = \"debug\" ] && [ \"$2\" = \"models\" ]",
        &path,
    );
    let models = fake.model("codex").models().expect("codex models");
    assert!(
        models.iter().any(|id| id == "gpt-5.5"),
        "listed models: {models:?}"
    );
    assert!(
        models.iter().any(|id| id == "gpt-6.3-astra"),
        "listed models: {models:?}"
    );
    assert!(
        !models.iter().any(|id| id == "codex-auto-review"),
        "hidden catalog rows must stay out: {models:?}"
    );
    assert!(
        !models.iter().any(|id| id.starts_with("azure/")),
        "openai picker must skip azure slugs: {models:?}"
    );
}

#[test]
fn lists_claude_code_models_from_the_curated_catalog() {
    // Claude Code has no live CLI catalog; Coppice uses the same curated IDs.
    let fake = Fake::catalog("2.1.0 (Claude Code)", "false", Path::new("/dev/null"));
    let models = fake.model("claude-code").models().expect("claude models");
    assert!(
        models.iter().any(|id| id == "claude-sonnet-5-5"),
        "{models:?}"
    );
    assert!(
        models.iter().any(|id| id == "claude-opus-5-5"),
        "{models:?}"
    );
    assert!(
        models.iter().any(|id| id == "claude-haiku-5-5"),
        "{models:?}"
    );
    assert!(
        models.iter().any(|id| id == "claude-fable-5-2"),
        "{models:?}"
    );
}

#[test]
fn lists_opencode_models_from_the_captured_cli_catalog() {
    let path = fixture("models/opencode-1.19.6-models.txt");
    let fake = Fake::catalog("1.19.6", "[ \"$1\" = \"models\" ]", &path);
    let models = fake.model("opencode").models().expect("opencode models");
    assert!(
        models.iter().any(|id| id == "opencode/big-pickle"),
        "{models:?}"
    );
}

#[test]
fn lists_kilo_models_from_the_captured_cli_catalog() {
    let path = fixture("models/kilo-7.11.3-models.txt");
    let fake = Fake::catalog("7.11.3", "[ \"$1\" = \"models\" ]", &path);
    let models = fake.model("kilo-code").models().expect("kilo models");
    // Coppice strips the `kilo/` prefix; `--model` wants `provider/model`.
    assert!(
        models
            .iter()
            .any(|id| id == "~anthropic/claude-sonnet-latest"),
        "{models:?}"
    );
    assert!(
        !models.iter().any(|id| id.starts_with("kilo/")),
        "picker IDs must be the --model value, not the raw CLI line: {models:?}"
    );
}
