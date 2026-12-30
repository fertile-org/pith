//! Bind an explicit device-local grant to one foreground session.
//!
//! Access requires an owner-issued grant. Client identity comes from the local
//! pairing launch, never from a display name. Sessions stay in memory, last at
//! most 15 minutes, and die on revoke, expiry, KB change, lock, or shutdown.

use crate::external::audit::{self, AuditEntry};
use crate::external::redact::{
    entity_payload, fact_payload, parse_read, QueryCursor, ReadCall, ReadError,
};
use crate::investigation::tools::{granted_entity, granted_facts, page_granted_facts};
use crate::kb::Kb;
use crate::memory::{snapshot_revision, Memory};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Proposed foreground session maximum.
pub const SESSION_MAX_SECS: i64 = 15 * 60;

/// First approved read operations. Writes stay unavailable.
pub const READ_OPERATIONS: &[&str] = &["get_entity", "query_facts"];

/// Per-request wall-time bound.
pub const WALL_TIME: Duration = Duration::from_secs(15);

/// Foreground stdio session wall-time bound, matching the session maximum.
pub const SESSION_WALL_TIME: Duration = Duration::from_secs(SESSION_MAX_SECS as u64);

const GRANT_FILE: &str = "grant.json";
const CHANNEL_FILE: &str = "pairing.cap";

/// Session is live only while unexpired and issued in the current revoke epoch.
fn live(now: i64, expires: i64, issued_epoch: u64, current_epoch: u64) -> bool {
    now < expires && issued_epoch == current_epoch
}

/// Bound one response and the recent request rate.
pub(crate) fn within(rows: usize, bytes: usize, calls_this_minute: usize) -> bool {
    rows <= 20 && bytes <= 32768 && calls_this_minute <= 30
}

/// Compiled `external-memory` feature. Default builds leave this off.
pub fn feature_compiled() -> bool {
    cfg!(feature = "external-memory")
}

/// Local pairing can bind a synthetic launch. A reviewed real-client binding is
/// still unavailable, so callers must keep transport disabled.
pub fn binding_available() -> bool {
    true
}

/// Real-client binding is still unavailable, so advertised transport stays off.
/// Feature builds may compile the local stdio entry; default builds do not.
pub fn transport_enabled() -> bool {
    false
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Canonical KB identity: resolved folder plus the device id created with it.
pub fn kb_identity(kb: &Kb) -> String {
    let root = kb.root.canonicalize().unwrap_or_else(|_| kb.root.clone());
    format!("{}#{}", root.display(), kb.device)
}

/// Verified client handle from the pairing launch. Display names are not identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientIdentity(String);

impl ClientIdentity {
    pub fn new(handle: impl Into<String>) -> Result<Self> {
        let handle = handle.into();
        let trimmed = handle.trim();
        if trimmed.is_empty() {
            bail!("client identity must not be empty");
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Owner-issued, device-local grant. Newly added projects are absent until named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub client: ClientIdentity,
    pub kb: String,
    pub projects: BTreeSet<String>,
    pub operations: BTreeSet<String>,
    pub fields: BTreeSet<String>,
    pub expires: i64,
    pub revision: String,
}

/// Fields the owner must name. Empty project or field lists are rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSpec {
    pub client: ClientIdentity,
    pub kb: String,
    pub projects: BTreeSet<String>,
    pub operations: BTreeSet<String>,
    pub fields: BTreeSet<String>,
    pub expires: i64,
    pub revision: String,
}

/// Owner-visible session row. Recipient is the verified client handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionView {
    pub recipient: String,
    pub kb: String,
    pub projects: Vec<String>,
    pub operations: Vec<String>,
    pub fields: Vec<String>,
    pub expires: i64,
    pub revision: String,
}

/// Settings payload. Unavailable unless a grant exists. Transport stays off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalStatus {
    pub available: bool,
    pub transport_enabled: bool,
    pub binding_available: bool,
    pub feature_enabled: bool,
    pub sessions: Vec<SessionView>,
    pub approved_fields: Vec<String>,
    pub recipient: Option<String>,
}

