//! Golden-set runner: made-up notes go through filing and ask, and the
//! extracted facts and answers are scored against what the case expects.
//!
//! A case is a folder holding `notes.md` (notes separated by
//! `--- <RFC 3339 capture time>` lines), `expected_facts.jsonl`,
//! `questions.jsonl` and, once recorded, `replay/`.

use crate::ask::{self, Answer, Bundle, Flag};
use crate::config::Config;
use crate::entities::{EntityKind, Registry, Resolution};
use crate::filer;
use crate::ids;
use crate::inbox::{self, Note};
use crate::kb::Kb;
use crate::llm::Model;
use crate::records::{Fact, Record, Status, When};
use crate::store;
use crate::text::fold;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, FixedOffset};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};

/// Every eval KB uses this device, so request text repeats between runs.
const EVAL_DEVICE: &str = "d_evalcasedevic";

#[derive(Debug, Clone, Deserialize)]
pub struct ExpectedFact {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub op: Option<String>,
    /// Names of the entities the fact must involve (people, items, projects).
    #[serde(default)]
    pub entities: Vec<String>,
    /// `YYYY-MM-DD` or `YYYY-MM-DD..YYYY-MM-DD`; unchecked when absent.
    #[serde(default)]
    pub when: Option<String>,
    pub quote_contains: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExpectedQuestion {
    pub question: String,
    #[serde(default)]
    pub must_cite_quotes: Vec<String>,
    #[serde(default)]
    pub must_not_claim: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvalReport {
    pub cases: usize,
    pub fact_precision: f64,
    pub fact_recall: f64,
    pub unconfirmed_rate: f64,
    pub unsupported_claims: usize,
    pub total_claims: usize,
    /// Answers that state something a question's `must_not_claim` forbids.
    pub wrong_claims: usize,
    /// Expected quotes the answer did not cite.
    pub missing_cites: usize,
    /// Notes that failed to file and questions that errored.
    pub errors: usize,
    /// Confirmed facts that match no expected fact.
    pub confirmed_wrong: usize,
    pub failures: Vec<String>,
}

impl EvalReport {
    pub fn passed(&self) -> bool {
        self.unsupported_claims == 0
            && self.wrong_claims == 0
            && self.missing_cites == 0
            && self.errors == 0
            && self.confirmed_wrong == 0
            && self.fact_precision >= 0.95
    }
}

impl fmt::Display for EvalReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "cases               {}", self.cases)?;
        writeln!(f, "fact precision      {:.1}%  (bar >= 95%)", self.fact_precision * 100.0)?;
        writeln!(f, "fact recall         {:.1}%", self.fact_recall * 100.0)?;
        writeln!(f, "unconfirmed rate    {:.1}%", self.unconfirmed_rate * 100.0)?;
        writeln!(f, "unsupported claims  {} of {}  (bar = 0)", self.unsupported_claims, self.total_claims)?;
        writeln!(f, "wrong claims        {}  (bar = 0)", self.wrong_claims)?;
        writeln!(f, "missing citations   {}  (bar = 0)", self.missing_cites)?;
        writeln!(f, "errors              {}  (bar = 0)", self.errors)?;
        writeln!(f, "confirmed but wrong {}  (bar = 0)", self.confirmed_wrong)?;
        writeln!(f, "failures            {}", self.failures.len())?;
        for x in &self.failures {
            writeln!(f, "  - {x}")?;
        }
        write!(f, "{}", if self.passed() { "PASS" } else { "FAIL" })
    }
}

/// Case folders under `cases`, sorted by name.
pub fn case_dirs(cases: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(cases)
        .with_context(|| format!("reading {}", cases.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("notes.md").is_file())
        .collect();
    dirs.sort();
    Ok(dirs)
}

/// Notes with their capture times, in file order.
pub fn parse_notes(text: &str) -> Result<Vec<(DateTime<FixedOffset>, String)>> {
    let mut out: Vec<(DateTime<FixedOffset>, String)> = Vec::new();
    let mut body: Option<(DateTime<FixedOffset>, Vec<&str>)> = None;
    let mut flush = |cur: Option<(DateTime<FixedOffset>, Vec<&str>)>| {
        if let Some((at, lines)) = cur {
            out.push((at, lines.join("\n").trim_matches('\n').to_string()));
        }
    };
    for line in text.lines() {
        match line.strip_prefix("--- ").map(|t| DateTime::parse_from_rfc3339(t.trim())) {
            Some(Ok(at)) => {
                flush(body.take());
                body = Some((at, Vec::new()));
            }
            _ => match body.as_mut() {
                Some((_, lines)) => lines.push(line),
                None if line.trim().is_empty() => {}
                None => bail!("text before the first `--- <time>` line: {line}"),
            },
        }
    }
    flush(body);
    if out.is_empty() {
        bail!("no notes found");
    }
    Ok(out)
}

fn read_jsonl<T: for<'a> Deserialize<'a>>(path: &Path) -> Result<Vec<T>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| serde_json::from_str(l).with_context(|| format!("{}:{}", path.display(), i + 1)))
        .collect()
}

