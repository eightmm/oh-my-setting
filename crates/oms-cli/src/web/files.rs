//! The files that came of a run on another machine: a list, the beginning of one, and its
//! bytes. They are read from here; no machine is asked for them.
use super::{
    DOWNLOADS, Server, act,
    api::{Query, of_run},
    http::{Out, Refusal, Reply},
    picture::{self, Kind},
};
use hyper::{
    HeaderMap, Response, StatusCode,
    body::Bytes,
    header::{self, HeaderName, HeaderValue},
};
use oms_core::{
    remote::{self, Record, Row},
    scrub,
    types::Failure,
};
use serde_json::{Value, json};
use std::{
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
};
use tokio::sync::{OwnedSemaphorePermit, mpsc};

/// Of a file in the page.
const SHOWN: u64 = 64 * 1024;
const PIECE: u64 = 64 * 1024;

fn record(server: &Server, id: &str) -> Result<Record, Refusal> {
    remote::load(&server.manager.store, id).map_err(act::refused)
}

fn open(server: &Server, id: &str, from: &str) -> Result<(File, Row, Record), Refusal> {
    let record = record(server, id)?;
    let opened = remote::open(&server.manager.store, &record, from);
    let (file, row) = opened.map_err(act::refused)?;
    Ok((file, row, record))
}

pub async fn list(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&[])?;
    of_run(server, id, |server, id| {
        let record = record(server, id)?;
        let Some((to, manifest, why)) = remote::manifest(&server.manager.store, &record) else {
            return Ok(json!({"machine": record.machine, "collected": "none", "files": []}));
        };
        let row = |(row, why): (&Row, Option<String>)| {
            json!({
                "from": row.from,
                "size": row.size,
                "level": row.level,
                "collected_at": row.collected_at,
                "provisional": row.provisional,
                "printed": row.printed(&record),
                // What is asked for it is refused with these words.
                "withheld": why,
            })
        };
        let files: Vec<_> = manifest.files.iter().zip(why).map(row).collect();
        Ok(json!({
            "directory": to,
            "machine": record.machine,
            "collected": manifest.collected,
            "later_runs": manifest.later_runs,
            "files": files,
        }))
    })
    .await
}

/// The beginning of a file as text, or the end of what the run printed.
pub async fn preview(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&["from"])?;
    let from = query.need("from")?.to_string();
    of_run(server, id, move |server, id| {
        let (mut file, row, record) = open(server, id, &from)?;
        let failed = |e: io::Error| Refusal::from(Failure::from(e));
        if !row.printed(&record) {
            let kind = picture::kind(&mut file, row.size.unwrap_or(u64::MAX)).map_err(failed)?;
            match kind {
                Some(Kind::Picture { width, height, .. }) => {
                    return Ok(json!({"picture": {"width": width, "height": height}}));
                }
                Some(Kind::TooLarge) => return Ok(json!({"binary": true, "too_large": true})),
                Some(Kind::Pdf) => return Ok(json!({"pdf": true})),
                None => file.rewind().map_err(failed)?,
            }
        }
        let cut = row.size > Some(SHOWN);
        let end = cut && row.printed(&record);
        if end {
            file.seek(SeekFrom::End(-(SHOWN as i64))).map_err(failed)?;
        }
        let mut bytes = Vec::new();
        file.take(SHOWN).read_to_end(&mut bytes).map_err(failed)?;
        if bytes.contains(&0) {
            return Ok(json!({"binary": true}));
        }
        let text = String::from_utf8_lossy(&bytes);
        let text = match cut {
            true => whole(&text, end),
            false => &text,
        };
        Ok(json!({"text": scrub::redact(text), "cut": cut}))
    })
    .await
}

