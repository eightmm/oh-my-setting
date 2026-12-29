//! What a file is, if it is a picture that the page may show or a PDF: by its first bytes and never by its name. An SVG is none: it can hold a script.
use std::io::{self, Read, Seek, SeekFrom};

/// A larger one is only downloaded.
const BYTES: u64 = 8 * 1024 * 1024;
/// So many are 160 MB in a browser, however few bytes the file has.
const PIXELS: u64 = 40_000_000;
/// Before the size of a JPEG comes what a camera wrote, in parts of at most 64 KiB.
const PARTS: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Kind {
    Picture {
        mime: &'static str,
        width: u64,
        height: u64,
    },
    /// Or one that does not say how large it is.
    TooLarge,
    /// The browser shows it in its own viewer, apart from the page.
    Pdf,
}

impl Kind {
    pub fn word(&self) -> &'static str {
        match self {
            Self::Picture { .. } => "picture",
            Self::TooLarge => "file",
            Self::Pdf => "pdf",
        }
    }
    /// As what its bytes are sent. A page among them would act here with our login.
    pub fn mime(&self) -> &'static str {
        match self {
            Self::Picture { mime, .. } => mime,
            Self::TooLarge => FILE,
            Self::Pdf => "application/pdf",
        }
    }
}

/// What a browser only saves.
pub const FILE: &str = "application/octet-stream";

/// None for anything else. Reads a little from the beginning on, and leaves off anywhere.
pub fn kind(file: &mut (impl Read + Seek), size: u64) -> io::Result<Option<Kind>> {
    let mut head = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.take(30).read_to_end(&mut head)?;
    let (mime, sides) = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", png(&head))
    } else if head.starts_with(b"\xff\xd8\xff") {
        ("image/jpeg", jpeg(file)?)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        ("image/webp", webp(&head))
    } else if head.starts_with(b"%PDF-") {
        return Ok(Some(Kind::Pdf));
    } else {
        return Ok(None);
    };
    let fits = |(width, height): &(u64, u64)| (1..=PIXELS).contains(&(width * height));
    Ok(Some(match sides.filter(fits).filter(|_| size <= BYTES) {
        Some((width, height)) => Kind::Picture {
            mime,
            width,
            height,
        },
        None => Kind::TooLarge,
    }))
}

fn big(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, b| n << 8 | u64::from(*b))
}

fn little(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b))
}

fn png(head: &[u8]) -> Option<(u64, u64)> {
    let sides = head.get(12..24)?.strip_prefix(b"IHDR")?;
    Some((big(&sides[..4]), big(&sides[4..])))
}

fn webp(head: &[u8]) -> Option<(u64, u64)> {
    let head = head.get(..30)?;
    match &head[12..16] {
        b"VP8X" => Some((little(&head[24..27]) + 1, little(&head[27..30]) + 1)),
        b"VP8L" if head[20] == 0x2f => {
            let bits = little(&head[21..25]);
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8 " if head[23..26] == [0x9d, 0x01, 0x2a] => Some((
            little(&head[26..28]) & 0x3fff,
            little(&head[28..30]) & 0x3fff,
        )),
        _ => None,
    }
}

/// From its frame header. A file that ends or goes wrong before says nothing.
fn jpeg(file: &mut (impl Read + Seek)) -> io::Result<Option<(u64, u64)>> {
    file.seek(SeekFrom::Start(2))?;
    for _ in 0..PARTS {
        let mut part = Vec::new();
        file.by_ref().take(9).read_to_end(&mut part)?;
        let &[0xff, mark, ref rest @ ..] = &part[..] else {
            break;
        };
        let &[a, b, _, h1, h2, w1, w2] = rest else {
            break;
        };
        match mark {
            // Tables, which have numbers of the same row.
            0xc4 | 0xc8 | 0xcc => {}
            0xc0..=0xcf => return Ok(Some((big(&[w1, w2]), big(&[h1, h2])))),
            // The picture itself, or its end. The others have no length: a decoder goes on right
            // after them, and what is read here as one could lead past the true header.
            0 | 1 | 0xd0..=0xda | 0xff => break,
            _ => {}
        }
        // On to the next: the length counts itself, but not the two bytes of the mark.
        file.seek(SeekFrom::Current(
            big(&[a, b]) as i64 + 2 - part.len() as i64,
        ))?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn of(bytes: &[u8], size: u64) -> Option<Kind> {
        kind(&mut Cursor::new(bytes), size).unwrap()
    }

    #[test]
    fn a_picture_is_known_by_its_bytes_and_shown_only_when_small() {
        let png = |w: u32, h: u32| {
            let head = [
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
                &w.to_be_bytes()[..],
                &h.to_be_bytes(),
            ];
            head.concat()
        };
        let camera = [b"\xff\xe1\xff\xff", &[7; 0xffff - 2][..]].concat();
        let frame = b"\xff\xc2\0\x11\x08\0\x02\0\x03\x03";
        let jpeg = [
            b"\xff\xd8",
            &camera[..],
            &camera,
            b"\xff\xc4\0\x04ab",
            frame,
        ]
        .concat();
        let webp =
            |kind: &[u8], rest: &[u8]| [b"RIFF\0\0\0\0WEBP", kind, b"\0\0\0\0", rest].concat();
        let large = webp(b"VP8X", &[0, 0, 0, 0, 2, 0, 0, 1, 0, 0]);
        let whole = webp(b"VP8L", &[0x2f, 2, 0x40, 0, 0, 0, 0, 0, 0, 0]);
        let lossy = webp(b"VP8 ", &[0, 0, 0, 0x9d, 0x01, 0x2a, 3, 0x40, 2, 0x80]);
        for (bytes, is) in [
            (&png(3, 2), "image/png"),
            (&jpeg, "image/jpeg"),
            (&large, "image/webp"),
            (&whole, "image/webp"),
            (&lossy, "image/webp"),
        ] {
            let small = Kind::Picture {
                mime: is,
                width: 3,
                height: 2,
            };
            assert_eq!(of(bytes, 100), Some(small));
            assert_eq!(of(bytes, BYTES + 1), Some(Kind::TooLarge));
        }
        assert_eq!(of(&png(8000, 5001), 100), Some(Kind::TooLarge));
        assert_eq!(of(&png(u32::MAX, u32::MAX), 100), Some(Kind::TooLarge));
        assert_eq!(of(&png(0, 5), 100), Some(Kind::TooLarge));
        // Cut off, or with a part that says it is nothing long.
        for cut in [3, 10, jpeg.len() - 2] {
            assert_eq!(of(&jpeg[..cut], 100), Some(Kind::TooLarge));
        }
        // A mark without a length leads whoever reads one into the comment, to a false size.
        for mark in [0, 1, 0xd0, 0xd7, 0xff] {
            let comment = [&b"\xff\xfe\xff\xff"[..], &[7; 0xfffe - 4], frame, &[7; 99]].concat();
            let hides = [&b"\xff\xd8\xff"[..], &[mark], &comment].concat();
            assert_eq!(of(&hides, 100), Some(Kind::TooLarge), "{mark}");
        }
        assert_eq!(
            of(b"\xff\xd8\xff\xe1\0\0abcdefghij", 100),
            Some(Kind::TooLarge)
        );
        for other in [
            &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            b"GIF89a",
            b"",
            b"RIFF1234WAVE",
        ] {
            assert_eq!(of(other, 100), None);
        }
    }
}
