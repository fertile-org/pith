//! Append-only inbox: one markdown file per device per local date.

use crate::ids::{new_note_id, NoteId};
use crate::kb::Kb;
use crate::text::nfc;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset};
use fs4::FileExt;
use regex::Regex;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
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

/// A line that is a header, or a header behind one or more backslashes.
fn is_header_like(line: &str) -> bool {
    header_re().is_match(line.trim_start_matches('\\'))
}

/// Body lines that look like headers get one extra leading backslash.
fn escape(text: &str) -> String {
    text.split('\n')
        .map(|l| if is_header_like(l) { format!("\\{l}") } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Append a note to this device's inbox file for `now`'s local date.
pub fn append(kb: &Kb, text: &str, now: DateTime<FixedOffset>) -> Result<Note> {
    crate::knowledge_format::check(&kb.root)?;
    if text.trim().is_empty() {
        bail!("note text is empty");
    }
    let text = nfc(text);
    let id = new_note_id(now.naive_local());
    let entry = format!("## {} · {}\n{}\n\n", now.format("%H:%M:%S%:z"), id, escape(&text));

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
        crate::knowledge_format::check(&kb.root)?;
        fs::create_dir_all(kb.inbox_dir())?;
        let mut f = OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        // A torn tail must not swallow the new header.
        let len = f.metadata()?.len();
        let mut entry = entry;
        if len > 0 {
            f.seek(SeekFrom::Start(len - 1))?;
            let mut last = [0u8; 1];
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                entry.insert(0, '\n');
            }
        }
        f.write_all(entry.as_bytes())?;
        f.sync_data()?;
        Ok(())
    })();
    let _ = FileExt::unlock(&lock);
    result.with_context(|| format!("appending to {}", path.display()))?;

    Ok(Note { id, device: kb.device.clone(), captured_at: now, text })
}

/// Read every note from every device, sorted by capture time then id.
/// Holds a shared lock, so it never sees an append in flight; an entry
/// without its terminating blank line (a crash) is skipped as incomplete.
pub fn read_all(kb: &Kb) -> Result<Vec<Note>> {
    let mut notes = Vec::new();
    fs::create_dir_all(kb.pith_dir())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(kb.pith_dir().join("inbox.lock"))
        .context("opening inbox lock")?;
    FileExt::lock_shared(&lock).context("locking inbox for read")?;
    let result = read_locked(kb, &mut notes);
    let _ = FileExt::unlock(&lock);
    result?;
    notes.sort_by(|a, b| a.captured_at.cmp(&b.captured_at).then_with(|| a.id.cmp(&b.id)));
    Ok(notes)
}

fn read_locked(kb: &Kb, notes: &mut Vec<Note>) -> Result<()> {
    let root = kb.inbox_root();
    if !root.is_dir() {
        return Ok(());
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
            // Lossy: a torn multi-byte character must not make the whole day unreadable.
            let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            parse_file(&String::from_utf8_lossy(&bytes), &date, &device, notes);
        }
    }
    Ok(())
}

/// A line a crashed append can leave behind: NUL padding, a broken character,
/// or a strict prefix of a note header.
fn is_torn_debris(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^(?:[\x00\x{FFFD}]+|#{1,2}(?: [0-9:+\-]*(?: ·(?: n_[0-9a-z_]*)?)?)?(?: ?\x{FFFD})?)$").unwrap()
    });
    re.is_match(line)
}

/// Drop torn debris from the end of an entry that lacks its terminating
/// blank line, so the note before a torn append is not lost with it.
fn strip_torn_tail(body: &mut String) {
    while !body.ends_with("\n\n") {
        let trimmed = body.strip_suffix('\n').unwrap_or(body);
        let start = trimmed.rfind('\n').map_or(0, |i| i + 1);
        if trimmed[start..].is_empty() || !is_torn_debris(&trimmed[start..]) {
            break;
        }
        body.truncate(start);
    }
}

fn parse_file(content: &str, date: &str, device: &str, out: &mut Vec<Note>) {
    // (time, offset, id, body) for the note being collected; text before the
    // first header can't be attributed to a note and is ignored.
    let mut cur: Option<(String, String, String, String)> = None;
    let flush = |cur: Option<(String, String, String, String)>, out: &mut Vec<Note>| {
        let Some((time, off, id, mut body)) = cur else { return };
        strip_torn_tail(&mut body);
        if !body.ends_with("\n\n") {
            return; // incomplete entry
        }
        body.truncate(body.len() - 2);
        let Ok(at) = DateTime::parse_from_rfc3339(&format!("{date}T{time}{off}")) else { return };
        out.push(Note { id: NoteId::new(id), device: device.to_string(), captured_at: at, text: body });
    };
    for line in content.split_inclusive('\n') {
        let bare = line.strip_suffix('\n').unwrap_or(line);
        if let Some(c) = header_re().captures(bare) {
            flush(cur.take(), out);
            cur = Some((c[1].to_string(), c[2].to_string(), c[3].to_string(), String::new()));
        } else if let Some((_, _, _, body)) = cur.as_mut() {
            if bare.starts_with('\\') && is_header_like(bare) {
                body.push_str(&line[1..]);
            } else {
                body.push_str(line);
            }
        }
    }
    flush(cur, out);
}
