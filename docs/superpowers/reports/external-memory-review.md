# External memory access and privacy review

This review is the Phase 6.0 gate. Planning alone grants no access. No listener, registration, shared credential, real-client transmission, or product behavior is authorized until the decision below.

## User problem

A local tool on the same machine may need a narrow, revocable read of Pith memory, for example confirmed Harbor item status, without opening the whole knowledge base. The owner still needs capture, Ask, and Memory to work if that tool is absent, revoked, or misbehaving.

## Receiving application

The first approved recipient is a synthetic local client used only in tests. No named third-party application is approved. A later real client needs a separate approval of the tested build and an exposure preview. The receiving application may forward or retain any returned text. Revocation does not delete copies that already left Pith.

## Distribution and client identity

Access is device-local. Client identity must come from a reviewed local pairing flow and a one-use capability on a private OS channel. A client-supplied display name is not identity. If binding is unavailable, transport stays disabled. Secrets must not appear in Git, logs, command lines, or prompts.

## Approved transport

The only candidate transport is optional local stdio in a default-off `external-memory` feature build. Default builds expose no external endpoint. No socket, public listener, remote hosting, write tools, or background registration is approved.

## Shared knowledge base

Each session binds one canonical KB identity. A KB switch, replacement, lock, or shutdown revokes the session. Tests use disposable synthetic KBs only. Owner KBs stay closed.

## Project allowlist

A grant names explicit project IDs. Newly added projects get no implicit access. Mixed-scope evidence is private: every underlying source must be in the grant. Unscoped data stays out. Meadow evidence must not appear in a Harbor-only grant.

## Exposed fields

The first implementation may expose confirmed structured `get_entity` and `query_facts` only, and only the fields named in the grant. Session-local opaque handles replace raw IDs. Unavailable and denied objects yield identical errors.

## Note excerpt policy

Raw notes, quotes, unsourced text, private paths, prompts, inferred identities, preferences, cross-project edges, and summaries stay excluded by default. Summaries are never sources.

## Retention, logging, expiry, revocation

Proposed session maximum is 15 minutes, one foreground session. Store bounded device-local metadata for timestamp, client handle, operation, result count, and decision. Never store query strings, content, or secret values. Check expiry, revocation epoch, feature flag, and owner session before dispatch and again before output. Revoke on KB switch, lock, permission edits, or shutdown. Terminate streams and purge pending results.

## Abuse limits

Proposed caps: 20 rows, 32,768 bytes, 30 calls per minute, plus a wall-time bound. Reject excess with no partial private output. Limit frame input before parsing.

## How to remove access

Revoke all grants, terminate sessions, disable the `external-memory` feature, and clear the local audit metadata. Local capture, internal JSON investigation, and Ask must keep working.

## Synthetic preview

A Harbor-only grant on the synthetic Harbor/Meadow fixture may return confirmed Harbor item fields such as `Harbor voucher feature` blocked. It must not return Meadow item `Voucher UI`, Meadow notes, Meadow summaries, raw quotes, or unscoped rows. A mixed Harbor+Meadow source is denied. An empty source list is denied.

## Owner decision

- Date: 2026-12-29
- Request: start Phase 6 after the access and privacy review
- Reviewed scope: default-deny local read policy, synthetic sessions, default-off `external-memory` feature, no real client, no public listener, no write tools
- Decision: approved for implementation of tasks 6.1–6.3 inside that scope
- Still withheld: any real client connection, any owner-KB use, and any broadening of fields, projects, or transport

If a later request widens this scope, stop and review again before changing code.

## Phase 6 release

- Date: 2026-12-29
- Tested build: local `feature/memory-relationships` after `0a3a230`
- Synthetic checks: default `pith --help` has no external command; default `pith-core` builds do not ship `pith-external-test-stdio`; feature-build stdio stays refused for a real client; a Harbor-only grant hid Meadow, mixed-scope, unscoped, quoted, and summary rows; audit metadata omitted query strings and content; canonical files stayed unchanged
- Decision: keep external access default-deny and default-off. Real-client connection, owner-KB use, and any broadening of fields, projects, or transport remain withheld until a separate approval of a tested build and exposure preview
- Rollback: revoke grants, terminate sessions, clear device-local audit metadata, and disable the `external-memory` feature. Local capture, internal JSON investigation, and Ask stay independent