/// Without what the cut may have split: half a key is not known as one.
pub fn whole(text: &str, end: bool) -> &str {
    let part = |c: char| c.is_ascii_alphanumeric() || "+/=_.~:@%\\-\u{fffd}".contains(c);
    if !end {
        // A password may have any letter; but one long line of data has no space for long.
        return match text.rfind(char::is_whitespace) {
            Some(at) if text.len() - at < 4096 => text[..at].trim_end(),
            _ => text.trim_end_matches(part),
        };
    }
    // The name of a value stands before it in its line.
    let rest = text.split_once(['\n', '\r']).map(|(_, rest)| rest);
    let text = rest.unwrap_or_else(|| text.trim_start_matches(part));
    // The beginning of a longer key is not there to know it by.
    match text.split_once("-----END ") {
        Some((before, after)) if !before.contains("-----BEGIN ") => {
            after.split_once('\n').map_or("", |(_, rest)| rest)
        }
        _ => text,
    }
}

/// The bytes of a file as they came, whole or one range of them. With `shown` only those of
/// a picture that the page may show.
pub async fn send(
    server: &Arc<Server>,
    id: &str,
    query: &Query<'_>,
    headers: &HeaderMap,
    empty: bool,
    shown: bool,
) -> Result<Reply, Refusal> {
    // Another `at` is another address of the picture, for a browser that keeps the last one.
    query.only(if shown { &["from", "at"] } else { &["from"] })?;
    let from = query.need("from")?.to_string();
    let name = from.clone();
    let opened = of_run(server, id, move |server, id| {
        let (mut file, row, record) = open(server, id, &from)?;
        if row.printed(&record) {
            let why = "this is what the run printed; it may hold keys, so it is only shown, \
                       with those that OMS recognizes left out";
            return Err(Refusal::new(StatusCode::CONFLICT, "refused", why));
        }
        let mut mime = picture::FILE;
        if shown {
            let size = row.size.unwrap_or(u64::MAX);
            let kind = picture::kind(&mut file, size).map_err(Failure::from)?;
            let Some(kind @ (Kind::Picture { .. } | Kind::Pdf)) = kind else {
                let why = "this is no picture that the page shows, and no PDF";
                return Err(Refusal::new(StatusCode::CONFLICT, "refused", why));
            };
            mime = kind.mime();
        }
        Ok(Body {
            file,
            size: row.size.unwrap_or_default(),
            tag: row.checksum.as_ref().map(|sum| format!("\"{sum}\"")),
            mime,
            name,
            holds: Box::new(move |m| row.holds(m)),
        })
    });
    let body = opened.await?;
    let place = match shown {
        true => server.shown.turn().await?,
        false => {
            let place = server.downloads.clone().try_acquire_owned();
            place.map_err(|_| Refusal::busy(&format!("{DOWNLOADS} downloads run already")))?
        }
    };
    reply(place, body, headers, empty)
}

/// A file to send, as what its first bytes say that it is.
pub struct Body {
    pub file: File,
    pub size: u64,
    pub tag: Option<String>,
    pub mime: &'static str,
    /// Of which the last part is told.
    pub name: String,
    /// Whether nobody has changed it since.
    pub holds: Box<dyn Fn(&Metadata) -> bool + Send>,
}

/// All of it, or the part that is asked for. The place is kept until the last byte.
pub fn reply(
    place: OwnedSemaphorePermit,
    body: Body,
    headers: &HeaderMap,
    empty: bool,
) -> Result<Reply, Refusal> {
    let Body {
        mut file,
        size,
        tag,
        mime,
        name,
        holds,
    } = body;
    let one = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    // To what is here of another file nothing of this one belongs.
    let same = one(header::IF_RANGE).is_none_or(|had| Some(had) == tag.as_deref());
    let part = one(header::RANGE).filter(|_| same && !empty);
    let part = part.and_then(|text| range(text, size));
    let mut say = Vec::new();
    let (status, start, left) = match part {
        None => (StatusCode::OK, 0, size),
        Some(Some((first, last))) => {
            say.push((
                header::CONTENT_RANGE,
                format!("bytes {first}-{last}/{size}"),
            ));
            (StatusCode::PARTIAL_CONTENT, first, last - first + 1)
        }
        Some(None) => {
            let why = "the file ends before that";
            let why = Refusal::new(StatusCode::RANGE_NOT_SATISFIABLE, "invalid_request", why);
            let end = (header::CONTENT_RANGE, format!("bytes */{size}"));
            return Ok(with(why.into(), vec![end]));
        }
    };
    let out = if empty {
        Out::Text(Bytes::new())
    } else {
        file.seek(SeekFrom::Start(start)).map_err(Failure::from)?;
        let (to, more) = mpsc::channel(2);
        tokio::task::spawn_blocking(move || {
            // Until the last piece is read, or nobody takes them any more.
            let _place = place;
            pass(&mut file, &holds, left, &to);
        });
        Out::File { left, more }
    };
    say.extend([
        (header::CONTENT_TYPE, mime.into()),
        (header::CONTENT_DISPOSITION, saved_as(&name, mime)),
        (header::ACCEPT_RANGES, "bytes".into()),
        (header::CONTENT_LENGTH, left.to_string()),
    ]);
    say.extend(tag.map(|tag| (header::ETAG, tag)));
    let mut reply = Response::new(out);
    *reply.status_mut() = status;
    Ok(with(reply, say))
}