/// Unavailable and denied share one error so a client cannot probe hidden state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deny;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryHandle(u64);

#[derive(Debug, Clone)]
struct ActiveSession {
    client: ClientIdentity,
    kb: String,
    projects: BTreeSet<String>,
    operations: BTreeSet<String>,
    fields: BTreeSet<String>,
    expires: i64,
    revision: String,
    epoch: u64,
}

#[derive(Clone)]
struct Pairing {
    expected: ClientIdentity,
    capability: Vec<u8>,
    channel: PathBuf,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("expected", &self.expected)
            .field("capability", &"<redacted>")
            .field("channel", &self.channel)
            .finish()
    }
}

#[derive(Debug, Clone)]
struct PendingQuery {
    handle: QueryHandle,
    client: ClientIdentity,
    operation: String,
}

/// Process-local grant, pairing, and the single foreground session.
#[derive(Debug)]
pub struct Runtime {
    store: PathBuf,
    grant: Option<Grant>,
    session: Option<ActiveSession>,
    pairing: Option<Pairing>,
    pending: Option<PendingQuery>,
    stream_open: bool,
    epoch: u64,
    next_query: u64,
    owner_kb: Option<String>,
    owner_open: bool,
    locked: bool,
    feature_enabled: bool,
    handles: BTreeMap<String, String>,
    opaque: BTreeMap<String, String>,
    cursors: BTreeMap<String, QueryCursor>,
    next_opaque: u64,
    call_times: Vec<i64>,
    audit: Vec<AuditEntry>,
}

impl Runtime {
    /// In-memory runtime for tests. Grants stay in `store` and never enter Git.
    pub fn open(store: impl Into<PathBuf>) -> Result<Self> {
        let store = store.into();
        fs::create_dir_all(&store).with_context(|| format!("creating {}", store.display()))?;
        restrict_dir(&store)?;
        let mut runtime = Self {
            store,
            grant: None,
            session: None,
            pairing: None,
            pending: None,
            stream_open: false,
            epoch: 1,
            next_query: 1,
            owner_kb: None,
            owner_open: false,
            locked: false,
            feature_enabled: feature_compiled(),
            handles: BTreeMap::new(),
            opaque: BTreeMap::new(),
            cursors: BTreeMap::new(),
            next_opaque: 1,
            call_times: Vec::new(),
            audit: Vec::new(),
        };
        runtime.load_grant()?;
        runtime.load_audit(unix_now())?;
        Ok(runtime)
    }

