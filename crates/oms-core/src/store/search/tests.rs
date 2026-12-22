use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn temp_dir(name: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "oms-search-test-{}-{}-{seq}",
        name,
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    dir
}

fn make_part(dir: &Path, name: &str, at: u64, skip: u64, size: Option<u64>, data: &[u8]) -> Part {
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    let file = fs::File::open(&path).unwrap();
    let size = size.unwrap_or_else(|| (data.len() as u64).saturating_sub(skip));
    Part {
        at,
        skip,
        size,
        file,
    }
}

#[test]
fn validates_query_and_limit_bounds() {
    let err = search(vec![], "", 0, 1).unwrap_err();
    assert_eq!(err.kind, crate::types::FailureKind::InvalidRequest);

    let too_long = "a".repeat(MAX_QUERY + 1);
    let err = search(vec![], &too_long, 0, 1).unwrap_err();
    assert_eq!(err.kind, crate::types::FailureKind::InvalidRequest);

    let err = search(vec![], "ok", 0, 0).unwrap_err();
    assert_eq!(err.kind, crate::types::FailureKind::InvalidRequest);

    let err = search(vec![], "ok", 0, MAX_LIMIT + 1).unwrap_err();
    assert_eq!(err.kind, crate::types::FailureKind::InvalidRequest);

    // Exact boundary values succeed on empty parts.
    let max_q = "a".repeat(MAX_QUERY);
    let v = search(vec![], &max_q, 0, MAX_LIMIT).unwrap();
    assert_eq!(v["matches"], serde_json::json!([]));
    assert!(v["next"].is_null());
    assert_eq!(v["gaps"], serde_json::json!([]));
}