fn with(mut reply: Reply, headers: Vec<(HeaderName, String)>) -> Reply {
    for (name, text) in headers {
        if let Ok(value) = HeaderValue::from_str(&text) {
            reply.headers_mut().insert(name, value);
        }
    }
    reply
}

/// Reads on until the end or until somebody changes the file: then the reply breaks off, and
/// the browser knows that it has not all of it.
fn pass(
    file: &mut File,
    holds: &dyn Fn(&Metadata) -> bool,
    mut left: u64,
    to: &mpsc::Sender<io::Result<Bytes>>,
) {
    while left > 0 {
        let mut piece = Vec::new();
        let read = file.take(PIECE.min(left)).read_to_end(&mut piece);
        let same = file.metadata().is_ok_and(|m| holds(&m));
        let piece = match read {
            Ok(1..) if same => Ok(Bytes::from(piece)),
            Ok(_) => Err(io::ErrorKind::UnexpectedEof.into()),
            Err(e) => Err(e),
        };
        left -= piece.as_ref().map_or(left, |p| p.len() as u64);
        if to.blocking_send(piece).is_err() {
            return;
        }
    }
}

/// The first and the last byte that `Range` asks for: none inside if there are none such
/// bytes, and nothing at all where the whole file is the answer.
fn range(text: &str, size: u64) -> Option<Option<(u64, u64)>> {
    let (first, last) = text.strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| -> Option<u64> {
        let digits = text.bytes().all(|b| b.is_ascii_digit());
        text.parse().ok().filter(|_| digits)
    };
    let (first, last) = match (first, last) {
        ("", last) => match number(last)? {
            0 => return Some(None),
            n => (size.saturating_sub(n), u64::MAX),
        },
        (first, "") => (number(first)?, u64::MAX),
        (first, last) => (number(first)?, number(last)?),
    };
    if first > last {
        return None;
    }
    Some((first < size).then(|| (first, last.min(size - 1))))
}

/// With the last part of its name, as RFC 6266 has it for any letter.
pub(super) fn saved_as(from: &str, mime: &str) -> String {
    let name = from.rsplit('/').next().unwrap_or_default();
    let plain = |b: u8| b.is_ascii_alphanumeric() || b".-_".contains(&b);
    let name = name.bytes().map(|b| match plain(b) {
        true => char::from(b).to_string(),
        false => format!("%{b:02X}"),
    });
    let how = if mime == picture::FILE {
        "attachment"
    } else {
        "inline"
    };
    format!("{how}; filename*=UTF-8''{}", name.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::whole;

    #[test]
    fn a_cut_leaves_no_half_of_a_key() {
        let url = "a line\nftp://me:Tr0ub&dor";
        assert_eq!(whole(url, false), "a line");
        let data = format!("one {};ab", "1,".repeat(4096));
        assert_eq!(whole(&data, false), &data[..data.len() - 2]);
        assert_eq!(whole("word: hunter2\nnext", true), "next");
        // Of one long line at least the first word goes.
        assert_eq!(whole("hunter2 and more", true), " and more");
        let body = "Zm9v\nYmFy\n-----END PRIVATE KEY-----\nthe rest\n";
        assert_eq!(whole(body, true), "the rest\n");
        let both = format!("x\n-----BEGIN PRIVATE KEY-----\n{body}");
        assert_eq!(whole(&both, true), &both[2..]);
    }
}
