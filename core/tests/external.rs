//! Synthetic external-session policy. These tests never open an owner knowledge base.

use pith_core::external::{
    feature_compiled, kb_identity, transport_enabled, ClientIdentity, GrantSpec, Runtime,
    SESSION_MAX_SECS,
};
use pith_core::kb::Kb;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn ids(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn spec(kb: &Kb, client: &ClientIdentity, now: i64) -> GrantSpec {
    GrantSpec {
        client: client.clone(),
        kb: kb_identity(kb),
        projects: ids(&["project/topup"]),
        operations: ids(&["get_entity", "query_facts"]),
        fields: ids(&["id", "name", "status"]),
        expires: now + 3_600,
        revision: "rev-1".into(),
    }
}

struct Fixture {
    _store: TempDir,
    _kb_dir: TempDir,
    kb: Kb,
    runtime: Runtime,
    client: ClientIdentity,
    now: i64,
}

impl Fixture {
    fn open() -> Self {
        let store = TempDir::new().unwrap();
        let kb_dir = TempDir::new().unwrap();
        let kb = Kb::init(&kb_dir.path().join("kb"), "Minh", &[]).unwrap();
        let mut runtime = Runtime::open(store.path().join("external")).unwrap();
        runtime.set_feature_enabled(true);
        runtime.bind_owner_kb(&kb);
        Self {
            _store: store,
            _kb_dir: kb_dir,
            kb,
            runtime,
            client: ClientIdentity::new("synthetic-client").unwrap(),
            now: 1_000,
        }
    }

    fn grant_and_pair(&mut self) {
        self.runtime
            .issue_grant(spec(&self.kb, &self.client, self.now), self.now)
            .unwrap();
        self.pair();
    }

    fn pair(&mut self) {
        let channel = self.runtime.begin_pairing(&self.client).unwrap();
        let capability = self.runtime.read_pairing_channel(&channel).unwrap();
        self.runtime
            .complete_pairing(
                &capability,
                &self.client,
                Some("Friendly Display Name"),
                self.now,
            )
            .unwrap();
    }

    fn kb_id(&self) -> String {
        kb_identity(&self.kb)
    }
}

#[test]
fn transport_stays_disabled() {
    assert!(!transport_enabled());
}

#[test]
fn default_deny_without_grant() {
    let mut fixture = Fixture::open();
    assert!(fixture
        .runtime
        .begin_query(&fixture.client, &fixture.kb_id(), "get_entity", fixture.now)
        .is_err());
    assert!(!fixture.runtime.status(fixture.now).available);
}

#[test]
fn default_feature_off_denies_dispatch() {
    let store = TempDir::new().unwrap();
    let kb_dir = TempDir::new().unwrap();
    let kb = Kb::init(&kb_dir.path().join("kb"), "Minh", &[]).unwrap();
    let mut runtime = Runtime::open(store.path().join("external")).unwrap();
    if !feature_compiled() {
        assert!(!runtime.feature_enabled());
    }
    runtime.bind_owner_kb(&kb);
    let client = ClientIdentity::new("synthetic-client").unwrap();
    let now = 1_000;
    runtime.issue_grant(spec(&kb, &client, now), now).unwrap();
    let channel = runtime.begin_pairing(&client).unwrap();
    let capability = runtime.read_pairing_channel(&channel).unwrap();
    runtime
        .complete_pairing(&capability, &client, None, now)
        .unwrap();
    runtime.set_feature_enabled(false);
    assert!(!runtime.feature_enabled());
    let channel = runtime.begin_pairing(&client).unwrap();
    let capability = runtime.read_pairing_channel(&channel).unwrap();
    runtime
        .complete_pairing(&capability, &client, None, now)
        .unwrap();
    assert!(runtime
        .begin_query(&client, &kb_identity(&kb), "get_entity", now)
        .is_err());
    assert!(!transport_enabled());
}

#[test]
fn set_feature_enabled_false_denies_dispatch() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    fixture.runtime.set_feature_enabled(false);
    assert!(!fixture.runtime.feature_enabled());
    fixture.pair();
    assert!(fixture
        .runtime
        .begin_query(&fixture.client, &fixture.kb_id(), "get_entity", fixture.now)
        .is_err());
}

#[test]
fn topup_grant_does_not_include_gift_or_later_projects() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    assert!(fixture.runtime.allows_project("project/topup"));
    assert!(!fixture.runtime.allows_project("project/gift"));
    assert!(!fixture.runtime.allows_project("project/new"));
    assert!(!fixture.runtime.allows_operation("read_note"));
    assert!(!fixture.runtime.allows_operation("write_fact"));
}

