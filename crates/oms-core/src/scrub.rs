//! Makes worker text safe to store and show: no secrets, no terminal control.
use regex::{Captures, Regex};
use std::{
    borrow::Cow,
    sync::{LazyLock, OnceLock},
};

pub(crate) const MARK: &str = "[redacted]";

const KNOWN: &str = concat!(
    r"(?:(?:sk|rk|pk)[-_](?:live_|test_|ant-|proj-)?[A-Za-z0-9_-]{16,}",
    r"|gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}",
    r"|glpat-[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{36,}|hf_[A-Za-z0-9]{30,}",
    r"|xox[abprs]-[A-Za-z0-9-]{10,}|A[KS]IA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}",
    r"|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}",
    r"|ya29\.[A-Za-z0-9_-]{20,})",
);

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    let key = concat!(
        // Without an END line the key ends where its alphabet does.
        r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----",
        r"(?:[\s\\\w+/=,:-]*?-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----",
        r"|[\s\\\w+/=,:-]*)",
    );
    Regex::new(&format!(r"{key}|\b{KNOWN}")).expect("static pattern")
});

/// One where something was taken out before it, which may have parted it from a word. The start
/// of a JWT counts too: else text of many such starts is read to its end from each.
static PARTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^(?:{KNOWN}|eyJ[A-Za-z0-9_-]{{10,}})")).expect("static pattern")
});

/// In JSON the letter of an escape stands right before a token. Apart from TOKENS, which
/// would search ten times as long with it.
static ESCAPED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(\\[bfnrt]){KNOWN}")).expect("static pattern"));

/// The end of a key whose beginning is not in the text.
static REST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9+/=]{60,}[\s\\\w+/=,:-]*?-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----")
        .expect("static pattern")
});

// Keeps the name so a reader still sees which setting was present. The value
// must look like a literal, so code such as `token = next()` stays intact.
static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)((?:api[-_]?key|secret(?:[-_]?access)?(?:[-_]?key)?|token|password|passwd)"#,
        // Quotes have backslashes where JSON is a string in JSON.
        r#"\\*["']?\s*[:=]\s*\\*["']?)([A-Za-z0-9+/_.~!@#%^*-][A-Za-z0-9+/_.~!@#%^&*?$-]{5,}=*)"#,
        r#"|(authorization\\*["']?\s*:\s*\\*["']?(?:bearer|basic)\s+)([^\s"'\\]+)"#,
        r#"|(://[^\s/:@]+:)([^\s/"']+)(?:@)"#,
    ))
    .expect("static pattern")
});

static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(\r\n)|\x1b\[[0-?]*[ -/]*[@-~]",
        r"|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[ -/]*[0-~]",
        r"|[\x00-\x08\x0b-\x1f\x7f-\u{9f}]",
    ))
    .expect("static pattern")
});

/// Keys given to workers, whatever they look like.
static KEYS: OnceLock<Vec<String>> = OnceLock::new();

/// Keeps these values out of everything that is redacted from now on. Very short
/// ones are left alone; they would blank out ordinary text.
pub fn hide(keys: impl Iterator<Item = String>) {
    let _ = KEYS.set(keys.filter(|k| k.len() >= 8).collect());
}

pub fn redact(text: &str) -> Cow<'_, str> {
    if CONTROL.is_match(text) {
        let clean = secrets(&plain(text)).into_owned();
        return parted(clean, &CONTROL.replace_all(text, "$1\0")).into();
    }
    secrets(text)
}

/// `clean` without the tokens that joined the word before them as something between was taken
/// out. `apart` is the text with a NUL at each such place, also those in a token.
fn parted(mut clean: String, apart: &str) -> String {
    let whole = apart.replace('\0', "");
    let (mut at, mut end) = (0, 0);
    for part in apart.split('\0') {
        if at >= end
            && let Some(token) = PARTED.find(&whole[at..])
        {
            clean = clean.replace(token.as_str(), MARK);
            end = at + token.end();
        }
        at += part.len();
    }
    clean
}

