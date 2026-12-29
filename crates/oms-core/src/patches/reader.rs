//! A patch as the browser may show it: every file counted, and of those whose names often
//! hold keys only the names.
use super::{MAX_FILES, Patch};
use crate::workspace::{Changed, is_private, unquote};
use serde::Serialize;

/// Longer than any line that names a file.
const LONGEST: usize = 64 * 1024;
const NAMED: usize = 20;
const INSTEAD: &[u8] = b"Its text is not shown: files with such names often hold keys.\n";

/// The files whose text is not shown.
#[derive(Debug, Default, Serialize)]
pub struct Withheld {
    /// The first ones.
    pub files: Vec<String>,
    pub total: usize,
}

/// The file that is read now.
struct Part {
    file: Changed,
    /// Whether its head told its name.
    named: bool,
    private: bool,
    /// Its head is over.
    body: bool,
}

/// Takes the bytes of a patch as they come and keeps the first `limit` of those to show.
pub(crate) struct Reader {
    limit: usize,
    /// All to show, with what comes after the limit.
    size: usize,
    text: Vec<u8>,
    files: Vec<Changed>,
    more: usize,
    withheld: Withheld,
    part: Option<Part>,
    /// The beginning of a line, until it is judged; then whether the rest of it is shown.
    line: Vec<u8>,
    shown: Option<bool>,
}

impl Reader {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            size: 0,
            text: Vec::new(),
            files: Vec::new(),
            more: 0,
            withheld: Withheld::default(),
            part: None,
            line: Vec::new(),
            shown: None,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            let ends = piece.ends_with(b"\n");
            match self.shown {
                Some(true) => self.keep(piece),
                Some(false) => {}
                None => {
                    self.line.extend(piece);
                    if ends || self.line.len() > LONGEST {
                        self.judge();
                    }
                }
            }
            if ends {
                self.shown = None;
            }
        }
    }

    pub fn done(mut self, tree: Option<String>) -> Patch {
        if !self.line.is_empty() {
            self.judge();
        }
        self.count();
        if self.size > self.text.len() {
            // To the end of a line.
            let end = self.text.iter().rposition(|b| *b == b'\n');
            self.text.truncate(end.map_or(0, |at| at + 1));
        }
        Patch {
            files: self.files,
            more: self.more,
            cut: (self.size - self.text.len()) as u64,
            text: String::from_utf8_lossy(&self.text).into_owned(),
            tree,
            withheld: self.withheld,
        }
    }

    fn keep(&mut self, bytes: &[u8]) {
        self.size += bytes.len();
        let room = self.limit - self.text.len();
        self.text.extend(&bytes[..bytes.len().min(room)]);
    }

    /// Ends the file before.
    fn count(&mut self) {
        match self.part.take() {
            Some(part) if self.files.len() < MAX_FILES => self.files.push(part.file),
            Some(_) => self.more += 1,
            None => {}
        }
    }

    fn judge(&mut self) {
        let line = std::mem::take(&mut self.line);
        let shown = self.shows(&line);
        if shown {
            self.keep(&line);
        }
        self.shown = Some(shown);
        self.line = line;
        self.line.clear();
    }

    /// Every line of a hunk has a prefix, so these words begin a file wherever they are.
    fn shows(&mut self, line: &[u8]) -> bool {
        if let Some(names) = line.strip_prefix(b"diff --git ") {
            self.count();
            let names = String::from_utf8_lossy(names);
            let name = same(names.trim_end_matches('\n'));
            self.part = Some(Part {
                named: name.is_some(),
                private: name.as_deref().is_some_and(is_private),
                file: Changed {
                    path: name.unwrap_or_else(|| names.trim_end().into()),
                    added: Some(0),
                    deleted: Some(0),
                },
                body: false,
            });
            return true;
        }
        let Some(part) = &mut self.part else {
            return true;
        };
        let binary = line.starts_with(b"GIT binary patch") || line.starts_with(b"Binary files ");
        if part.body {
            let count = match line.first() {
                Some(b'+') => &mut part.file.added,
                Some(b'-') => &mut part.file.deleted,
                _ => return !part.private,
            };
            // None in a binary file.
            *count = count.map(|n| n + 1);
        } else if binary || line.starts_with(b"@@ ") {
            part.body = true;
            if binary {
                (part.file.added, part.file.deleted) = (None, None);
            }
            // One without a name could be any.
            part.private |= !part.named;
            if part.private {
                self.withheld.total += 1;
                if self.withheld.files.len() < NAMED {
                    self.withheld.files.push(part.file.path.clone());
                }
                self.keep(INSTEAD);
                return false;
            }
        } else if let Some((new, name)) = moved(line) {
            // A secret under another name is one all the same.
            part.private |= is_private(&name);
            if new {
                (part.file.path, part.named) = (name, true);
            }
        } else if line.starts_with(b"index ") {
            // From these a short secret could be guessed.
            return !part.private;
        }
        !part.private || !part.body
    }
}

