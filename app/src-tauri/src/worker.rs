//! The in-process filer. `run_worker` holds `.pith/worker.lock` until the
//! process exits, so a second start returns immediately.

use anyhow::Result;
use pith_core::config::Config;
use pith_core::kb::Kb;
use pith_core::llm::{model_from_config, Model};
use std::sync::mpsc;
use std::time::Duration;

/// What the window thread runs. The lock error comes back at once; the success
/// path takes the lock and does not return.
pub fn start_worker(kb: &Kb, model: &dyn Model, cfg: &Config) -> Result<()> {
    pith_core::filer::run_worker(kb, model, cfg)
}

/// Start the worker once. `(false, Some(msg))` is a second instance or a
/// startup failure; the window stays up either way.
pub fn launch_worker(kb: &Kb) -> (bool, Option<String>) {
    let cfg = match Config::load_from(&Config::path()) {
        Ok(cfg) => cfg,
        Err(e) => return (false, Some(format!("{e:#}"))),
    };
    let model = match model_from_config(&cfg) {
        Ok(model) => model,
        Err(e) => return (false, Some(format!("{e:#}"))),
    };
    let kb = kb.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(start_worker(&kb, model.as_ref(), &cfg));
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

#[cfg(test)]
mod tests {
    use super::start_worker;
    use pith_core::config::Config;
    use pith_core::filer;
    use pith_core::kb::Kb;
    use pith_core::llm::replay::Replay;
    use std::time::{Duration, Instant};

    #[test]
    fn second_worker_refused() {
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
}
