//! One viewport for a browser terminal. Of what tmux captures, only numeric SGR, text,
//! tabs and line breaks are passed on; a screen with a credential goes without colour.
use oms_core::scrub;
use serde_json::{Value, json};

/// Size, cursor and modes. A format that this tmux does not know is empty, which reads as off.
pub const META: &str = concat!(
    "#{pane_width},#{pane_height},#{cursor_x},#{cursor_y},#{cursor_flag},",
    "#{keypad_cursor_flag},#{bracket_paste_flag},#{alternate_on},",
    "#{mouse_any_flag},#{mouse_sgr_flag}",
);

/// A coloured viewport beyond this goes as plain text.
const COLOURED: usize = 768 * 1024;

/// `out` is a line of META, then as many lines of `capture-pane -ep` as the pane has rows,
/// then `capture-pane -pJ`. All are of one tmux command list, so of one moment.
pub fn frame(out: &str) -> Option<Value> {
    let (header, captures) = out.split_once('\n')?;
    let meta: Vec<_> = header.splitn(11, ',').collect();
    let [
        cols,
        rows,
        x,
        y,
        cursor,
        application,
        bracketed,
        alternate,
        any,
        sgr,
    ] = meta[..]
    else {
        return None;
    };
    let (cols, rows): (usize, usize) = (cols.parse().ok()?, rows.parse().ok()?);
    let (x, y): (usize, usize) = (x.parse().ok()?, y.parse().ok()?);
    if !(1..=300).contains(&cols) || !(1..=100).contains(&rows) {
        return None;
    }
    let mut lines = captures.splitn(rows + 1, '\n');
    let (mut shown, mut raw, mut acs, mut seen) = (String::new(), String::new(), false, 0);
    for line in lines.by_ref().take(rows) {
        if seen > 0 {
            shown.push('\n');
        }
        sanitize(line, &mut acs, &mut shown, &mut raw);
        seen += 1;
    }
    let joined = lines.next().unwrap_or_default().trim_end();
    let clean = scrub::foreign(joined, true);
    // Colour only when nothing was redacted, also not across a wrapped line, and the plain
    // capture accounts for every character of the coloured one.
    let safe = seen == rows
        && shown.len() <= COLOURED
        && clean == scrub::visible(joined, true)
        && squash(&raw) == squash(joined)
        && scrub::redact(&raw) == raw;
    let screen = if safe { shown + "\x1b[0m" } else { clean };
    Some(json!({
        "screen": screen,
        "cols": cols,
        "rows": rows,
        "x": x.min(cols.saturating_sub(1)),
        "y": y.min(rows.saturating_sub(1)),
        // Plain text has other rows than the pane, so the cursor has no place in it.
        "cursor": safe && cursor == "1",
        "application": application == "1",
        "bracketed": bracketed == "1",
        "alternate": alternate == "1",
        "mouse": any == "1" && sgr == "1",
    }))
}

fn squash(text: &str) -> String {
    let kept = |c: &char| !c.is_whitespace() && !scrub::unseen(*c);
    text.chars().filter(kept).collect()
}

/// Appends one captured row: to `shown` as the browser gets it, to `raw` its characters.
fn sanitize(line: &str, acs: &mut bool, shown: &mut String, raw: &mut String) {
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x0e' => *acs = true,
            '\x0f' => *acs = false,
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    while let Some(c) = chars.next_if(|c| (' '..='?').contains(c)) {
                        params.push(c);
                    }
                    let number = |c: char| c.is_ascii_digit() || c == ';' || c == ':';
                    if chars.next_if(|c| ('@'..='~').contains(c)) == Some('m')
                        && params.len() <= 64
                        && params.chars().all(number)
                    {
                        shown.extend(["\x1b[", &params, "m"]);
                    }
                }
                // Titles, links, clipboard and other strings, up to BEL or ST.
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\x1b' && chars.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                Some(c @ ' '..='/') => {
                    let mut last = chars.next();
                    while last.is_some_and(|n| (' '..='/').contains(&n)) {
                        last = chars.next();
                    }
                    if c == '(' {
                        *acs = last == Some('0');
                    }
                }
                _ => {}
            },
            '\t' => {
                shown.push(c);
                raw.push(c);
            }
            c if scrub::unseen(c) => {}
            c => {
                shown.push(if *acs { drawing(c) } else { c });
                raw.push(c);
            }
        }
    }
}

/// The line drawing set of a VT100.
fn drawing(c: char) -> char {
    const FROM: &str = "`afgjklmnopqrstuvwxyz{|}~";
    const TO: &str = "◆▒°±┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    let at = FROM.chars().position(|f| f == c);
    at.and_then(|i| TO.chars().nth(i)).unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(coloured: &str, joined: &str) -> Value {
        let rows = coloured.split('\n').count();
        let out = format!("20,{rows},20,9,1,1,,0,1,\n{coloured}\n{joined}\n");
        frame(&out).unwrap()
    }

    #[test]
    fn only_colour_and_text_reach_the_browser() {
        let coloured = concat!(
            "\x1b[1;38:2::1:2:3mred\x1b[0m\x1b]52;c;aGk=\x07\x1b]8;;http://a\x1b\\L",
            "\x1b]8;;\x1b\\\x1bP1$r\x1b\\\x1b[2J\x1b[?1049h\x1b[>4;2m\x07\u{9b}\u{202e}\n",
            "\x0eqx\x0fq\t한\x1b(0q\x1b(Bq",
        );
        let got = of(coloured, "redL\nqxq\t한qq");
        assert_eq!(
            got["screen"],
            "\x1b[1;38:2::1:2:3mred\x1b[0mL\n─│q\t한─q\x1b[0m"
        );
        assert_eq!((&got["x"], &got["y"]), (&json!(19), &json!(1)));
        assert_eq!(got["cursor"], true);
        assert_eq!(got["application"], true);
        assert_eq!(got["bracketed"], false);
        assert_eq!(got["mouse"], false, "an unknown flag is off");
    }

    #[test]
    fn a_credential_takes_the_colour_away() {
        let (one, two) = ("ghp_abcdefghij", "klmnopqrstuvwxyz0123");
        for (coloured, joined) in [
            (format!("{one}\x1b[31m{two}"), format!("{one}{two}")),
            // Wrapped over two rows.
            (format!("{one}\n{two}"), format!("{one}{two}")),
            (format!("{one}\x1b]0;t\x07{two}"), format!("{one}{two}")),
            (format!("{one}\n{two}"), format!("{one}\u{200b}{two}")),
        ] {
            let got = of(&coloured, &joined);
            let screen = got["screen"].as_str().unwrap();
            assert!(screen.contains("[redacted]"), "{screen}");
            assert!(!screen.contains("ghp_") && !screen.contains("klmn"));
            assert!(!screen.contains('\x1b'), "{screen}");
            assert_eq!(got["cursor"], false);
        }
    }

    #[test]
    fn captures_that_disagree_go_plain() {
        let got = of("\x1b[31mone", "one two");
        assert_eq!(got["screen"], "one two");
        assert_eq!(got["cursor"], false);
        assert_eq!(
            frame("20,2,0,0,1,0,0,0,0,0\nshort").unwrap()["cursor"],
            false
        );
        assert!(frame("301,1,0,0,1,0,0,0,0,0\nwide\nwide").is_none());
        assert!(frame("no meta").is_none());
    }
}