/// A stable seed from the case folder name.
pub fn seed_for(case: &Path) -> u64 {
    let name = case.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let h = Sha256::digest(name.as_bytes());
    u64::from_be_bytes(h[..8].try_into().expect("8 bytes"))
}

#[derive(Default)]
struct Tally {
    extracted: usize,
    correct: usize,
    unconfirmed: usize,
    expected: usize,
    matched: usize,
    unsupported: usize,
    claims: usize,
    wrong_claims: usize,
    missing_cites: usize,
    errors: usize,
    confirmed_wrong: usize,
    failures: Vec<String>,
}

fn when_text(w: &When) -> String {
    match w {
        When::Day(d) => d.to_string(),
        When::Range { from, to } => format!("{from}..{to}"),
    }
}

fn fact_matches(f: &Fact, e: &ExpectedFact, reg: &Registry) -> bool {
    let v = serde_json::to_value(f).unwrap_or_default();
    if v["type"].as_str() != Some(e.kind.as_str()) {
        return false;
    }
    if let Some(op) = &e.op {
        if v["op"].as_str() != Some(op.as_str()) {
            return false;
        }
    }
    if !fold(&f.quote).contains(&fold(&e.quote_contains)) {
        return false;
    }
    if let Some(w) = &e.when {
        if f.when.as_ref().map(when_text).as_deref() != Some(w.as_str()) {
            return false;
        }
    }
    let have: Vec<_> = f.body.entities().iter().map(|id| reg.get(id).map(|x| x.id.clone()).unwrap_or_else(|| id.clone())).collect();
    e.entities.iter().all(|name| {
        [EntityKind::Person, EntityKind::Project, EntityKind::Item].iter().any(|k| match reg.resolve(*k, name) {
            Resolution::Known(id) | Resolution::Ambiguous { best: id, .. } => have.contains(&id),
            Resolution::New(_) => false,
        })
    })
}

fn judge_answer(case: &str, q: &ExpectedQuestion, ans: &Answer, bundle: &Bundle, facts: &[&Fact], t: &mut Tally) {
    t.claims += ans.claims.len();
    t.unsupported += ans.claims.iter().filter(|c| c.flag == Some(Flag::Unsupported)).count();
    if ans.summary_flag == Some(Flag::Unsupported) {
        t.unsupported += 1;
        t.failures.push(format!("{case}: unsupported summary for {:?}", q.question));
    }
    for c in ans.claims.iter().filter(|c| c.flag == Some(Flag::Unsupported)) {
        t.failures.push(format!("{case}: unsupported claim {:?}", c.text));
    }
    let texts: Vec<String> = std::iter::once(&ans.summary).chain(ans.claims.iter().map(|c| &c.text)).map(|s| fold(s)).collect();
    for bad in &q.must_not_claim {
        if texts.iter().any(|t| t.contains(&fold(bad))) {
            t.wrong_claims += 1;
            t.failures.push(format!("{case}: answer to {:?} claims {bad:?}", q.question));
        }
    }
    for want in &q.must_cite_quotes {
        let want = fold(want);
        // A cited row stands for the facts behind it, so their quotes count too.
        let cited = ans.claims.iter().flat_map(|c| &c.cites).any(|id| {
            bundle.items.iter().any(|i| {
                &i.id == id
                    && (i.quote.as_deref().is_some_and(|x| fold(x).contains(&want))
                        || fold(&i.text).contains(&want)
                        || i.facts.iter().any(|fid| facts.iter().any(|f| &f.id == fid && fold(&f.quote).contains(&want))))
            })
        });
        if !cited {
            t.missing_cites += 1;
            t.failures.push(format!("{case}: answer to {:?} does not cite {want:?}", q.question));
        }
    }
}

