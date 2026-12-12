//! Append-only inbox: one markdown file per device per local date.

use crate::ids::{new_note_id, NoteId};
use crate::kb::Kb;
use crate::text::nfc;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset};
use fs4::FileExt;
use regex::Regex;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: NoteId,
    pub device: String,
    pub captured_at: DateTime<FixedOffset>,
    pub text: String,
}

fn header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^## (\d{2}:\d{2}:\d{2})([+-]\d{2}:\d{2}) · (n_\d{14}_[a-z2-7]{13})$").unwrap()
    })
}

/// Append a note to this device's inbox file for `now`'s local date.
pub fn append(kb: &Kb, text: &str, now: DateTime<FixedOffset>) -> Result<Note> {
    if text.trim().is_empty() {
        bail!("note text is empty");
    }
    let text = nfc(text);
    let id = new_note_id(now.naive_local());
    let entry = format!("## {} · {}\n{}\n\n", now.format("%H:%M:%S%:z"), id, text);

    fs::create_dir_all(kb.inbox_dir())?;
    fs::create_dir_all(kb.pith_dir())?;
    let path = kb.inbox_dir().join(format!("{}.md", now.format("%Y-%m-%d")));

    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(kb.pith_dir().join("inbox.lock"))
        .context("opening inbox lock")?;
    FileExt::lock(&lock).context("locking inbox")?;
    let result = (|| -> Result<()> {
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        f.write_all(entry.as_bytes())?;
        f.sync_data()?;
        Ok(())
    })();
    let _ = FileExt::unlock(&lock);
    result.with_context(|| format!("appending to {}", path.display()))?;

    Ok(Note { id, device: kb.device.clone(), captured_at: now, text })
}

/// Read every note from every device, sorted by capture time then id.
/// Does not take the write lock: appends are whole-entry writes.
pub fn read_all(kb: &Kb) -> Result<Vec<Note>> {
    let mut notes = Vec::new();
    let root = kb.inbox_root();
    if !root.is_dir() {
        return Ok(notes);
    }
    for dev in fs::read_dir(&root)? {
        let dev = dev?;
        if !dev.file_type()?.is_dir() {
            continue;
        }
        let device = dev.file_name().to_string_lossy().into_owned();
        for file in fs::read_dir(dev.path())? {
            let path = file?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(date) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            let content = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            parse_file(&content, &date, &device, &mut notes);
        }
    }
    notes.sort_by(|a, b| a.captured_at.cmp(&b.captured_at).then_with(|| a.id.cmp(&b.id)));
    Ok(notes)
}

fn parse_file(content: &str, date: &str, device: &str, out: &mut Vec<Note>) {
    // (time, offset, id, body) for the note being collected; text before the
    // first header can't be attributed to a note and is ignored.
    let mut cur: Option<(String, String, String, String)> = None;
    let flush = |cur: Option<(String, String, String, String)>, out: &mut Vec<Note>| {
        let Some((time, off, id, mut body)) = cur else { return };
        if body.ends_with("\n\n") {
            body.truncate(body.len() - 2);
        } else if body.ends_with('\n') {
            body.pop();
        }
        let Ok(at) = DateTime::parse_from_rfc3339(&format!("{date}T{time}{off}")) else { return };
        out.push(Note { id: NoteId::new(id), device: device.to_string(), captured_at: at, text: body });
    };
    for line in content.split_inclusive('\n') {
        let bare = line.strip_suffix('\n').unwrap_or(line);
        if let Some(c) = header_re().captures(bare) {
            flush(cur.take(), out);
            cur = Some((c[1].to_string(), c[2].to_string(), c[3].to_string(), String::new()));
        } else if let Some((_, _, _, body)) = cur.as_mut() {
            body.push_str(line);
        }
    }
    flush(cur, out);
}
