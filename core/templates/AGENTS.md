# Pith knowledge base

This folder is a Pith knowledge base. Everything here is plain text and safe to read.

## Folders

- `inbox/<device>/` - raw notes, exactly as typed. Never rewritten or deleted; a correction is a new note.
- `facts/<device>/` - facts and entities Pith extracted from the notes, one JSON object per line.
- `state/` - generated views (current status, open questions). Rebuilt from the facts.
- `.pith/` - per-machine data (device id, caches). Not shared.

Each device writes only under its own `inbox/<device>/` and `facts/<device>/`; readers merge all devices.

## Fact types

| Type | Ops | Meaning |
| --- | --- | --- |
| `item` | `create`, `assign`, `status`, `due`, `link_project`, `comment` | Tickets, tasks, todos, plan steps |
| `decision` | `make`, `reverse`, `supersede` | A choice that was made, and changes to it |
| `shipped` | `record` | Something delivered (what, project, impact) |
| `metric` | `record` | A named measurement (value, unit, as-of) |
| `meeting` | `held` | A meeting (kind, attendees, date) |
| `idea` | `log`, `status` | An idea, open/parked/done |
| `note` | `keep` | Topic tags only; searchable, nothing else |

People and projects are entities, not fact types. One note may yield several facts.

Every fact carries a quote from the source note that supports it.

## Do not edit

Facts and state are written by Pith; do not edit them by hand. Add a new note instead.
