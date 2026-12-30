mod common;

use common::*;
use pith_core::config::Config;
use pith_core::entities::{EntityKind, EntityOp, EntityRecord, Registry};
use pith_core::eval;
use pith_core::filer;
use pith_core::ids::{self, BatchId, EntityId, FactId, NoteId};
use pith_core::inbox::{self, Note};
use pith_core::index::Index;
use pith_core::kb::Kb;
use pith_core::library::{self, NoteStatus};
use pith_core::llm::replay::Replay;
use pith_core::records::*;
use pith_core::state;
use pith_core::store::Knowledge;
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;

fn public() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/public")
}

fn eid(s: &str) -> EntityId {
    EntityId::new(s)
}

fn ts(day: u32, hour: u32, min: u32) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T{hour:02}:{min:02}:00+07:00")).unwrap()
}

fn hand_note(id: &str, device: &str, at: chrono::DateTime<chrono::FixedOffset>, text: &str) -> Note {
    Note {
        id: NoteId::new(id),
        device: device.into(),
        captured_at: at,
        text: text.into(),
    }
}

fn filed_line(note: &str, outcome: Outcome, at: chrono::DateTime<chrono::FixedOffset>) -> FiledLine {
    FiledLine {
        note: NoteId::new(note),
        batch: BatchId::new("b1"),
        outcome,
        at,
    }
}

fn item_fact(id: &str, note: &str, doubts: &[Doubt], at: chrono::DateTime<chrono::FixedOffset>) -> Fact {
    Fact {
        id: FactId::new(id),
        note: NoteId::new(note),
        batch: BatchId::new("b1"),
        body: FactBody::Item {
            op: ItemOp::Assign,
            item: eid("item/abc"),
            to: Some(eid("person/alex")),
            to_status: None,
            due: None,
            project: None,
            text: None,
        },
        when: None,
        when_text: None,
        quote: "Alex takes ABC".into(),
        speaker: None,
        status: if doubts.is_empty() {
            Status::Confirmed
        } else {
            Status::Unconfirmed
        },
        doubts: doubts.to_vec(),
        by: "t".into(),
        at,
    }
}

fn knowledge_from(facts: Vec<Fact>, ents: Vec<EntityRecord>, filed: Vec<FiledLine>) -> Knowledge {
    Knowledge {
        records: facts.into_iter().map(Record::Fact).collect(),
        entities: ents,
        filed,
        ..Knowledge::default()
    }
}

#[test]
fn status_matrix_queued_filed_needs_yes_no_failed() {
    let notes = vec![
        hand_note("n_queued", "d1", ts(12, 10, 0), "still waiting"),
        hand_note("n_filed", "d1", ts(12, 11, 0), "Alex takes ABC"),
        hand_note("n_doubt", "d1", ts(12, 12, 0), "Khoa takes ABC"),
        hand_note("n_failed", "d1", ts(12, 13, 0), "broken note"),
    ];
    let ents = vec![
        EntityRecord {
            batch: BatchId::new("b0"),
            op: EntityOp::Create {
                id: eid("person/alex"),
                kind: EntityKind::Person,
                name: "Alex".into(),
            },
            status: Status::Confirmed,
            at: ts(10, 0, 0),
        },
        EntityRecord {
            batch: BatchId::new("b0"),
            op: EntityOp::Create {
                id: eid("item/abc"),
                kind: EntityKind::Item,
                name: "ABC".into(),
            },
            status: Status::Confirmed,
            at: ts(10, 0, 1),
        },
    ];
    let k = knowledge_from(
        vec![
            item_fact("f_ok", "n_filed", &[], ts(12, 11, 1)),
            item_fact("f_doubt", "n_doubt", &[Doubt::ModelUnsure], ts(12, 12, 1)),
        ],
        ents,
        vec![
            filed_line("n_filed", Outcome::Filed, ts(12, 11, 2)),
            filed_line("n_doubt", Outcome::Filed, ts(12, 12, 2)),
            filed_line(
                "n_failed",
                Outcome::Failed {
                    reason: "model timeout".into(),
                    attempts: 1,
                },
                ts(12, 13, 2),
            ),
        ],
    );
    // batch_ends required for store completeness — compute uses records directly via Knowledge.
    let mut k = k;
    k.batch_ends.insert(BatchId::new("b1"), ts(12, 14, 0));

    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let ledger = library::list_ledger(&k, &notes, &reg, &st);
    let flat: Vec<_> = ledger.into_iter().flat_map(|d| d.notes).collect();
    let status = |id: &str| flat.iter().find(|n| n.id.as_str() == id).unwrap().status.clone();
    assert_eq!(status("n_queued"), NoteStatus::Queued);
    assert_eq!(status("n_filed"), NoteStatus::Filed { fact_count: 1 });
    assert_eq!(status("n_doubt"), NoteStatus::NeedsYesNo);
    assert_eq!(
        status("n_failed"),
        NoteStatus::Failed {
            reason: Some("model timeout".into())
        }
    );

    let lines = library::facts_for_note(&NoteId::new("n_filed"), &reg, &st);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].text.contains("Alex") || lines[0].text.contains("ABC"));
}