#[test]
fn display_name_is_not_identity() {
    let mut fixture = Fixture::open();
    fixture
        .runtime
        .issue_grant(spec(&fixture.kb, &fixture.client, fixture.now), fixture.now)
        .unwrap();
    let channel = fixture.runtime.begin_pairing(&fixture.client).unwrap();
    let capability = fixture.runtime.read_pairing_channel(&channel).unwrap();
    let impostor = ClientIdentity::new("other-client").unwrap();
    assert!(fixture
        .runtime
        .complete_pairing(
            &capability,
            &impostor,
            Some(fixture.client.as_str()),
            fixture.now
        )
        .is_err());
}

#[test]
fn restart_drops_the_session() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let store = fixture.runtime_store();
    let kb = fixture.kb.clone();
    let client = fixture.client.clone();
    let now = fixture.now;
    drop(fixture.runtime);

    let mut restarted = Runtime::open(&store).unwrap();
    restarted.set_feature_enabled(true);
    restarted.bind_owner_kb(&kb);
    assert!(restarted.grant().is_some());
    assert!(restarted.status(now).sessions.is_empty());
    assert!(restarted
        .begin_query(&client, &kb_identity(&kb), "get_entity", now)
        .is_err());
}

#[test]
fn replayed_pairing_is_denied() {
    let mut fixture = Fixture::open();
    fixture
        .runtime
        .issue_grant(spec(&fixture.kb, &fixture.client, fixture.now), fixture.now)
        .unwrap();
    let channel = fixture.runtime.begin_pairing(&fixture.client).unwrap();
    let capability = fixture.runtime.read_pairing_channel(&channel).unwrap();
    fixture
        .runtime
        .complete_pairing(&capability, &fixture.client, None, fixture.now)
        .unwrap();
    assert!(fixture
        .runtime
        .complete_pairing(&capability, &fixture.client, None, fixture.now)
        .is_err());
}

#[test]
fn wrong_client_is_denied() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let other = ClientIdentity::new("other-client").unwrap();
    assert!(fixture
        .runtime
        .begin_query(&other, &fixture.kb_id(), "get_entity", fixture.now)
        .is_err());
}

#[test]
fn kb_replacement_revokes_the_session() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let root = fixture.kb.root.clone();
    fs::remove_dir_all(&root).unwrap();
    let replacement = Kb::init(&root, "Lan", &[]).unwrap();
    fixture.runtime.bind_owner_kb(&replacement);
    assert!(fixture.runtime.status(fixture.now).sessions.is_empty());
    assert!(fixture
        .runtime
        .begin_query(
            &fixture.client,
            &kb_identity(&replacement),
            "get_entity",
            fixture.now
        )
        .is_err());
    assert_ne!(kb_identity(&replacement), fixture.kb_id());
}

#[test]
fn revoke_mid_query_purges_pending_output() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let handle = fixture
        .runtime
        .begin_query(
            &fixture.client,
            &fixture.kb_id(),
            "query_facts",
            fixture.now,
        )
        .unwrap();
    fixture.runtime.revoke();
    assert!(fixture.runtime.finish_query(handle, fixture.now).is_err());
    assert!(fixture.runtime.pending_purged());
    assert!(fixture.runtime.status(fixture.now).sessions.is_empty());
}

#[test]
fn lock_permission_edit_and_shutdown_revoke() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    fixture.runtime.lock();
    assert!(fixture.runtime.status(fixture.now).sessions.is_empty());

    fixture.runtime.unlock();
    fixture.pair();
    fixture
        .runtime
        .issue_grant(spec(&fixture.kb, &fixture.client, fixture.now), fixture.now)
        .unwrap();
    assert!(fixture.runtime.status(fixture.now).sessions.is_empty());

    fixture.pair();
    fixture.runtime.shutdown();
    assert!(fixture.runtime.status(fixture.now).sessions.is_empty());
    assert!(fixture.runtime.pending_purged());
}

#[test]
fn session_maximum_is_fifteen_minutes() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let session = fixture
        .runtime
        .status(fixture.now)
        .sessions
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(session.recipient, fixture.client.as_str());
    assert_eq!(session.fields, vec!["id", "name", "status"]);
    assert_eq!(session.expires, fixture.now + SESSION_MAX_SECS);
    assert!(fixture
        .runtime
        .begin_query(
            &fixture.client,
            &fixture.kb_id(),
            "get_entity",
            fixture.now + SESSION_MAX_SECS
        )
        .is_err());
}

#[test]
fn live_session_authorizes_then_rechecks_output() {
    let mut fixture = Fixture::open();
    fixture.grant_and_pair();
    let handle = fixture
        .runtime
        .begin_query(&fixture.client, &fixture.kb_id(), "get_entity", fixture.now)
        .unwrap();
    fixture.runtime.finish_query(handle, fixture.now).unwrap();
    assert!(fixture.runtime.pending_purged());
}

impl Fixture {
    fn runtime_store(&self) -> std::path::PathBuf {
        self._store.path().join("external")
    }
}
