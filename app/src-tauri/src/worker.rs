//! The in-process filer. `run_worker` holds `.pith/worker.lock` until the
//! process exits, so a second start returns immediately.

use anyhow::Result;
use pith_core::config::Config;
use pith_core::kb::Kb;
use pith_core::llm::model_from_config;
#[cfg(test)]
use pith_core::llm::Model;
use std::sync::mpsc;
use std::time::Duration;

/// What the window thread used to run with a fixed model. Tests still call it
/// to prove a second worker is refused.
#[cfg(test)]
pub fn start_worker(kb: &Kb, model: &dyn Model, cfg: &Config) -> Result<()> {
    pith_core::filer::run_worker(kb, model, cfg)
}

/// Start the live filer: each poll reloads config and the connector.
pub fn start_worker_live(kb: &Kb) -> Result<()> {
    pith_core::filer::run_worker_live(kb)
}

/// Start the worker once. `(false, Some(msg))` is a second instance or a
/// startup failure; the window stays up either way.
pub fn launch_worker(kb: &Kb) -> (bool, Option<String>) {
    let cfg = match Config::load_from(&Config::path()) {
        Ok(cfg) => cfg,
        Err(e) => return (false, Some(format!("{e:#}"))),
    };
    if let Err(e) = model_from_config(&cfg) {
        return (false, Some(format!("{e:#}")));
    }
    let kb = kb.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(start_worker_live(&kb));
    });
    // Silence for a second means the thread got past the lock and into the
    // poll loop. Lock failure returns before that loop.
    match rx.recv_timeout(Duration::from_secs(1)) {
        Ok(Err(e)) => (false, Some(format!("{e:#}"))),
        Ok(Ok(())) => (false, Some("worker stopped".into())),
        Err(mpsc::RecvTimeoutError::Timeout) => (true, None),
        Err(mpsc::RecvTimeoutError::Disconnected) => (false, Some("worker thread stopped".into())),
    }
}

/// Filing state the window keeps. A failed start is retried when the connector
/// changes; a running worker reloads config on the next poll.
#[derive(Debug, Default)]
pub struct FilingWorker {
    pub running: bool,
    pub starting: bool,
    pub error: Option<String>,
}

impl FilingWorker {
    /// Start filing if it is not already running. Safe to call after onboarding
    /// or Settings saves a connector.
    pub fn ensure(&mut self, kb: &Kb) {
        if self.running || self.starting {
            return;
        }
        self.starting = true;
        let (running, error) = launch_worker(kb);
        if let Some(message) = &error {
            eprintln!("pith worker: {message}");
        }
        self.starting = false;
        self.running = running;
        self.error = error;
    }
}

#[cfg(test)]
mod tests {
    use super::{start_worker, FilingWorker};
    use pith_core::config::{Config, Provider};
    use pith_core::filer;
    use pith_core::kb::Kb;
    use pith_core::llm::replay::Replay;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static ENV: Mutex<()> = Mutex::new(());

    #[test]
    fn second_worker_refused() {
        let _env = ENV.lock().unwrap();
        // Same entry the window thread calls (`launch_worker` → `start_worker`).
        let dir = tempfile::tempdir().unwrap();
        let aliases = Vec::<String>::new();
        let kb = Kb::init(dir.path(), "Minh", &aliases).unwrap();
        let _held = filer::acquire_worker_lock(&kb).unwrap();
        let replay = Replay::from_dir(&dir.path().join("missing-recordings"));
        let started = Instant::now();
        let err = start_worker(&kb, &replay, &Config::default()).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "run_worker stayed in the poll loop"
        );
        assert!(err.to_string().contains("already running"), "{err}");
    }

    /// Fresh install: default connector is missing, onboarding picks Codex,
    /// filing starts without restarting Pith.
    #[cfg(unix)]
    #[test]
    fn onboarding_codex_starts_filing_without_restart() {
        use std::os::unix::fs::PermissionsExt;

        let _env = ENV.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let codex = bin.join("codex");
        std::fs::write(
            &codex,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'codex-cli 0.179.0'; exit 0; fi\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        let config_home = home.path().join("config");
        std::fs::create_dir_all(config_home.join("pith")).unwrap();

        let old_home = std::env::var_os("HOME");
        let old_xdg = std::env::var_os("XDG_CONFIG_HOME");
        let old_path = std::env::var_os("PATH");
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", &config_home);
        // Keep git and other system tools; put the fake `codex` first.
        let mut path = bin.clone().into_os_string();
        if let Some(old) = &old_path {
            path.push(":");
            path.push(old);
        }
        std::env::set_var("PATH", path);

        let result = std::panic::catch_unwind(|| {
            let kb_dir = home.path().join("kb");
            std::fs::create_dir_all(&kb_dir).unwrap();
            let kb = Kb::init(&kb_dir, "Minh", &[]).unwrap();

            // First-run default is Claude Code, which is not on this PATH.
            let mut filing = FilingWorker::default();
            filing.ensure(&kb);
            assert!(
                !filing.running,
                "filing should not start with no usable connector: {:?}",
                filing.error
            );
            assert!(filing.error.is_some(), "stopped state needs an error");

            // Onboarding saves Codex, then filing must start without a restart.
            let cfg = Config {
                provider: Provider::Connector {
                    id: "codex".into(),
                    model: None,
                },
                ..Config::default()
            };
            cfg.save_to(&Config::path()).unwrap();
            filing.ensure(&kb);
            assert!(
                filing.running,
                "filing should run after Codex is selected: {:?}",
                filing.error
            );
            assert!(filing.error.is_none(), "{:?}", filing.error);
        });

        restore_env("HOME", old_home);
        restore_env("XDG_CONFIG_HOME", old_xdg);
        restore_env("PATH", old_path);
        result.unwrap();
    }

    fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}