/// The one name in `a/NAME b/NAME`. A file that was moved has two, which lines of their own tell.
fn same(names: &str) -> Option<String> {
    let half = names.len().checked_sub(1)? / 2;
    let name = |text: Option<&str>, side: &str| {
        let path = unquote(text?);
        Some(path.strip_prefix(side).ok()?.to_string_lossy().into_owned())
    };
    let old = name(names.get(..half), "a")?;
    let new = name(names.get(half..)?.strip_prefix(' '), "b")?;
    (old == new).then_some(new)
}

/// Whether a line of the head has the new name of a file that was moved, or the old one.
fn moved(line: &[u8]) -> Option<(bool, String)> {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches('\n');
    let name = |words: [&str; 2]| words.iter().find_map(|w| line.strip_prefix(w));
    let new = name(["rename to ", "copy to "]);
    let name = new.or_else(|| name(["rename from ", "copy from "]))?;
    Some((new.is_some(), unquote(name).to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_in_any_pieces_is_the_same() {
        let patch = "diff --git a/.env b/.env\nindex 1..2\n--- a/.env\n+++ b/.env\n@@ -1 +1,2 @@\n\
            -A=1\n+A=2\n+diff --git a/x b/x\ndiff --git a/old b/new\nrename from old\nrename to new\n\
            index 1..2\n--- a/old\n+++ b/new\n@@ -1 +1 @@\n--- one\n+++ two\n\
            diff --git \"a/k\\303\\251y.pem\" \"b/k\\303\\251y.pem\"\nnew file mode 100644\n\
            diff --git a/no name\n@@ -1 +1 @@\n-x\n\\ No newline at end of file\n+last";
        let read = |step: usize| {
            let mut reader = Reader::new(1 << 20);
            patch.as_bytes().chunks(step).for_each(|c| reader.push(c));
            reader.done(None)
        };
        let whole = read(patch.len());
        let of = |f: &Changed| (f.path.clone(), f.added.unwrap(), f.deleted.unwrap());
        let files = [
            (".env", 2, 1),
            ("new", 1, 1),
            ("k\u{e9}y.pem", 0, 0),
            ("a/no name", 1, 1),
        ];
        let files = files.map(|(name, added, deleted)| (name.to_string(), added, deleted));
        assert_eq!(whole.files.iter().map(of).collect::<Vec<_>>(), files);
        // Nothing is hidden where only the mode is told, and all where no name is.
        assert_eq!(whole.withheld.files, [".env", "a/no name"]);
        let instead = std::str::from_utf8(INSTEAD).unwrap();
        let text = format!(
            "diff --git a/.env b/.env\n--- a/.env\n+++ b/.env\n{instead}{}diff --git a/no name\n{instead}",
            &patch[patch.find("diff --git a/old").unwrap()..patch.find("diff --git a/no").unwrap()]
        );
        assert_eq!((whole.text.as_str(), whole.cut), (&*text, 0));
        for step in 1..40 {
            assert_eq!(read(step).text, text, "{step}");
        }
        let mut long = Reader::new(100);
        long.push(b"diff --git a/a b/a\n@@ -1 +1 @@\n+");
        for _ in 0..3 {
            long.push(&[b'x'; LONGEST]);
        }
        long.push(b"\n+y\n");
        let long = long.done(None);
        assert_eq!(long.text, "diff --git a/a b/a\n@@ -1 +1 @@\n");
        assert_eq!(
            (long.cut, long.files[0].added),
            (3 * LONGEST as u64 + 5, Some(2))
        );
    }
}