#[test]
fn day_grouping_newest_first_across_devices() {
    let notes = vec![
        hand_note("n_old", "phone", ts(10, 9, 0), "day 10 phone"),
        hand_note("n_a", "laptop", ts(12, 8, 0), "morning laptop"),
        hand_note("n_b", "phone", ts(12, 18, 0), "evening phone"),
        hand_note("n_mid", "laptop", ts(11, 12, 0), "day 11"),
    ];
    let k = Knowledge::default();
    let reg = Registry::default();
    let st = state::compute(&k, &notes, &reg);
    let days = library::list_ledger(&k, &notes, &reg, &st);
    assert_eq!(days.len(), 3);
    assert_eq!(days[0].date, "2026-12-12");
    assert_eq!(days[0].notes.len(), 2);
    assert_eq!(days[0].notes[0].id.as_str(), "n_b");
    assert_eq!(days[0].notes[1].id.as_str(), "n_a");
    assert_eq!(days[1].date, "2026-12-11");
    assert_eq!(days[2].date, "2026-12-10");
    assert!(days[0].label.contains("December"));
}

#[test]
fn fixtures_public_ledger_status_and_facts_after_replay() {
    let cases = eval::case_dirs(&public()).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let notes_text = std::fs::read_to_string(case.join("notes.md")).unwrap();
        let parsed = eval::parse_notes(&notes_text).unwrap();
        let now = parsed.last().unwrap().0 + chrono::Duration::hours(1);
        let dir = tempfile::tempdir().unwrap();
        ids::with_seed(eval::seed_for(&case), || {
            let kb = Kb::init_with_device(&dir.path().join("kb"), "Minh", &[], "d_evalcasedevic").unwrap();
            std::fs::write(kb.facts_root().join("FORMAT"), "1\n").unwrap();
            let batch: Vec<Note> = parsed
                .iter()
                .map(|(at, text)| inbox::append(&kb, text, *at).unwrap())
                .collect();
            let model = Replay::from_dir(&case.join("replay"));
            let report = filer::file_batch(&kb, &model, &Config::default(), &batch, now).unwrap();
            assert!(
                report.failed.is_empty(),
                "{name}: {:?}",
                report.failed
            );

            let (notes, k, reg, st) = library::load_world(&kb).unwrap();
            assert_eq!(notes.len(), batch.len(), "{name}");
            let ledger = library::list_ledger(&k, &notes, &reg, &st);
            let mut seen = HashSet::new();
            for day in &ledger {
                for row in &day.notes {
                    seen.insert(row.id.clone());
                    let lines = library::facts_for_note(&row.id, &reg, &st);
                    let count = st.facts.values().filter(|f| f.note == row.id).count();
                    match &row.status {
                        NoteStatus::Filed { fact_count } => {
                            assert_eq!(*fact_count, count, "{name} {}", row.id);
                            assert_eq!(lines.len(), count, "{name} {}", row.id);
                        }
                        NoteStatus::NeedsYesNo => {
                            assert_eq!(lines.len(), count, "{name} {}", row.id);
                            assert!(count >= 1, "{name} {}", row.id);
                        }
                        NoteStatus::Queued | NoteStatus::Failed { .. } => {
                            panic!("{name}: unexpected status {:?} for {}", row.status, row.id);
                        }
                    }
                    let needs: HashSet<_> = pith_core::questions::derive(&k, &reg, &st)
                        .into_iter()
                        .flat_map(|q| q.facts)
                        .filter_map(|fid| st.facts.get(&fid).map(|f| f.note.clone()))
                        .collect();
                    assert_eq!(
                        row.status,
                        library::note_status(&k, &row.id, &st, &needs),
                        "{name} {}",
                        row.id
                    );
                }
            }
            assert_eq!(seen.len(), notes.len(), "{name}: ledger missing notes");
        });
    }
}