fn run_case(model: &dyn Model, case: &Path, owner: &str, t: &mut Tally) -> Result<()> {
    let name = case.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let notes = parse_notes(&std::fs::read_to_string(case.join("notes.md")).with_context(|| format!("{name}: notes.md"))?)
        .with_context(|| format!("{name}: notes.md"))?;
    let expected: Vec<ExpectedFact> = read_jsonl(&case.join("expected_facts.jsonl"))?;
    let questions: Vec<ExpectedQuestion> = read_jsonl(&case.join("questions.jsonl"))?;
    // Filing and asking both happen at the last note's time plus an hour.
    let now = notes.last().expect("non-empty").0 + Duration::hours(1);

    let dir = tempfile::tempdir()?;
    let kb = Kb::init_with_device(&dir.path().join("kb"), owner, &[], EVAL_DEVICE)?;
    // Public recordings were captured on format 1. Keep that control even
    // though new knowledge bases now start on format 2.
    std::fs::write(kb.facts_root().join("FORMAT"), "1\n")?;
    let cfg = Config::default();
    let batch: Vec<Note> =
        notes.iter().map(|(at, text)| inbox::append(&kb, text, *at)).collect::<Result<_>>()?;
    let report = filer::file_batch(&kb, model, &cfg, &batch, now)?;
    for (note, why) in &report.failed {
        t.errors += 1;
        t.failures.push(format!("error: {name}: note {note} failed to file: {why}"));
    }

    let k = store::load(&kb)?;
    let reg = Registry::from_knowledge(&k);
    let facts: Vec<&Fact> = k
        .records
        .iter()
        .filter_map(|r| match r {
            Record::Fact(f) => Some(f),
            _ => None,
        })
        .collect();
    for f in &facts {
        t.extracted += 1;
        if f.status == Status::Unconfirmed {
            t.unconfirmed += 1;
        }
        if expected.iter().any(|e| fact_matches(f, e, &reg)) {
            t.correct += 1;
        } else {
            if f.status == Status::Confirmed {
                t.confirmed_wrong += 1;
            }
            t.failures.push(format!(
                "{name}: unexpected fact {} {:?} (entities {:?}, doubts {:?})",
                f.body.type_name(),
                f.quote,
                f.body.entities().iter().map(|e| e.as_str()).collect::<Vec<_>>(),
                f.doubts
            ));
        }
    }
    for e in &expected {
        t.expected += 1;
        if facts.iter().any(|f| fact_matches(f, e, &reg)) {
            t.matched += 1;
        } else {
            t.failures.push(format!("{name}: missing fact {} {:?}", e.kind, e.quote_contains));
        }
    }

    for q in &questions {
        match ask::ask(&kb, model, &cfg, &q.question, now) {
            Ok((ans, bundle)) => judge_answer(&name, q, &ans, &bundle, &facts, t),
            Err(e) => {
                t.errors += 1;
                t.failures.push(format!("error: {name}: asking {:?}: {e:#}", q.question));
            }
        }
    }
    Ok(())
}

fn ratio(n: usize, d: usize) -> f64 {
    if d == 0 {
        1.0
    } else {
        n as f64 / d as f64
    }
}

/// Run every case under `cases`; `make` gives the model for one case folder
/// (so recordings can live beside the case).
pub fn run_with<'a>(make: &dyn Fn(&Path) -> Box<dyn Model + 'a>, cases: &Path, owner: &str) -> Result<EvalReport> {
    let dirs = case_dirs(cases)?;
    if dirs.is_empty() {
        bail!("no cases under {}", cases.display());
    }
    let mut t = Tally::default();
    for case in &dirs {
        let model = make(case);
        ids::with_seed(seed_for(case), || run_case(model.as_ref(), case, owner, &mut t))?;
    }
    Ok(EvalReport {
        cases: dirs.len(),
        fact_precision: ratio(t.correct, t.extracted),
        fact_recall: ratio(t.matched, t.expected),
        unconfirmed_rate: if t.extracted == 0 { 0.0 } else { ratio(t.unconfirmed, t.extracted) },
        unsupported_claims: t.unsupported,
        total_claims: t.claims,
        wrong_claims: t.wrong_claims,
        missing_cites: t.missing_cites,
        errors: t.errors,
        confirmed_wrong: t.confirmed_wrong,
        failures: t.failures,
    })
}

/// Run every case with one model.
pub fn run(model: &dyn Model, cases: &Path, owner: &str) -> Result<EvalReport> {
    run_with(&|_| Box::new(model), cases, owner)
}
