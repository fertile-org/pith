# Task 1 report
Implemented workspace (core, cli), ids.rs, text.rs, CI (ubuntu + windows), core/tests/ids_text.rs (4 tests).
RED: `cargo test -p pith-core --test ids_text` -> compile error "file not found for module `text`" (modules missing, expected).
GREEN: `cargo test --workspace` -> connectors 51 passed, ids_text 4 passed, no warnings.
Notes: serde added to core (needed for transparent ids). 13 base32 chars = 65 bits; top bit is 0, 64 random bits. Cargo.lock committed if tracked.
