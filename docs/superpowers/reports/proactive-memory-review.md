# Proactive memory product review

This review is the Phase 7.0 gate. Without approval, Pith must not start background scans, schedule reminders, or request operating-system notification permission. Summaries are optional and never qualify as new support.

## User value

The useful case is an owner-requested follow-up that current evidence still supports, such as asking whether compliance has cleared the Harbor voucher restart. Uncertain plans must not become events. Repeated interruptions are out of scope.

## Allowed triggers

- Confirmed deadlines that the owner asked to follow
- Owner-requested conditional check-ins
- Discoveries only with new independent support in owner-selected projects

A planned event never qualifies as a deadline. Completed, dismissed, disputed, retracted, unsupported, and superseded evidence is skipped. A summary, re-embedding, or duplicate device filing never creates another suggestion. Rejection of a match cannot silently merge, reject an unrelated kind, or generate a global rule.

## Quality bar

The Harbor item stays blocked on 1 January 2027. There is no inferred restart. If the owner explicitly requests a check-in, the card may ask: “Has compliance cleared the Harbor voucher restart?” Zero invalid status transitions, duplicate deliveries, quiet-hour violations, and unsolicited notifications are required before any pilot.

## Delivery surfaces

The first pilot is in-app only. No operating-system notification. Unattended surfaces must not reveal note text. A later notification surface needs a separate explicit opt-in.

## Snooze, frequency, quiet hours, timezone

One card per local day. Quiet hours and snooze are available inside the approved pilot. Date precision and zone stay separate from UTC delivery instants. Missed windows coalesce. Expired events are skipped. No backlog burst.

## Privacy and wording

Cards explain triggering sources and label uncertain plans. Dismissing one occurrence is distinct from confirming an exclusion and from editing the underlying fact. Owner decisions can be undone. Scoped exclusions still apply.

## Multi-device policy

Enable the pilot on one explicitly selected device. Other devices stay off. There is no cross-device delivery promise.

## Defaults

The setting stays disabled per KB and per device. Stricter defaults may be configured only inside this approved scope. No automatic expansion based on engagement.

## Owner decision

- Date: 2026-12-29
- Request: start Phase 7 after the product review
- Reviewed scope: in-app cards only, one selected device, one card per day, no operating-system notification, summaries never used as new support
- Decision: approved for implementation of tasks 7.1–7.3 inside that scope
- Still withheld: OS notification permission, unattended note text, multi-device delivery, and any real-device pilot of a tested build

Phase 7 does not depend on Phase 6 approval. Capture and Ask must remain usable if discoveries stay disabled.

## Phase 7 release

- Date: 2026-12-29
- Tested build: local `feature/memory-relationships` after `c4f2457`
- Synthetic clock replay on a disposable Harbor knowledge base: default-off produced no card; after opt-in and an owner-requested check-in the 1 January 2027 candidates were 1 discovery, 0 deadlines and 1 review; the review card asked “Has compliance cleared the Harbor voucher restart?” and stayed uncertain; a second pull the same day returned the same key; quiet hours at 23:15 and 07:30 hid the card; the next local day showed one new card; dismiss hid that occurrence; disable cancelled pending and shown rows
- Counts: deliveries 2, shown cards 2, useful review cards 2, candidate precision 1.000 on shown cards, duplicates 0, stale cards 0, quiet-hour violations 0, dismissals 1, invalid status transitions 0, unsolicited notifications 0, Meadow leaks 0, summary sources 0. Usefulness feedback has no dedicated control and was not measured. Harbor stayed blocked on 1 January 2027. Capture and Ask remained usable after rollback
- Decision: keep discoveries default-off, in-app only, one selected device, one card per local day. OS notification permission, unattended note text, multi-device delivery, and any real-device pilot of a tested build remain withheld
- Rollback: disable the scheduler, cancel pending work, and retain approved owner corrections. Capture and Ask stay independent
- The official 100,000-note store was not prepared