    /// Device-local store next to the rest of Pith's per-machine config.
    pub fn default_store() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("pith")
            .join("external")
    }

    pub fn open_default() -> Result<Self> {
        Self::open(Self::default_store())
    }

    /// Policy tests enable the feature flag without compiling transport.
    pub fn set_feature_enabled(&mut self, enabled: bool) {
        self.feature_enabled = enabled;
        if !enabled {
            self.revoke();
        }
    }

    pub fn feature_enabled(&self) -> bool {
        self.feature_enabled
    }

    pub fn grant(&self) -> Option<&Grant> {
        self.grant.as_ref()
    }

    pub fn bind_owner_kb(&mut self, kb: &Kb) {
        let id = kb_identity(kb);
        if self.owner_kb.as_ref().is_some_and(|current| current != &id) {
            self.revoke();
        }
        if let Some(session) = &self.session {
            if session.kb != id {
                self.revoke();
            }
        }
        self.owner_kb = Some(id);
        self.owner_open = true;
        self.locked = false;
    }

    pub fn owner_closed(&mut self) {
        self.revoke();
        self.owner_open = false;
        self.owner_kb = None;
    }

    /// Explicit device-local grant. Replaces any previous grant and revokes sessions.
    pub fn issue_grant(&mut self, spec: GrantSpec, now: i64) -> Result<Grant> {
        let grant = validate_grant(spec, now)?;
        self.revoke();
        self.persist_grant(&grant)?;
        self.grant = Some(grant.clone());
        Ok(grant)
    }

    pub fn clear_grant(&mut self) -> Result<()> {
        self.revoke();
        self.grant = None;
        let path = self.store.join(GRANT_FILE);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// Start pairing for one verified client launch. Returns the private channel path.
    pub fn begin_pairing(&mut self, client: &ClientIdentity) -> Result<PathBuf> {
        if !binding_available() {
            bail!("local pairing is unavailable");
        }
        let Some(grant) = &self.grant else {
            bail!("no device-local grant");
        };
        if grant.client != *client {
            bail!("pairing client does not match the grant");
        }
        if !self.owner_open || self.locked {
            bail!("owner session is closed");
        }
        if self.owner_kb.as_deref() != Some(grant.kb.as_str()) {
            bail!("grant is bound to a different knowledge base");
        }
        self.drop_pairing();
        let capability = random_capability();
        let channel = self.store.join(CHANNEL_FILE);
        write_private(&channel, &capability)?;
        self.pairing = Some(Pairing {
            expected: client.clone(),
            capability,
            channel: channel.clone(),
        });
        Ok(channel)
    }

    /// Reload pairing from the private channel after a process restart.
    /// Display names stay unused; identity comes from the grant.
    pub fn attach_pairing_channel(&mut self) -> Result<PathBuf> {
        let Some(grant) = &self.grant else {
            bail!("no device-local grant");
        };
        let channel = self.store.join(CHANNEL_FILE);
        let capability = fs::read(&channel).with_context(|| "reading private pairing channel")?;
        if capability.is_empty() {
            bail!("pairing channel is empty");
        }
        self.pairing = Some(Pairing {
            expected: grant.client.clone(),
            capability,
            channel: channel.clone(),
        });
        Ok(channel)
    }

    /// Read the one-use capability from the private channel. Never log the bytes.
    pub fn read_pairing_channel(&self, channel: &Path) -> Result<Vec<u8>> {
        let bytes = fs::read(channel).with_context(|| "reading private pairing channel")?;
        if bytes.is_empty() {
            bail!("pairing channel is empty");
        }
        Ok(bytes)
    }

    /// Complete pairing. `display_name` is ignored and is not identity.
    pub fn complete_pairing(
        &mut self,
        capability: &[u8],
        presented_client: &ClientIdentity,
        display_name: Option<&str>,
        now: i64,
    ) -> Result<SessionView> {
        let _ = display_name;
        let Some(pairing) = self.pairing.take() else {
            self.drop_pairing();
            bail!("pairing is unavailable or already used");
        };
        let channel = pairing.channel.clone();
        let matched =
            same_secret(&pairing.capability, capability) && pairing.expected == *presented_client;
        let _ = fs::remove_file(&channel);
        if !matched {
            bail!("pairing failed");
        }
        self.start_session(presented_client, now)
    }

    pub fn status(&self, now: i64) -> ExternalStatus {
        let sessions = self
            .session
            .as_ref()
            .filter(|session| self.session_visible(session, now))
            .map(|session| vec![session.view()])
            .unwrap_or_default();
        let approved_fields = self
            .grant
            .as_ref()
            .map(|grant| grant.fields.iter().cloned().collect())
            .unwrap_or_default();
        let recipient = sessions
            .first()
            .map(|session| session.recipient.clone())
            .or_else(|| {
                self.grant
                    .as_ref()
                    .map(|grant| grant.client.as_str().to_string())
            });
        ExternalStatus {
            available: self.grant.is_some(),
            transport_enabled: transport_enabled(),
            binding_available: binding_available(),
            feature_enabled: self.feature_enabled,
            sessions,
            approved_fields,
            recipient,
        }
    }

    pub fn allows_project(&self, project: &str) -> bool {
        self.grant
            .as_ref()
            .is_some_and(|grant| grant.projects.contains(project))
    }

    pub fn allows_operation(&self, operation: &str) -> bool {
        self.grant
            .as_ref()
            .is_some_and(|grant| grant.operations.contains(operation))
    }

    /// Check expiry, revoke epoch, feature, and owner session before dispatch.
    pub fn begin_query(
        &mut self,
        client: &ClientIdentity,
        kb: &str,
        operation: &str,
        now: i64,
    ) -> Result<QueryHandle, Deny> {
        self.authorize(client, kb, operation, now)?;
        let handle = QueryHandle(self.next_query);
        self.next_query = self.next_query.saturating_add(1);
        self.pending = Some(PendingQuery {
            handle,
            client: client.clone(),
            operation: operation.to_string(),
        });
        self.stream_open = true;
        Ok(handle)
    }

    /// Recheck the same gates before output. Revoke purges any pending result.
    pub fn finish_query(&mut self, handle: QueryHandle, now: i64) -> Result<(), Deny> {
        let Some(pending) = self.pending.clone() else {
            return Err(Deny);
        };
        if pending.handle != handle {
            self.purge_pending();
            return Err(Deny);
        }
        let kb = self
            .session
            .as_ref()
            .map(|session| session.kb.clone())
            .unwrap_or_default();
        if self
            .authorize(&pending.client, &kb, &pending.operation, now)
            .is_err()
        {
            self.purge_pending();
            return Err(Deny);
        }
        self.purge_pending();
        Ok(())
    }

    pub fn pending_purged(&self) -> bool {
        self.pending.is_none() && !self.stream_open
    }

    pub fn revoke(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.session = None;
        self.purge_pending();
        self.drop_pairing();
        self.clear_handles();
    }

    /// Grant-filtered structured read. Unavailable and denied share one error.
    pub fn read(
        &mut self,
        client: &ClientIdentity,
        kb: &Kb,
        request: &Value,
        now: i64,
    ) -> Result<Value, ReadError> {
        let started = Instant::now();
        let kb_id = kb_identity(kb);
        let op = request
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.prune_calls(now);
        let calls = self.call_times.len().saturating_add(1);
        self.call_times.push(now);
        if !within(0, 0, calls) {
            self.record_audit(now, client, &op, 0, "denied");
            return Err(ReadError::denied());
        }
        let handle = match self.begin_query(client, &kb_id, &op, now) {
            Ok(handle) => handle,
            Err(_) => {
                self.record_audit(now, client, &op, 0, "denied");
                return Err(ReadError::denied());
            }
        };
        let outcome = self.read_authorized(kb, request);
        if started.elapsed() > WALL_TIME {
            self.purge_pending();
            self.record_audit(now, client, &op, 0, "denied");
            return Err(ReadError::denied());
        }
        if self.finish_query(handle, now).is_err() {
            self.record_audit(now, client, &op, 0, "denied");
            return Err(ReadError::denied());
        }
        match outcome {
            Ok(value) => {
                let rows = result_rows(&value);
                let bytes = value.to_string().len();
                if !within(rows, bytes, calls) {
                    self.record_audit(now, client, &op, 0, "denied");
                    return Err(ReadError::denied());
                }
                self.record_audit(now, client, &op, rows, "allowed");
                Ok(value)
            }
            Err(err) => {
                let decision = if err.error == "invalid" {
                    "invalid"
                } else {
                    "denied"
                };
                self.record_audit(now, client, &op, 0, decision);
                Err(err)
            }
        }
    }

    /// Owner-visible audit metadata after retention pruning.
    pub fn audit(&mut self, now: i64) -> Vec<AuditEntry> {
        self.audit = audit::prune(self.audit.clone(), now);
        let _ = audit::persist(&self.store, &self.audit);
        self.audit.clone()
    }

    /// Clear device-local audit metadata.
    pub fn clear_audit(&mut self) -> Result<()> {
        self.audit.clear();
        audit::clear(&self.store)
    }

    fn read_authorized(&mut self, kb: &Kb, request: &Value) -> Result<Value, ReadError> {
        let Some(session) = self.session.clone() else {
            return Err(ReadError::denied());
        };
        if kb_identity(kb) != session.kb {
            return Err(ReadError::denied());
        }
        let memory = Memory::load(kb).map_err(|_| ReadError::denied())?;
        if snapshot_revision(&memory) != session.revision {
            return Err(ReadError::denied());
        }
        let call = parse_read(request)?;
        if !session.operations.contains(call.op()) {
            return Err(ReadError::denied());
        }
        match call {
            ReadCall::GetEntity { entity } => {
                let Some(found) =
                    granted_entity(&memory, &entity, &session.projects, &self.handles)
                else {
                    return Err(ReadError::denied());
                };
                let token = self.issue_handle(found.as_str());
                Ok(entity_payload(&memory, &found, &session.fields, &token))
            }
            ReadCall::QueryFacts {
                fact_type,
                limit,
                cursor,
            } => {
                let offset = self.cursor_offset(
                    cursor.as_deref(),
                    &fact_type,
                    &session.revision,
                    &session.projects,
                )?;
                let facts = granted_facts(&memory, &fact_type, &session.projects);
                let (page, more) = page_granted_facts(&facts, offset, limit);
                let mut rows = Vec::new();
                for fact in page {
                    let token = self.issue_handle(fact.id.as_str());
                    rows.push(fact_payload(&memory, fact, &session.fields, &token));
                }
                let next = if more {
                    Some(self.issue_cursor(QueryCursor {
                        epoch: session.epoch,
                        revision: session.revision.clone(),
                        fact_type,
                        offset: offset.saturating_add(page.len()),
                        projects: session.projects.clone(),
                    }))
                } else {
                    None
                };
                Ok(json!({
                    "op": "query_facts",
                    "facts": rows,
                    "cursor": next,
                }))
            }
        }
    }

    fn cursor_offset(
        &self,
        cursor: Option<&str>,
        fact_type: &str,
        revision: &str,
        projects: &BTreeSet<String>,
    ) -> Result<usize, ReadError> {
        let Some(cursor) = cursor else {
            return Ok(0);
        };
        let Some(state) = self.cursors.get(cursor) else {
            return Err(ReadError::denied());
        };
        if state.epoch != self.epoch
            || state.revision != revision
            || state.fact_type != fact_type
            || &state.projects != projects
        {
            return Err(ReadError::denied());
        }
        Ok(state.offset)
    }

    fn issue_handle(&mut self, real: &str) -> String {
        if let Some(existing) = self.opaque.get(real) {
            return existing.clone();
        }
        let token = format!("h{}", self.next_opaque);
        self.next_opaque = self.next_opaque.saturating_add(1);
        self.opaque.insert(real.to_string(), token.clone());
        self.handles.insert(token.clone(), real.to_string());
        token
    }

    fn issue_cursor(&mut self, cursor: QueryCursor) -> String {
        let token = format!("c{}", self.next_opaque);
        self.next_opaque = self.next_opaque.saturating_add(1);
        self.cursors.insert(token.clone(), cursor);
        token
    }

    fn clear_handles(&mut self) {
        self.handles.clear();
        self.opaque.clear();
        self.cursors.clear();
        self.next_opaque = 1;
    }

    pub fn lock(&mut self) {
        self.locked = true;
        self.revoke();
    }

    pub fn unlock(&mut self) {
        self.locked = false;
    }

    pub fn shutdown(&mut self) {
        self.revoke();
        self.owner_open = false;
        self.locked = true;
    }

    fn start_session(&mut self, client: &ClientIdentity, now: i64) -> Result<SessionView> {
        let Some(grant) = self.grant.clone() else {
            bail!("no device-local grant");
        };
        if grant.client != *client {
            bail!("pairing failed");
        }
        if !self.owner_open || self.locked {
            bail!("owner session is closed");
        }
        if self.owner_kb.as_deref() != Some(grant.kb.as_str()) {
            bail!("grant is bound to a different knowledge base");
        }
        if now >= grant.expires {
            bail!("grant expired");
        }
        if self.session.is_some() {
            self.revoke();
        }
        let expires = now.saturating_add(SESSION_MAX_SECS).min(grant.expires);
        let session = ActiveSession {
            client: grant.client.clone(),
            kb: grant.kb.clone(),
            projects: grant.projects.clone(),
            operations: grant.operations.clone(),
            fields: grant.fields.clone(),
            expires,
            revision: grant.revision.clone(),
            epoch: self.epoch,
        };
        let view = session.view();
        self.session = Some(session);
        self.clear_handles();
        Ok(view)
    }

    fn authorize(
        &self,
        client: &ClientIdentity,
        kb: &str,
        operation: &str,
        now: i64,
    ) -> Result<(), Deny> {
        if !self.feature_enabled || !self.owner_open || self.locked {
            return Err(Deny);
        }
        let Some(session) = &self.session else {
            return Err(Deny);
        };
        if !self.session_visible(session, now) {
            return Err(Deny);
        }
        if session.client != *client || session.kb != kb {
            return Err(Deny);
        }
        if self.owner_kb.as_deref() != Some(session.kb.as_str()) {
            return Err(Deny);
        }
        if !session.operations.contains(operation) {
            return Err(Deny);
        }
        if !READ_OPERATIONS.contains(&operation) {
            return Err(Deny);
        }
        Ok(())
    }

    fn session_visible(&self, session: &ActiveSession, now: i64) -> bool {
        live(now, session.expires, session.epoch, self.epoch)
            && self.owner_open
            && !self.locked
            && self.owner_kb.as_deref() == Some(session.kb.as_str())
    }

    fn purge_pending(&mut self) {
        self.pending = None;
        self.stream_open = false;
    }

    fn drop_pairing(&mut self) {
        if let Some(pairing) = self.pairing.take() {
            let _ = fs::remove_file(pairing.channel);
        } else {
            let _ = fs::remove_file(self.store.join(CHANNEL_FILE));
        }
    }

    fn load_grant(&mut self) -> Result<()> {
        let path = self.store.join(GRANT_FILE);
        if !path.exists() {
            return Ok(());
        }
        let text = fs::read_to_string(&path)?;
        let grant: Grant = serde_json::from_str(&text)?;
        self.grant = Some(grant);
        Ok(())
    }

    fn persist_grant(&self, grant: &Grant) -> Result<()> {
        let path = self.store.join(GRANT_FILE);
        let text = serde_json::to_string_pretty(grant)?;
        write_private(&path, text.as_bytes())?;
        Ok(())
    }

    fn load_audit(&mut self, now: i64) -> Result<()> {
        self.audit = audit::load(&self.store, now)?;
        audit::persist(&self.store, &self.audit)?;
        Ok(())
    }

    fn prune_calls(&mut self, now: i64) {
        self.call_times
            .retain(|at| now.saturating_sub(*at) < 60 && *at <= now);
    }

    fn record_audit(
        &mut self,
        now: i64,
        client: &ClientIdentity,
        operation: &str,
        result_count: usize,
        decision: &str,
    ) {
        let operation = if READ_OPERATIONS.contains(&operation) {
            operation.to_string()
        } else if operation.is_empty() {
            "unknown".into()
        } else {
            "denied".into()
        };
        self.audit.push(AuditEntry {
            at: now,
            client: client.as_str().to_string(),
            operation,
            result_count,
            decision: decision.to_string(),
        });
        self.audit = audit::prune(self.audit.clone(), now);
        let _ = audit::persist(&self.store, &self.audit);
    }
}