/// Redacts text that arrives line by line, where a private key spans calls.
#[derive(Debug, Default)]
pub struct Lines {
    /// What stood around the BEGIN of a key, as around each of its lines: a `+`, a number, quotes.
    key: Option<(String, String)>,
}

impl Lines {
    /// The line as it may be kept and shown; None inside a key.
    pub fn redact(&mut self, text: &str) -> Option<String> {
        (!self.inside(&plain(text))).then(|| redact(text).into_owned())
    }

    fn inside(&mut self, line: &str) -> bool {
        let line = line.trim_end_matches(['\r', '\n']);
        let end = line.contains("-----END ");
        if let Some((before, after)) = &self.key {
            let part = past(line, before);
            let part = part.strip_suffix(after.as_str()).unwrap_or(part);
            let body = |b: u8| b.is_ascii_alphanumeric() || b"+/=:,- \t".contains(&b);
            if !end && part.trim().bytes().all(body) {
                return true;
            }
            self.key = None;
            if end {
                return true;
            }
        }
        let begin = line.split_once("-----BEGIN ").filter(|_| !end);
        self.key = begin.and_then(|(before, rest)| {
            let (_, after) = rest.split_once("PRIVATE KEY")?;
            let after = after.strip_prefix(" BLOCK").unwrap_or(after);
            Some((before.into(), after.strip_prefix("-----")?.into()))
        });
        false
    }
}

/// `line` after `before`, in which a number may be another one.
fn past<'a>(line: &'a str, before: &str) -> &'a str {
    let digit = |c: char| c.is_ascii_digit();
    let (mut rest, mut want) = (line, before);
    while let Some(c) = want.chars().next() {
        if digit(c) && rest.starts_with(digit) {
            rest = rest.trim_start_matches(digit);
            want = want.trim_start_matches(digit);
        } else if let Some(after) = rest.strip_prefix(c) {
            (rest, want) = (after, &want[c.len_utf8()..]);
        } else {
            return line;
        }
    }
    rest
}

/// Without terminal control but with its secrets: to match against, never to keep or show.
pub fn plain(text: &str) -> Cow<'_, str> {
    // Only CRLF needs a capture. Single redraws never contain a line break.
    if text.contains('\n') {
        CONTROL.replace_all(text, "$1")
    } else {
        CONTROL.replace_all(text, "")
    }
}

fn secrets(text: &str) -> Cow<'_, str> {
    let mut known = KEYS.get().into_iter().flatten();
    if known.any(|key| text.contains(key)) {
        let mut plain = text.to_string();
        for key in KEYS.get().into_iter().flatten() {
            plain = plain.replace(key, MARK);
        }
        return Cow::Owned(patterns(&plain).into_owned());
    }
    patterns(text)
}

fn patterns(text: &str) -> Cow<'_, str> {
    let mut first = Cow::Borrowed(text);
    if text.contains("PRIVATE KEY") {
        // Line by line, as its lines can have something before and after them.
        let mut lines = Lines::default();
        let whole = text.strip_suffix('\n').unwrap_or(text);
        let kept = whole.split('\n').filter(|l| !lines.inside(l));
        let kept: Vec<_> = kept.map(|l| TOKENS.replace_all(l, MARK)).collect();
        let kept = kept.join("\n") + &text[whole.len()..];
        first = REST.replace_all(&kept, MARK).into_owned().into();
    }
    if first.contains('\\') {
        let clean = ESCAPED.replace_all(&first, format!("${{1}}{MARK}"));
        first = clean.into_owned().into();
    }
    if let Cow::Owned(clean) = TOKENS.replace_all(&first, MARK) {
        first = clean.into();
    }
    let second = ASSIGNED.replace_all(&first, |c: &Captures<'_>| {
        if let Some(name) = c.get(1) {
            // A value needs a digit; plain identifiers are not credentials, and
            // short ones count only for passwords that are not a call.
            let value = &c[2];
            let after = &first[c.get(0).map_or(0, |m| m.end())..];
            let password = name.as_str().to_ascii_lowercase().contains("passw");
            if !value.bytes().any(|b| b.is_ascii_digit())
                || (value.len() < 16 && (!password || after.starts_with('(')))
            {
                return c[0].to_string();
            }
            format!("{}{MARK}", name.as_str())
        } else if let Some(head) = c.get(3) {
            format!("{}{MARK}", head.as_str())
        } else {
            format!("{}{MARK}@", &c[5])
        }
    });
    match second {
        Cow::Borrowed(_) => first,
        Cow::Owned(s) => Cow::Owned(s),
    }
}

