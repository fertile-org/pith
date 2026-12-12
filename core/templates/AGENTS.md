# Pith knowledge base

This folder is a Pith knowledge base. Everything here is plain text and safe to read.

## Folders

- `inbox/<device>/` - raw notes, exactly as typed. Never rewritten or deleted; a correction is a new note.
- `facts/<device>/` - facts and entities Pith extracted from the notes, one JSON object per line.
- `state/` - generated views (current status, open questions). Rebuilt from the facts.
- `.pith/` - per-machine data (device id, caches). Not shared.

Each device writes only under its own `inbox/<device>/` and `facts/<device>/`; readers merge all devices.

## Fact types

| Type | Meaning |
| --- | --- |
| `status` | Something is in a state (a ticket is blocked, a task is done) |
| `decision` | A choice that was made, with who and why |
| `commitment` | Someone promised to do something, possibly by a date |
| `question` | Something asked that is still unanswered |
| `info` | Any other durable detail worth remembering |

Every fact carries a quote from the source note that supports it.

## Do not edit

Facts and state are written by Pith; do not edit them by hand. Add a new note instead.