fn result_rows(value: &Value) -> usize {
    if let Some(facts) = value.get("facts").and_then(Value::as_array) {
        facts.len()
    } else if value.get("entity").is_some() {
        1
    } else {
        0
    }
}

impl ActiveSession {
    fn view(&self) -> SessionView {
        SessionView {
            recipient: self.client.as_str().to_string(),
            kb: self.kb.clone(),
            projects: self.projects.iter().cloned().collect(),
            operations: self.operations.iter().cloned().collect(),
            fields: self.fields.iter().cloned().collect(),
            expires: self.expires,
            revision: self.revision.clone(),
        }
    }
}

fn validate_grant(spec: GrantSpec, now: i64) -> Result<Grant> {
    if spec.kb.trim().is_empty() {
        bail!("grant must bind a canonical knowledge base");
    }
    if spec.projects.is_empty() {
        bail!("grant must name explicit project IDs");
    }
    if spec.fields.is_empty() {
        bail!("grant must name approved fields");
    }
    if spec.operations.is_empty() {
        bail!("grant must name a read operation allowlist");
    }
    if spec.revision.trim().is_empty() {
        bail!("grant must bind a revision");
    }
    if spec.expires <= now {
        bail!("grant expiry must be in the future");
    }
    for operation in &spec.operations {
        if !READ_OPERATIONS.contains(&operation.as_str()) {
            bail!("operation `{operation}` is not an approved read");
        }
    }
    Ok(Grant {
        client: spec.client,
        kb: spec.kb,
        projects: spec.projects,
        operations: spec.operations,
        fields: spec.fields,
        expires: spec.expires,
        revision: spec.revision,
    })
}

