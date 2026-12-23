//! Output for a terminal narrower than [`WIDE`] columns, as on a phone over SSH.

/// Below this many columns, `status`, `agents`, `projects` and `sessions` print short lines.
const WIDE: usize = 80;

/// Leave redirected output and terminals of unknown size alone.
pub fn width() -> Option<usize> {
    let cols = usize::from(
        rustix::termios::tcgetwinsize(std::io::stdout())
            .ok()?
            .ws_col,
    );
    (1..WIDE).contains(&cols).then_some(cols)
}

/// `text` in at most `width` characters: cut at the end, `…` the last one.
pub fn cut(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

/// `text` in at most `width` characters: cut at the start, `…` the first one. For paths.
pub fn cut_start(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let keep: String = text.chars().skip(count - (width - 1)).collect();
    format!("…{keep}")
}

/// `text` in at most `width` characters: cut in the middle. For commands, whose first
/// words are often the same set-up and whose last ones tell them apart.
pub fn cut_middle(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width || width < 3 {
        return cut(text, width);
    }
    let tail = (width - 1) / 2;
    let head: String = text.chars().take(width - 1 - tail).collect();
    head + &cut_start(text, tail + 1)
}

/// Seconds in their largest whole unit: `45s`, `12m`, `3h`, `2d`; below zero as `0s`.
pub fn age(secs: i64) -> String {
    if secs < 60 {
        format!("{}s", secs.max(0))
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_cases() {
        assert_eq!(cut("hello", 10), "hello");
        assert_eq!(cut("hello", 5), "hello");
        assert_eq!(cut("hello world", 6), "hello…");
        assert_eq!(cut("한글텍스트", 3), "한글…");
        assert_eq!(cut("abc", 0), "");
        assert_eq!(cut("abc", 1), "…");
        assert_eq!(cut_middle("hello", 5), "hello");
        assert_eq!(cut_middle("cd x;make test", 9), "cd x…test");
        assert_eq!(cut_middle("한글텍스트", 4), "한글…트");
        assert_eq!(cut_middle("abc", 2), "a…");
    }

    #[test]
    fn cut_start_cases() {
        assert_eq!(cut_start("/home/u/git/project", 10), "…t/project");
        assert_eq!(cut_start("short", 10), "short");
        assert_eq!(cut_start("abc", 1), "…");
        assert_eq!(cut_start("abc", 0), "");
    }

    #[test]
    fn age_cases() {
        assert_eq!(age(-5), "0s");
        assert_eq!(age(0), "0s");
        assert_eq!(age(59), "59s");
        assert_eq!(age(60), "1m");
        assert_eq!(age(3599), "59m");
        assert_eq!(age(3600), "1h");
        assert_eq!(age(86399), "23h");
        assert_eq!(age(86400), "1d");
        assert_eq!(age(200000), "2d");
    }
}