#[test]
fn literal_case_sensitive_and_regex_metacharacters() {
    let dir = temp_dir("literal");
    let data = b"error ERROR a.*b[0](c)+? A.*B[0](C)+?\n";
    let part = make_part(&dir, "p0", 0, 0, None, data);

    let v = search(vec![part], "a.*b[0](c)+?", 0, 10).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), 12);
    assert!(
        matches[0]["text"]
            .as_str()
            .unwrap()
            .contains("a.*b[0](c)+?")
    );
    assert!(v["next"].is_null());

    let part2 = make_part(&dir, "p0b", 0, 0, None, data);
    let v2 = search(vec![part2], "ERROR", 0, 10).unwrap();
    assert_eq!(v2["matches"].as_array().unwrap().len(), 1);
    assert_eq!(v2["matches"][0]["offset"].as_u64().unwrap(), 6);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn matches_across_contiguous_parts_and_respects_skip_and_snapshot_size() {
    let dir = temp_dir("contiguous");
    // Part 0 has extra trailing bytes beyond its snapshot size that must not be read.
    let p0 = make_part(&dir, "p0", 0, 0, Some(9), b"hello nee_IGNORED");
    // Part 1 is contiguous at 9, with a non-zero file skip prefix.
    let p1 = make_part(&dir, "p1", 9, 5, None, b"SKIP!dle world\n");

    let v = search(vec![p0, p1], "needle", 0, 10).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), 6);
    assert_eq!(matches[0]["text"].as_str().unwrap(), "hello needle world");
    assert!(v["next"].is_null());
    assert_eq!(v["gaps"], serde_json::json!([]));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn never_crosses_gap_and_reports_encountered_gaps() {
    let dir = temp_dir("gaps");
    let p0 = make_part(&dir, "p0", 0, 0, None, b"alpha foo");
    let p1 = make_part(&dir, "p1", 500, 0, None, b"bar omega foo");

    // "foobar" must not match across the gap [9, 500).
    let v = search(vec![p0, p1], "foobar", 0, 10).unwrap();
    assert_eq!(v["matches"].as_array().unwrap().len(), 0);
    assert_eq!(v["gaps"], serde_json::json!([{"from": 9, "to": 500}]));
    assert!(v["next"].is_null());

    // Snippets for "foo" must not pull text across the gap.
    let p0 = make_part(&dir, "p0", 0, 0, None, b"alpha foo");
    let p1 = make_part(&dir, "p1", 500, 0, None, b"bar omega foo");
    let v = search(vec![p0, p1], "foo", 0, 10).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), 6);
    assert_eq!(matches[0]["text"].as_str().unwrap(), "alpha foo");
    assert_eq!(matches[1]["offset"].as_u64().unwrap(), 510);
    assert_eq!(matches[1]["text"].as_str().unwrap(), "bar omega foo");
    assert_eq!(v["gaps"], serde_json::json!([{"from": 9, "to": 500}]));

    // Starting inside the gap reports [offset, seg.start).
    let p0 = make_part(&dir, "p0", 0, 0, None, b"alpha foo");
    let p1 = make_part(&dir, "p1", 500, 0, None, b"bar omega foo");
    let v = search(vec![p0, p1], "foo", 200, 10).unwrap();
    assert_eq!(v["matches"].as_array().unwrap().len(), 1);
    assert_eq!(v["matches"][0]["offset"].as_u64().unwrap(), 510);
    assert_eq!(v["gaps"], serde_json::json!([{"from": 200, "to": 500}]));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn matches_across_read_chunk_and_scan_cap_boundaries_without_duplication() {
    let dir = temp_dir("boundaries");
    // Place matches straddling chunk boundary (256), scan cap boundary (512),
    // and ending at/starting at a later cap boundary.
    let mut data = vec![b'x'; 1200];
    let needle = b"NEEDLE";
    let positions = [253usize, 509, 520, 1194];
    for &pos in &positions {
        data[pos..pos + needle.len()].copy_from_slice(needle);
    }

    let mut found_offsets = Vec::new();
    let mut cursor = Some(0u64);
    let mut calls = 0;
    while let Some(off) = cursor {
        calls += 1;
        assert!(calls < 20, "cursor did not advance");
        let p = make_part(&dir, "p0", 0, 0, None, &data);
        let res = search_with_bounds(vec![p], "NEEDLE", off, 20, 512, 256, false).unwrap();
        for m in res.matches {
            found_offsets.push(m.offset);
            assert!(m.text.contains("NEEDLE"));
            assert!(m.text.len() <= (SNIPPET_CONTEXT as usize) * 2 + needle.len());
        }
        cursor = res.next;
    }
    assert_eq!(
        found_offsets,
        positions.iter().map(|&p| p as u64).collect::<Vec<_>>()
    );
    assert!(calls >= 3, "expected multiple capped calls, got {calls}");

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn scan_cap_at_segment_end_resumes_across_gap() {
    let dir = temp_dir("cap_gap");
    let d0 = vec![b'a'; 512];
    let d1 = b"bbbNEEDLEccc";

    let p0 = make_part(&dir, "p0", 0, 0, None, &d0);
    let p1 = make_part(&dir, "p1", 1000, 0, None, d1);
    let r1 = search_with_bounds(vec![p0, p1], "NEEDLE", 0, 10, 512, 256, false).unwrap();
    assert!(r1.matches.is_empty());
    assert!(r1.gaps.is_empty());
    assert_eq!(r1.next, Some(512));

    let p0 = make_part(&dir, "p0", 0, 0, None, &d0);
    let p1 = make_part(&dir, "p1", 1000, 0, None, d1);
    let r2 = search_with_bounds(vec![p0, p1], "NEEDLE", 512, 10, 512, 256, false).unwrap();
    assert_eq!(r2.matches.len(), 1);
    assert_eq!(r2.matches[0].offset, 1003);
    assert_eq!(r2.gaps.len(), 1);
    assert_eq!((r2.gaps[0].from, r2.gaps[0].to), (512, 1000));
    assert_eq!(r2.next, None);

    let _ = fs::remove_dir_all(dir);
}

/// Lists, one byte of `log` at a time from `at` on, occurrences that do not
/// overlap and runs of `None`, which stands for a byte that was not kept.
fn naive_scan(log: &[Option<u8>], query: &str, mut at: usize) -> (Vec<u64>, Vec<(u64, u64)>) {
    let query: Vec<_> = query.bytes().map(Some).collect();
    let (mut found, mut gaps) = (Vec::new(), Vec::new());
    while at < log.len() {
        let from = at as u64;
        if log[at..].starts_with(&query) {
            found.push(from);
            at += query.len();
        } else if log[at].is_some() {
            at += 1;
        } else {
            at += log[at..].iter().take_while(|b| b.is_none()).count();
            gaps.push((from, at as u64));
        }
    }
    (found, gaps)
}

/// Follows the cursor from `start` to the end, as a caller does. Every page must
/// move it forward, and together they must list what `naive_scan` does.
fn check_pages(
    parts: &[Part],
    log: &[Option<u8>],
    query: &str,
    start: usize,
    limit: usize,
    cap: usize,
    chunk: usize,
) {
    let layout: Vec<_> = parts.iter().map(|p| (p.at, p.size)).collect();
    let case =
        format!("{query:?} in {layout:?} at {start}, limit {limit}, cap {cap}, read {chunk}");
    let again = |p: &Part| Part {
        file: p.file.try_clone().unwrap(),
        ..*p
    };
    let (mut found, mut gaps, mut cursor) = (Vec::new(), Vec::new(), Some(start as u64));
    while let Some(at) = cursor {
        let parts = parts.iter().map(again).collect();
        let page =
            search_with_bounds(parts, query, at, limit, cap as u64, chunk, false).expect(&case);
        cursor = page.next;
        let ahead = cursor.is_none_or(|next| at < next && next < log.len() as u64);
        assert!(ahead, "{case}: cursor {at} to {cursor:?}");
        let end = cursor.unwrap_or(log.len() as u64);
        for m in &page.matches {
            assert!(
                at <= m.offset && m.offset + query.len() as u64 <= end,
                "{case}: match outside page"
            );
        }
        for gap in &page.gaps {
            assert!(
                at <= gap.from && gap.from < gap.to && gap.to <= end,
                "{case}: gap outside page"
            );
        }
        let seen = &log[at as usize..end as usize];
        let bounded = page.matches.len() <= limit && seen.iter().flatten().count() <= cap;
        assert!(bounded, "{case}: too much from {at} to {cursor:?}");
        found.extend(page.matches.iter().map(|m| m.offset));
        gaps.extend(page.gaps.iter().map(|g| (g.from, g.to)));
    }
    let whole = |at: &u64| !log[*at as usize..][..query.len()].contains(&None);
    assert!(found.iter().all(whole), "{case}: {found:?} crosses a gap");
    assert_eq!((found, gaps), naive_scan(log, query, start), "{case}");
}

#[test]
fn pages_agree_with_a_naive_scan_across_small_log_splits() {
    // A cap or a read shorter than the query cannot hold a match, so the small
    // ones below start at its length. Those of production are never shorter.
    const { assert!(SCAN_CAP >= MAX_QUERY as u64 && CHUNK_SIZE >= MAX_QUERY) };
    let dir = temp_dir("naive");
    for (text, query) in [
        ("aaa", "a"),
        ("aaaaa", "aa"),
        ("aaaaaaa", "aaa"),
        ("aaabaab", "aab"),
        ("각가가", "가"),
        ("🔴🔴", "🔴"),
    ] {
        let (bytes, len, q) = (text.as_bytes(), text.len(), query.len());
        let kept: Vec<_> = text.bytes().map(Some).collect();
        let lost = [None; 3];
        // A head and two tail parts, cut anywhere, `g` and `h` bytes apart.
        for (a, b) in (0..len).flat_map(|a| (a + 1..=len).map(move |b| (a, b))) {
            for (g, h) in [(0, 0), (0, 1), (1, 0), (2, 3)] {
                let log = [&kept[..a], &lost[..g], &kept[a..b], &lost[..h], &kept[b..]].concat();
                let parts = [
                    make_part(&dir, "p0", 0, 0, None, &bytes[..a]),
                    make_part(&dir, "p1", (a + g) as u64, 0, None, &bytes[a..b]),
                    make_part(&dir, "p2", (b + g + h) as u64, 0, None, &bytes[b..]),
                ];
                // The second start can be inside a match, a character or a gap.
                for start in [0, a + g / 2] {
                    for limit in 1..=3 {
                        for (cap, chunk) in [(q, q), (2 * q + 1, q + 1), (64, q), (64, 64)] {
                            check_pages(&parts, &log, query, start, limit, cap, chunk);
                        }
                    }
                }
            }
        }
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn multi_chunk_single_line_matches_across_64k_boundary() {
    let dir = temp_dir("64k");
    let mut data = vec![b'z'; CHUNK_SIZE * 2 + 100];
    let pos = CHUNK_SIZE - 3;
    data[pos..pos + 6].copy_from_slice(b"MARKER");

    let p = make_part(&dir, "p0", 0, 0, None, &data);
    let v = search(vec![p], "MARKER", 0, 5).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), pos as u64);
    let text = matches[0]["text"].as_str().unwrap();
    assert!(text.contains("MARKER"));
    assert_eq!(text.len(), (SNIPPET_CONTEXT as usize) * 2 + 6);
    assert!(v["next"].is_null());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn early_stop_on_limit_resumes_cleanly_to_eof() {
    let dir = temp_dir("limit");
    let data = b"hit hit hit hit hit";
    let mut all = Vec::new();
    let mut cursor = Some(0u64);
    let mut calls = 0;
    while let Some(off) = cursor {
        calls += 1;
        assert!(calls <= 3);
        let p = make_part(&dir, "p0", 0, 0, None, data);
        let v = search(vec![p], "hit", off, 2).unwrap();
        for m in v["matches"].as_array().unwrap() {
            all.push(m["offset"].as_u64().unwrap());
        }
        cursor = v["next"].as_u64();
    }
    assert_eq!(all, vec![0, 4, 8, 12, 16]);
    // Match at 16 ends at 19 == data.len(), so call 3 returns next: null directly.
    assert_eq!(calls, 3);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn utf8_safe_snippets_and_sanitization_on_long_line() {
    let dir = temp_dir("utf8");
    // Build a single long line (no newlines) with multi-byte UTF-8 before and after the match,
    // plus ANSI escapes, bidi control, and a secret near the match.
    let mut line = String::new();
    for _ in 0..80 {
        line.push_str("가나");
    }
    // As in a stored log, redact at ingestion, not on each read.
    line.push_str(&crate::scrub::redact("\x1b[31m\u{202e}password=hunter2 "));
    let match_offset = line.len() as u64;
    line.push_str("오류🔴");
    line.push_str(" after ");
    for _ in 0..80 {
        line.push_str("다라");
    }

    let p = make_part(&dir, "p0", 0, 0, None, line.as_bytes());
    let v = search(vec![p], "오류🔴", 0, 5).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), match_offset);
    let text = matches[0]["text"].as_str().unwrap();
    assert!(text.contains("오류🔴"), "snippet missing query: {text:?}");
    assert!(!text.contains('\x1b'), "ANSI not stripped: {text:?}");
    assert!(!text.contains('\u{202e}'), "bidi not stripped: {text:?}");
    assert!(!text.contains("hunter2"), "secret not redacted: {text:?}");
    assert!(
        text.contains(crate::scrub::MARK),
        "missing redact mark: {text:?}"
    );
    assert!(!text.contains('\u{FFFD}'), "UTF-8 char was split: {text:?}");
    assert!(text.len() < 400, "snippet not bounded: {}", text.len());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn handles_invalid_utf8_in_haystack_gracefully() {
    let dir = temp_dir("invalid_utf8");
    let mut data = vec![0xFF, 0xFE, b' '];
    let at = data.len() as u64;
    data.extend_from_slice(b"needle");
    data.extend_from_slice(&[b' ', 0x80, 0xFF]);

    let p = make_part(&dir, "p0", 0, 0, None, &data);
    let v = search(vec![p], "needle", 0, 5).unwrap();
    let matches = v["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["offset"].as_u64().unwrap(), at);
    assert!(matches[0]["text"].as_str().unwrap().contains("needle"));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_raw_excerpt_is_redacted_before_it_is_cut() {
    let dir = temp_dir("raw");
    let mark = scrub::MARK;
    let dots = ".".repeat(110);
    let token = format!("sk-ant-{}", "a1".repeat(100));
    let value = "ab12".repeat(9);
    let edge = |what: &str| format!("-----{what} RSA {} KEY-----", "PRIVATE");
    let open = format!("{}\n{}", edge("BEGIN"), "MIIabc+/=\n".repeat(30));
    let key = format!("{open}{}\n", edge("END"));
    let password = "password=hunter2 x".to_string();
    let hidden = format!("password={mark} x");
    for (log, query, want) in [
        // What a token is known by lies too far away to be shown.
        (
            format!("{token} needle"),
            "needle",
            format!("{mark} needle"),
        ),
        // Of these only a harmless looking start is near enough.
        (
            format!("needle {dots} {token}"),
            "needle",
            format!("needle {dots} {mark}"),
        ),
        (
            format!("needle {dots} token={value}"),
            "needle",
            format!("needle {dots} token={mark}"),
        ),
        // Lines of a key, also of one that has not ended yet, and the line after it.
        (key.clone(), "MIIabc", mark.into()),
        (open, "MIIabc", mark.into()),
        (format!("{key}needle\n"), "needle", "needle".into()),
        // A match in a secret shows where one is, and not what it is.
        (password.clone(), "hunter2", hidden.clone()),
        (password.clone(), "ter2 x", hidden.clone()),
        (password, "password", hidden),
        // Colour hides no secret, and a sequence cut short hides no later line.
        (
            "password=\u{1b}[31mhunter2\u{1b}[0m needle".into(),
            "needle",
            format!("password={mark} needle"),
        ),
        (
            "\u{1b}]0;title\nneedle here\n".into(),
            "needle",
            "needle here".into(),
        ),
        (
            "one\r\na needle\r\ntwo\r\n".into(),
            "needle",
            "a needle".into(),
        ),
    ] {
        let part = make_part(&dir, "p", 0, 0, None, log.as_bytes());
        let page = search_with_bounds(vec![part], query, 0, 1, SCAN_CAP, CHUNK_SIZE, true);
        let found = &page.unwrap().matches[0];
        assert_eq!(found.offset, log.find(query).unwrap() as u64, "{log:?}");
        assert_eq!(found.text, want, "{log:?}");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_raw_log_without_secrets_reads_as_a_redacted_one() {
    let dir = temp_dir("raw_same");
    // Cut on both sides of a match, also within characters of two to four bytes.
    for shift in 0..12 {
        let line = format!("{}{}", "x".repeat(shift), "é가🔴 ".repeat(40));
        let log = format!("needle{line}needle{line}\nneedle\n{line}needle");
        let page = |raw| {
            let part = make_part(&dir, "p", 0, 0, None, log.as_bytes());
            let page =
                search_with_bounds(vec![part], "needle", 0, 20, SCAN_CAP, CHUNK_SIZE, raw).unwrap();
            serde_json::json!(page)
        };
        assert_eq!(page(true)["matches"].as_array().unwrap().len(), 4);
        assert_eq!(page(true), page(false));
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn offset_at_or_past_eof_returns_empty_and_null_next() {
    let dir = temp_dir("eof");
    let data = b"hello";
    for off in [5u64, 100] {
        let p = make_part(&dir, "p0", 0, 0, None, data);
        let v = search(vec![p], "hello", off, 5).unwrap();
        assert_eq!(v["matches"], serde_json::json!([]));
        assert!(v["next"].is_null());
        assert_eq!(v["gaps"], serde_json::json!([]));
    }
    let _ = fs::remove_dir_all(dir);
}