#[test]
fn vietnamese_search_keeps_diacritics() {
    let (dir, kb) = setup();
    let note = add(
        &kb,
        "@Nhật Khoa làm API export ABC-1540 nhé",
        t0(),
    );
    let reply = json!({"notes":[
        {"note": note.id, "no_facts": false, "corrections": [], "facts": [
            {"type":"item","op":"assign","item":"ABC-1540","to":"Nhật Khoa","quote":"@Nhật Khoa làm API export ABC-1540 nhé"}
        ]}
    ]});
    let report = file(&kb, &dir.path().join("rec"), &[note.clone()], reply, t0() + secs(600));
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    // Diacritics are kept (remove_diacritics 0); searching with the exact token finds the note.
    let hits = library::search_notes(&kb, "Khoa", 10).unwrap();
    assert!(
        hits.iter().any(|h| h.kind == "note" && h.id == note.id.as_str()),
        "expected note hit for Khoa, got {hits:?}"
    );
    let hits2 = Index::open(&kb).unwrap().search("Nhật", 10).unwrap();
    assert!(
        hits2.iter().any(|h| h.id == note.id.as_str() || h.snippet.contains("Nhật")),
        "{hits2:?}"
    );
    assert!(library::search_notes(&kb, "   ", 10).unwrap().is_empty());
}

#[test]
fn state_page_and_cite_resolve() {
    let (dir, kb) = setup();
    let notes = vec![
        add(&kb, "Alex is fixing PROJ-12 the login bug by Friday", t0()),
        add(&kb, "Decision: we use weekly releases from now on", t0() + secs(1)),
    ];
    let reply = json!({"notes":[
        {"note": notes[0].id, "no_facts": false, "corrections": [], "facts": [
            {"type":"item","op":"create","item":"PROJ-12","text":"Fix the login bug","quote":"fixing PROJ-12 the login bug"},
            {"type":"item","op":"assign","item":"PROJ-12","to":"Alex","quote":"Alex is fixing"}]},
        {"note": notes[1].id, "no_facts": false, "corrections": [], "facts": [
            {"type":"decision","op":"make","text":"Use weekly releases","quote":"we use weekly releases"}]}
    ]});
    file(&kb, &dir.path().join("rec"), &notes, reply, t0() + secs(600));

    let (_n, k, reg, st) = library::load_world(&kb).unwrap();
    let ents = library::list_entities(&reg, &st);
    let alex = ents
        .people
        .iter()
        .find(|p| p.name == "Alex" && p.state_path.is_some())
        .expect("Alex person page");
    let page = library::state_page(&kb, alex.state_path.as_ref().unwrap()).unwrap();
    assert!(page.contains("Alex"));
    assert!(library::state_page(&kb, "../etc/passwd").is_err());
    assert!(library::state_page(&kb, "state/people/missing.md").is_err());

    let note_cite = library::note_id_for_cite(notes[0].id.as_str(), &st, &k, &[]).unwrap();
    assert_eq!(note_cite, notes[0].id);

    let fact_id = st.facts.values().find(|f| f.note == notes[0].id).unwrap().id.clone();
    assert_eq!(
        library::note_id_for_cite(fact_id.as_str(), &st, &k, &[]).unwrap(),
        notes[0].id
    );
    assert_eq!(
        library::note_id_for_cite("row:item/proj-12", &st, &k, &[]).unwrap(),
        notes[0].id
    );
}
