# Golden cases

Each case is a folder holding made-up notes, the facts they should produce and
the questions to ask afterwards. `pith eval` files the notes in one batch, scores
the extracted facts, asks the questions and counts claims without a valid source.

```
<case>/
  notes.md              notes, each started by a line  --- 2026-12-08T14:20:00+07:00  (the capture time)
  expected_facts.jsonl  one expected fact per line
  questions.jsonl       one question per line
  replay/               recorded model replies (public cases only)
```

`expected_facts.jsonl` line: `{"type":"item","op":"assign","entities":["Lan","ABC-1511"],"when":"2026-12-16","quote_contains":"ABC-1511"}`.
`op`, `entities` and `when` are optional. An extracted fact is correct when it matches an
expected line on type, op (if given), a folded substring of its quote, and the entities
named (resolved through the knowledge base's names and aliases).
Precision = correct / extracted; recall = matched expected / all expected.

`questions.jsonl` line: `{"question":"...","must_cite_quotes":["..."],"must_not_claim":["..."]}`.
Every `must_cite_quotes` text must appear in the quote of something a claim cites;
a `must_not_claim` text (compared folded) must appear in no claim or summary.

The bar: no unsupported claims and fact precision of at least 95%.

## Public cases (`fixtures/public/`)

Made-up names (Minh is the owner, Lan, Nhật Quân, Bảo, Alex), ABC-… ticket keys and
`jira.example.com`. Their model replies are recorded, so `cargo test` runs the eval
offline. Ids, the device id and "now" (last note + 1 hour) are fixed per case so the
requests repeat exactly. To re-record after changing a case, a prompt or the code that
builds requests, with Claude Code signed in:

    cargo run -p pith -- eval --cases fixtures/public --record

Review the recordings before committing them.

## Your own cases (`fixtures/private/`)

`fixtures/private/` is git-ignored; real notes never get committed. To check how Pith
handles your own notes, make `fixtures/private/<case>/` with the three files above (paste
real notes into `notes.md` with their capture times, write the facts you expect and the
questions you would ask), then run

    cargo run -p pith -- eval --cases fixtures/private --live --owner "<your name>"

`--live` asks the configured model for every reply and records nothing; the notes are
filed in temporary folders. It is a check for you, not a CI gate.

Do not use `--record` on private cases unless you mean to: `--record` writes the model's
replies, which include the note text, into `<case>/replay/`. That folder sits under
`fixtures/private/`, so it stays git-ignored, but it is a copy of your notes on disk.