/// What a reader does not see and what moves the text around it: controls, line and paragraph
/// separators, direction marks and invisible characters.
pub fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
                | '\u{2028}' | '\u{2029}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        )
        || ('\u{180b}'..='\u{180f}').contains(&c)
        || ('\u{200b}'..='\u{200f}').contains(&c)
        || ('\u{202a}'..='\u{202e}').contains(&c)
        || ('\u{2060}'..='\u{206f}').contains(&c)
        || ('\u{fff9}'..='\u{fffb}').contains(&c)
        || ('\u{1d173}'..='\u{1d17a}').contains(&c)
        || ('\u{e0000}'..='\u{e007f}').contains(&c)
        // An emoji needs only the selectors below U+FE10.
        || ('\u{e0100}'..='\u{e01ef}').contains(&c)
}

/// Others' text as a terminal and a model would see it: without what is unseen, which could
/// hide words or pass for a line of ours. Newlines stay only where `lines` allows them.
pub fn visible(text: &str, lines: bool) -> String {
    let one = |c: char| match c {
        '\n' if lines => Some('\n'),
        '\n' | '\t' => Some(' '),
        c if unseen(c) => None,
        c => Some(c),
    };
    text.chars().filter_map(one).collect()
}

/// Others' text to keep and show: `visible`, without secrets, whatever stood in or before one.
pub fn foreign(text: &str, lines: bool) -> String {
    let hidden = |c: char| unseen(c) && !c.is_control();
    if !text.contains(hidden) {
        return visible(&redact(text), lines);
    }
    let clean = redact(&text.replace(hidden, "")).into_owned();
    let apart = CONTROL.replace_all(text, "$1\0").replace(hidden, "\0");
    visible(&parted(clean, &apart), lines)
}

/// Remote commands and benchmark records share this display bound. Near
/// the boundary the recorded command may be a prefix, not an identity.
pub const COMMAND_BYTES: usize = 500;

pub fn command(text: &str) -> String {
    // Cut last: half a key is no longer recognised as one.
    head(&redact(text), COMMAND_BYTES).into()
}

/// Cuts on a character boundary.
pub fn head(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Cuts the middle out, for a command: its first words are often the same set-up, and
/// its last ones tell it from others.
pub fn middle(text: &str, max: usize) -> Cow<'_, str> {
    if text.len() <= max {
        return text.into();
    }
    let half = max.saturating_sub('…'.len_utf8()) / 2;
    format!("{}…{}", head(text, half), tail(text, half)).into()
}

pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_and_keeps_ordinary_code() {
        let key = format!("sk-{}", "a1".repeat(12));
        assert_eq!(redact(&format!("use {key} now")), format!("use {MARK} now"));
        let gh = format!("ghp_{}", "Z9".repeat(14));
        assert!(!redact(&gh).contains("Z9Z9"));
        let out = redact("API_KEY=\"abcd1234abcd1234abcd\" next").into_owned();
        assert_eq!(out, format!("API_KEY=\"{MARK}\" next"));
        let url = format!("postgres://me:{}@db/x", "hunter2");
        assert_eq!(redact(&url), format!("postgres://me:{MARK}@db/x"));
        for code in [
            "let token = parser.next_significant_token();",
            "password: PasswordFieldDefinition,",
            "https://example.com:8080/path",
            "token: u32, password = read_line2(), max_tokens: 1234567890123456",
            "line one\r\n\tline two",
        ] {
            assert_eq!(redact(code), code);
        }
    }

    #[test]
    fn credentials_are_found_by_their_name() {
        let long = "abcdEFGH1234".repeat(2);
        for (text, want) in [
            (
                format!("GITHUB_TOKEN={long}"),
                format!("GITHUB_TOKEN={MARK}"),
            ),
            (
                format!("\"refresh_token\": \"1//0{long}\""),
                format!("\"refresh_token\": \"{MARK}\""),
            ),
            ("password=hunter2 x".into(), format!("password={MARK} x")),
            (
                format!("AWS_SECRET_ACCESS_KEY={long}"),
                format!("AWS_SECRET_ACCESS_KEY={MARK}"),
            ),
        ] {
            assert_eq!(redact(&text), want);
        }
    }

    #[test]
    fn a_private_key_goes_and_the_text_around_it_stays() {
        let begin = format!("-----BEGIN RSA {} KEY-----", "PRIVATE");
        let end = begin.replace("BEGIN", "END");
        let whole = format!("a\n{begin}\nMIIabc+/=\n{end}\nrest");
        assert_eq!(redact(&whole), format!("a\n{MARK}\nrest"));
        assert_eq!(redact(&format!("a\n{begin}\nMIIabc")), format!("a\n{MARK}"));
        // One that lies across the cut of a command is known before the cut.
        let set = format!(
            "{} && API_KEY=abcdefgh1234567890",
            "x".repeat(COMMAND_BYTES - 16)
        );
        assert!(!command(&set).contains("abc"), "{}", command(&set));
        // A report that only mentions the header keeps its findings.
        let prose = format!("the `{begin}` line matters.\n- [high] a.rs:1 bug");
        assert_eq!(
            redact(&prose),
            format!("the `{MARK}` line matters.\n- [high] a.rs:1 bug")
        );
    }

    #[test]
    fn a_private_key_is_known_whatever_stands_around_its_lines() {
        let body = "MIIEpAIBAAKCAQEA7".repeat(4);
        for (kind, more) in [("RSA PRIVATE KEY", ""), ("PGP PRIVATE KEY", " BLOCK")] {
            let key = [
                format!("-----BEGIN {kind}{more}-----"),
                body.clone(),
                body[3..].to_string(),
                "Q9abcd==".into(),
                format!("-----END {kind}{more}-----"),
            ];
            for (before, after) in [
                ("", ""),
                ("+", ""),
                ("| ", ""),
                ("> ", ""),
                ("12: ", ""),
                ("12\u{2192}", ""),
                ("\"", "\\n\" +"),
                ("  '", "',"),
                ("key.pem:7:", ""),
                ("\t* ", " |"),
            ] {
                let lines = key.iter().enumerate();
                // Their numbers go on.
                let lines = lines.map(|(i, l)| {
                    let before = before
                        .replace("12", &(9 + i).to_string())
                        .replace('7', &(98 + i).to_string());
                    format!("{before}{l}{after}\n")
                });
                let text = format!("start\n{}rest (1)\n", lines.clone().collect::<String>());
                let clean = redact(&text);
                assert!(
                    !clean.contains("AIBA") && !clean.contains("Q9ab"),
                    "{clean}"
                );
                assert!(clean.starts_with("start\n") && clean.ends_with("rest (1)\n"));
                // The same as it arrives.
                let mut known = Lines::default();
                let clean: String = lines.filter_map(|l| known.redact(&l)).collect();
                assert!(
                    !clean.contains("AIBA") && !clean.contains("Q9ab"),
                    "{clean}"
                );
                assert_eq!(known.redact("rest (1)").as_deref(), Some("rest (1)"));
            }
        }
        let end = format!(
            "{body}\nQ9abcd==\n-----END RSA {} KEY-----\nrest",
            "PRIVATE"
        );
        assert_eq!(redact(&end), format!("{MARK}\nrest"));
    }

    #[test]
    fn secrets_are_known_in_json_and_beside_other_signs() {
        let gh = format!("ghp_{}", "Z9".repeat(14));
        let long = "abcdEFGH1234".repeat(2);
        for (text, want) in [
            (
                format!(r#"{{"out":"a\n{gh}\tb"}}"#),
                format!(r#"{{"out":"a\n{MARK}\tb"}}"#),
            ),
            (
                format!(r#""{{\"api_key\": \"{long}\"}}""#),
                format!(r#""{{\"api_key\": \"{MARK}\"}}""#),
            ),
            (
                format!(r#"{{"Authorization": "Bearer {long}", "a": 1}}"#),
                format!(r#"{{"Authorization": "Bearer {MARK}", "a": 1}}"#),
            ),
            (format!("done\u{1b}[0m{gh} x"), format!("done{MARK} x")),
            (
                "password=Tr0ub4dor&3! x".into(),
                format!("password={MARK} x"),
            ),
            ("password='p@ss#w0rd'".into(), format!("password='{MARK}'")),
            (
                "postgres://me:p@ss:w0rd@db/x".into(),
                format!("postgres://me:{MARK}@db/x"),
            ),
        ] {
            assert_eq!(redact(&text), want);
        }
    }

    #[test]
    fn terminal_control_is_removed() {
        let text = "a\u{1b}[2Jb\u{1b}]52;c;aGk=\u{7}c\u{1b}]0;t\u{1b}\\d\re\u{9b}f\u{1b}(Bg";
        assert_eq!(redact(text), "abcdefg");
        // It goes first, so that a colour does not hide a secret.
        let text = "password=\u{1b}[31mhunter2";
        assert_eq!(plain(text), "password=hunter2");
        assert_eq!(redact(text), format!("password={MARK}"));
    }

    #[test]
    fn nothing_unseen_hides_a_secret_in_the_text_of_others() {
        let (one, two) = ("ghp_abcdefghij", "klmnopqrstuvwxyz0123");
        for text in [
            format!("say {one}\u{200b}{two}"),
            format!("say {one}\u{1b}[31m{two}"),
            format!("say\u{1b}[31m{one}\u{200b}{two}"),
            format!("say\u{200b}{one}{two}"),
            format!("say\u{3164}{one}\u{1b}[0m{two}"),
            "password=\u{1b}[31mhunt\u{2060}er2".into(),
        ] {
            let clean = foreign(&text, false);
            assert!(clean.contains(MARK), "{text:?}: {clean}");
            for part in [one, two, "hunt", "er2", "\u{1b}"] {
                assert!(!clean.contains(part), "{text:?}: {clean}");
            }
        }
        // Also where something stood both before and in it.
        for (text, want) in [
            (format!("say\u{200b}{one}\u{200b}{two}"), "say"),
            (format!("토큰\u{200b}{one}\u{200b}{two}"), "토큰"),
            (format!("say\u{1b}[31m{one}\u{1b}[0m{two}"), "say"),
            (format!("say\u{200b}{one}{two}\u{200b}{two}"), "say"),
        ] {
            assert_eq!(foreign(&text, false), format!("{want}{MARK}"), "{text:?}");
        }
        // One of a fixed length has a word after it.
        let aws = ["AKIA", "ABCDEFGH", "01234567"].concat();
        for text in [
            format!("x\u{1b}[31m{aws}\u{1b}[0mfoo"),
            format!("x {}\u{200b}{}\u{1b}[0mfoo", &aws[..9], &aws[9..]),
        ] {
            let clean = foreign(&text, false);
            assert!(clean.ends_with(&format!("{MARK}foo")), "{text:?}: {clean}");
        }
        for c in ["\u{180b}", "\u{180f}", "\u{206a}", "\u{206f}", "\u{1d173}"] {
            assert_eq!(
                foreign(&format!("k {one}{c}{two}"), false),
                format!("k {MARK}")
            );
        }
        assert_eq!(foreign("a\u{202e}b\tc\nd", true), "ab c\nd");
        assert_eq!(foreign("a\nb", false), "a b");
    }

    #[test]
    fn cuts_never_split_a_character() {
        assert_eq!(head("가나다", 4), "가");
        assert_eq!(middle("cd x; make test", 11), "cd x…test");
        assert_eq!(middle("가나다라마", 11), "가…마");
        assert_eq!(middle("short", 5), "short");
        assert_eq!(tail("가나다", 4), "다");
    }
}