fn random_capability() -> Vec<u8> {
    (0..32).map(|_| rand::random::<u8>()).collect()
}

fn same_secret(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        restrict_dir(parent)?;
    }
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    restrict_file(path)?;
    Ok(())
}

fn restrict_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let _ = path;
    Ok(())
}

fn restrict_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tempfile::TempDir;

    fn ids(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn spec(kb: &str, client: &ClientIdentity, now: i64) -> GrantSpec {
        GrantSpec {
            client: client.clone(),
            kb: kb.into(),
            projects: ids(&["project/harbor"]),
            operations: ids(&["get_entity", "query_facts"]),
            fields: ids(&["id", "name", "status"]),
            expires: now + 3_600,
            revision: "rev-1".into(),
        }
    }

    fn paired_runtime() -> (TempDir, TempDir, Runtime, ClientIdentity, String, i64) {
        let dir = TempDir::new().unwrap();
        let kb_dir = TempDir::new().unwrap();
        let kb = Kb::init(&kb_dir.path().join("kb"), "Minh", &[]).unwrap();
        let mut runtime = Runtime::open(dir.path().join("external")).unwrap();
        runtime.set_feature_enabled(true);
        runtime.bind_owner_kb(&kb);
        let client = ClientIdentity::new("synthetic-client").unwrap();
        let now = 1_000;
        let kb_id = kb_identity(&kb);
        runtime
            .issue_grant(spec(&kb_id, &client, now), now)
            .unwrap();
        let channel = runtime.begin_pairing(&client).unwrap();
        let capability = runtime.read_pairing_channel(&channel).unwrap();
        runtime
            .complete_pairing(&capability, &client, Some("Display Name"), now)
            .unwrap();
        (dir, kb_dir, runtime, client, kb_id, now)
    }

    #[test]
    fn revoked_or_expired() {
        assert!(!live(9, 10, 2, 3));
        assert!(!live(10, 10, 2, 2));
        assert!(live(9, 10, 2, 2));
    }

    #[test]
    fn session_limits() {
        assert!(!within(21, 10, 1));
        assert!(!within(1, 32769, 1));
        assert!(within(1, 2048, 1));
    }

    #[test]
    fn display_name_is_not_identity() {
        let dir = TempDir::new().unwrap();
        let kb_dir = TempDir::new().unwrap();
        let kb = Kb::init(&kb_dir.path().join("kb"), "Minh", &[]).unwrap();
        let mut runtime = Runtime::open(dir.path().join("external")).unwrap();
        runtime.bind_owner_kb(&kb);
        let client = ClientIdentity::new("synthetic-client").unwrap();
        let now = 1_000;
        runtime
            .issue_grant(spec(&kb_identity(&kb), &client, now), now)
            .unwrap();
        let channel = runtime.begin_pairing(&client).unwrap();
        let capability = runtime.read_pairing_channel(&channel).unwrap();
        let other = ClientIdentity::new("other-client").unwrap();
        assert!(runtime
            .complete_pairing(&capability, &other, Some("synthetic-client"), now)
            .is_err());
    }

    #[test]
    fn new_project_has_no_implicit_access() {
        let (_dir, _kb_dir, runtime, _client, _kb, _now) = paired_runtime();
        assert!(runtime.allows_project("project/harbor"));
        assert!(!runtime.allows_project("project/meadow"));
    }

    #[test]
    fn session_expires_at_fifteen_minutes() {
        let (_dir, _kb_dir, mut runtime, client, kb, now) = paired_runtime();
        let session = runtime.status(now).sessions.into_iter().next().unwrap();
        assert_eq!(session.expires, now + SESSION_MAX_SECS);
        assert!(runtime
            .begin_query(&client, &kb, "get_entity", now + SESSION_MAX_SECS)
            .is_err());
    }
}
