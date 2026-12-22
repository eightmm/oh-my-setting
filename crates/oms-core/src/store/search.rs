//! Literal byte search over an opened snapshot: of a transcript, which was redacted
//! when it was written, or of a project's own log, which nobody redacted.
use super::Part;
use crate::{
    scrub,
    types::{Failure, Result},
};
use serde::Serialize;
use std::os::unix::fs::FileExt;

pub(super) mod project;
#[cfg(test)]
mod tests;

const MAX_QUERY: usize = 256;
const MAX_LIMIT: usize = 20;
const SCAN_CAP: u64 = 128 * 1024 * 1024;
const CHUNK_SIZE: usize = 64 * 1024;
const SNIPPET_CONTEXT: u64 = 128;
/// What is read on each side of a match in a raw log: more than a key or token is long.
const RAW_CONTEXT: u64 = 64 * 1024;

#[derive(Default, Serialize)]
struct SearchResult {
    matches: Vec<Match>,
    next: Option<u64>,
    gaps: Vec<Gap>,
}

#[derive(Debug, Serialize)]
pub struct Match {
    pub offset: u64,
    pub text: String,
}

#[derive(Serialize)]
struct Gap {
    from: u64,
    to: u64,
}

pub(super) fn search(
    parts: Vec<Part>,
    query: &str,
    offset: u64,
    limit: usize,
) -> Result<serde_json::Value> {
    let page = search_with_bounds(parts, query, offset, limit, SCAN_CAP, CHUNK_SIZE, false)?;
    Ok(serde_json::json!(page))
}

/// `raw` parts still have their secrets, so their excerpts are redacted here.
fn search_with_bounds(
    parts: Vec<Part>,
    query: &str,
    mut at: u64,
    limit: usize,
    mut budget: u64,
    chunk: usize,
    raw: bool,
) -> Result<SearchResult> {
    if !(1..=MAX_QUERY).contains(&query.len()) {
        return Err(Failure::invalid(format!(
            "query must be 1..={MAX_QUERY} bytes"
        )));
    }
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Failure::invalid(format!("limit must be 1..={MAX_LIMIT}")));
    }
    let matcher = regex::bytes::RegexBuilder::new(&regex::escape(query))
        .unicode(false)
        .build()
        .map_err(|e| Failure::invalid(e.to_string()))?;
    let context = if raw { RAW_CONTEXT } else { SNIPPET_CONTEXT };
    let mut page = SearchResult::default();
    let mut buf = vec![0; chunk];
    let end = |p: &Part| p.at.saturating_add(p.size);
    let eof = parts.last().map_or(0, end);
    // Store opens head and rotating tail in logical order. Only contiguous
    // parts may participate in the same match or excerpt.
    for segment in parts.chunk_by(|a, b| end(a) == b.at) {
        let start = segment[0].at;
        let stop = end(&segment[segment.len() - 1]);
        if stop <= at {
            continue;
        }
        if budget == 0 {
            break;
        }
        if start > at {
            page.gaps.push(Gap {
                from: at,
                to: start,
            });
            at = start;
        }
        let until = stop.min(at.saturating_add(budget));
        budget -= until - at;
        while at < until {
            let n = (until - at).min(chunk as u64) as usize;
            if n < query.len() {
                break;
            }
            let bytes = &mut buf[..n];
            read(segment, at, bytes)?;
            let base = at;
            for found in matcher.find_iter(bytes) {
                let offset = base + found.start() as u64;
                at = base + found.end() as u64;
                let from = start.max(offset.saturating_sub(context));
                let to = stop.min(at.saturating_add(context));
                let mut excerpt = vec![0; (to - from) as usize];
                read(segment, from, &mut excerpt)?;
                let cut = if raw { redacted } else { snippet };
                let text = cut(&excerpt, (offset - from) as usize, (at - from) as usize);
                page.matches.push(Match { offset, text });
                if page.matches.len() == limit {
                    page.next = (at < eof).then_some(at);
                    return Ok(page);
                }
            }
            // Recheck incomplete prefixes after a buffer or page boundary,
            // but never return an occurrence overlapping the previous one.
            at = at.max(base + (n - query.len() + 1) as u64);
        }
        if until < stop {
            break;
        }
        at = stop;
    }
    page.next = (at < eof).then_some(at);
    Ok(page)
}

/// Never silently skip bytes if a file shrinks after its size was recorded.
fn read(parts: &[Part], mut at: u64, mut dest: &mut [u8]) -> Result<()> {
    for part in parts {
        let pos = at - part.at;
        if pos >= part.size {
            continue;
        }
        let n = (part.size - pos).min(dest.len() as u64) as usize;
        part.file.read_exact_at(&mut dest[..n], part.skip + pos)?;
        dest = &mut dest[n..];
        if dest.is_empty() {
            return Ok(());
        }
        at += n as u64;
    }
    Err(Failure::invalid("incomplete transcript snapshot"))
}

/// The snippet of a raw log. All that was read around the match is redacted before it
/// is cut, since half a key or token passes for plain text.
fn redacted(bytes: &[u8], start: usize, end: usize) -> String {
    let clean = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        // By line, as in a transcript: a control sequence cut short hides no later line.
        let text: String = text.split_inclusive('\n').map(scrub::plain).collect();
        scrub::redact(&text).into_owned()
    };
    let (text, before) = (clean(bytes), clean(&bytes[..start]));
    let (text, hit) = (text.as_bytes(), &bytes[start..end]);
    // The match begins where these two part, or at the mark if a secret holds it.
    let same = text.iter().zip(before.as_bytes());
    let start = same.take_while(|(a, b)| a == b).count();
    let kept = text[start..].starts_with(hit);
    let end = start + if kept { hit.len() } else { 0 };
    let from = start.saturating_sub(SNIPPET_CONTEXT as usize);
    let to = text.len().min(end + SNIPPET_CONTEXT as usize);
    snippet(&text[from..to], start - from, end - from)
}

fn snippet(bytes: &[u8], start: usize, end: usize) -> String {
    let left = bytes[..start]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let right = bytes[end..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |i| i + end);
    let mut raw = &bytes[left..right];
    while raw.first().is_some_and(|b| b & 0xc0 == 0x80) {
        raw = &raw[1..];
    }
    if let Err(e) = std::str::from_utf8(raw)
        && e.error_len().is_none()
    {
        raw = &raw[..e.valid_up_to()];
    }
    scrub::visible(&String::from_utf8_lossy(raw), true)
}
