//! Shortens the output of a command without a model. Lines that are known to be
//! routine, such as passing tests and build steps, become one line that says
//! which they were. Everything else stays as it is, byte for byte.
use crate::scrub;
use regex::{Regex, RegexSet};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::LazyLock,
};

pub struct Digest {
    pub text: String,
    /// Lines, and earlier states of a progress line, that are not in the text.
    pub dropped: usize,
}

/// Fewer routine lines in a row stay: a marker would save next to nothing.
const MIN_RUN: usize = 4;
/// So many equal lines in a row are noise; a table in a source file has fewer.
const MIN_REPEATS: usize = 100;
/// What a line may take in a summary.
const MAX_LINE: usize = 300;

fn set(patterns: &[&str]) -> RegexSet {
    RegexSet::new(patterns).expect("static pattern")
}
/// `\b` makes the engine crawl from the first character beyond ASCII on, such as the `✔`
/// of a passed test or the `█` of a bar. A pattern that has to read whole lines spells the
/// ends of a word `(^|\W)` and `(\W|$)` instead, which match the same lines. One that starts
/// with fixed words skips to them and may keep `\b`.
fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("static pattern")
}

/// Whole lines that say only that something went as it should. They are strict,
/// because a line that is wrongly taken for one of these goes unseen.
static ROUTINE: LazyLock<RegexSet> = LazyLock::new(|| {
    set(&[
        // cargo, which aligns its verbs to the right, and cargo test.
        r"^ {1,9}(Compiling|Checking|Building|Downloading|Downloaded|Fresh|Documenting|Updating|Locking|Adding|Unpacking|Installing|Running|Dirty|Blocking|Packaging|Verifying|Scraping|Doc-tests) \S",
        r"^test\S*( .+)? \.\.\. (ok|(ignored|skipped)(\W.*)?)$",
        r"^running \d+ tests?$",
        r"^test result: ok\. 0 passed; 0 failed;",
        r"^ +PASS \[ *[\d.]+s\] ",
        // pytest, unittest and pip.
        r"^\S+::\S.* (PASSED|SKIPPED|XFAIL)( .*)?( +\[ *\d+%\])?$",
        r"^\[gw\d+\] \[ *\d+%\] (PASSED|SKIPPED|XFAIL) ",
        r"^(\S+\.py )?[.sx]+ +\[ *\d+%\]$",
        r"^ *(Collecting|Downloading|Using cached|Requirement already satisfied:|Preparing metadata|Getting requirements|Installing build|Building wheel for) ?\S",
        // node --test as text and as TAP, jest and vitest.
        r"^\s*[✔✓√▶] ",
        r"^\s*(ok \d+(\W|$)|# Subtest: )",
        r"^\s+(---|\.\.\.|duration_ms: [\d.]+|type: '\w+')$",
        r"^\s*PASS +\S+\.\w+",
        r"^npm (http|timing|sill|verb) ",
        // go test.
        r"^\s*=== (RUN|PAUSE|CONT|NAME) ",
        r"^\s*--- (PASS|SKIP): ",
        r"^(ok\s+\S+\s+(\(cached\)|[\d.]+s)|\?\s+\S+\s+\[no test files\])",
        r"^go: (downloading|finding|extracting) ",
        // Compilers started by make, cmake, ninja and the kernel's kind of make.
        r"^(\S*/)?(ccache )?(\S*[-/])?(gcc|g\+\+|cc|c\+\+|clang|clang\+\+|nvcc|gfortran|mpicc|mpicxx)(-[\d.]+)? .*-[co] ",
        r"^(\[ *\d+%\]|\[\d+/\d+\]) (Building|Built target|Linking|Compiling|Generating|Automatic|Copying|Checking|Performing|Creating|Completed|Scanning|Bundling) ?",
        r"^  (CC|CXX|LD|AR|AS|GEN|HOSTCC|HOSTCXX|CCLD|NVCC|NVLD)( \[M\])? +\S",
        r"^make(\[\d+\])?: (Entering|Leaving) directory ",
        r"^libtool: (compile|link): ",
        // Packages and images.
        r"^(Get|Hit|Ign):\d+ |^(Selecting previously unselected|Preparing to unpack|Unpacking|Setting up|Processing triggers for) \S",
        r"^[0-9a-f]{12}: (Pulling|Waiting|Verifying|Download|Extracting|Pull complete|Already exists)",
    ])
});
/// A progress bar, not a test name followed by a percentage.
static BAR: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^\s*\[?[-=#>█▓▒░━╸ ]{8,}\]?\s*\d{1,3}(\.\d+)?%|^\s*\d{1,3}(\.\d+)?%\s*[\[|]")
});
/// One step of many. The first and the last ones of a row stay.
static STEP: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\d{1,3}%\|[^|]*\| *\d+/",
        r"|(?i)(^|\W|_)(epoch|step|iter|iteration|batch)s?[\s:=\[('\x22#]+\d.*",
        r"(\W|_)(loss|lr|acc|accuracy|ppl|perplexity|grad_norm|eta|it/s|s/it|tok/s|samples/s|learning_rate)(\W|$)",
        r"|(?i)(^|\W|_)(loss|lr|learning_rate)\W(.*(\W|_))?(epoch|step|iter|iteration|batch)s?[\s:=\[('\x22#]+\d",
    ))
});
/// A step row only holds plain training steps. Anything about evaluation, a best
/// result, a checkpoint or a metric of another kind than the step's own, and any
/// data written as JSON, is not one: it stays, even if it sits inside a step line.
static MILESTONE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)(^|\W)((best|saved|saving)(\W|$)|checkpoint|early.stop|diverge|overflow|skipp|reduc)",
        r"|(?i:(?:^|[^a-z])(?:eval|val|valid|test|f1|auc|bleu|rouge|precision|recall|restor))",
        r#"|[{\[]\s*["']"#,
    ))
});
// `INF message` is a log level, not the first non-finite measurement.
static NOT_FINITE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)^\s*(?:(?:[+-]?nan|[+-]inf)(\W|$)|inf(?:\s*$|[,;\]]))",
        r#"|(?:\S\s+|[:=(\["',])[+-]?(?:inf|nan)(\W|$)"#,
    ))
});
/// What differs between two steps of one series is a number or a bar.
static DIGITS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"[+-]?\d[\d.]*(?:e[+-]?\d+)?|[█▉▊▋▌▍▎▏▓▒░]+|\s+"));
/// Results of a cmake or configure probe that went well; one that did not stays.
static PROBE_OK: LazyLock<RegexSet> = LazyLock::new(|| {
    set(&[
        r"^-- Found \S",
        r"(?i)^-- (Looking for|Performing Test|Check for|Detecting|Checking) .+ - (found|done|works|success|yes)$",
        r"^checking .+\.\.\. \S",
    ])
});
static PROBE_BAD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)not ?found|notfound|\bfalse\b|could not|\bfail\w*|broken|\bmissing\b|\bno\b($|[^-])",
        r"|\.\.\. (\(cached\) )?(no|unknown|cannot|unsupported|not|n/a|disabled)\b",
    ))
});
/// A carriage return is progress only between states like these.
static PROGRESS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\d ?%|\d+/\d+|\d ?[kmg]i?b(\W|$)|(^|\W)eta(\W|$)|it/s|--:--"));
/// A difference shows lines of other texts; none of them is noise here.
static DIFF: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^diff (--git|-\w+) |^--- .+\n\+\+\+ "));

static FAILED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i:(^|\W)(error|errors|fatal|panicked|exception|segmentation fault|undefined reference|out of memory|killed|failed|failures?|not ok|no such file|command not found|assertion)(\W|$))",
        r"|(?i:(^|\W)(illegal memory access|device.side assert|oom[_ -]?kill\w*|out_of_memory|time limit exceeded)(\W|$))",
        r"|\w(Error|Exception)(\W|$)|^E {2,}|(^|\W)FAIL(\W|$)|^\s*[✖✗×] |^Traceback |^---- .+ ----$",
    ))
});
/// A failed check comes first, with what was expected and what came up to the next blank line.
static ASSERTED: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bassertion\b|AssertionError"));
/// One side of a failed comparison, as Rust's `assert_eq!` prints it.
static SIDE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(\s*(left|right)): (.+)$"));
static WARNED: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bwarn(ing)?s?\b|Warning\b"));
/// Totals that count no failure, unless `NO_TOTAL` matches from where they begin.
static NONE_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(0|no) (errors?|failed|failures?|warnings?)\b|\b(failed|failures|errors|warnings|fail)(?:[:=]\s*|\s+)0\b",
    )
});
/// A zero that is the count of the word before, as in `passed=0 failed=3`, or no count: it
/// goes on or has a unit of time, as in `Failed 0.42 sec` or Slurm's `FAILED 0:53`. It is
/// a pattern of its own because to put a group of `NONE_FAILED` back is slow.
static NO_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)^(?:(0|no) [a-z]+[:=]\s*[1-9]",
        r"|[a-z]+(?:[:=]\s*|\s+)0(\.0+)*(\.0*[1-9]|:\d|\s?m?s(ec(ond)?s?)?([^\w=:]|$)))",
    ))
});
/// Numerical or training divergence, beyond plain NaN/Inf tokens.
static DIVERGED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)\b(diverged|diverging)\b",
        r"|\b(loss|grad(?:ient)?s?)\s+(exploded|overflow(?:ed|ing)?)\b",
    ))
});
/// A saved or written checkpoint with concrete action or path, not prose about checkpointing.
static CHECKPOINT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)\b(saved|saving|wrote|written|writing|persisted|exported)\b.{0,40}\b(checkpoint|ckpt|model|weights)\b",
        r"|(?i)\b(checkpoint|ckpt)\b.{0,30}\b(saved|written|persisted|exported)\b",
        r"|(?i)\b(checkpoint|ckpt)\b[\s:=]+(\S*(/|\.(pt|pth|ckpt|safetensors|bin|onnx|h5)\b)|\d+)",
    ))
});
/// Numeric throughput rates, avoiding prose mentions of throughput.
static THROUGHPUT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)(^|\W)\d+(?:\.\d+)?\s*(?:tok(?:ens?)?|samples?|examples?|steps?|iters?|it|img|images?|frames?|rows?|items?|req(?:uests?)?)/(?:s|sec)(\W|$)",
        r"|(?i)(^|\W)\d+(?:\.\d+)?\s*(?:s/it|ms/step|ms/iter|tflops|gflops|fps|[mgk]b/s)(\W|$)",
        r"|(?i)(^|\W)throughput[\s:=]+\d",
    ))
});
/// Wall-clock or elapsed durations with explicit units or clock format. `done` and `in`
/// are at most 60 characters apart, counting the two beside them.
static WALL_TIME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)(^|\W)(?:wall[_ -]?time|elapsed(?:[_ -]?time)?|total[_ -]?time|train(?:ing)?[_ -]?time|runtime|duration)[\s:=]+\d+(?:\.\d+)?(?:\s*(?:ms|s|sec|m|min|h|hr)(\W|$)|:\d{2})",
        r"|(?i)(^|\W)(?:done|finished|completed)\W(?:.{0,58}\W)?in\s+(?:\d+(?:\.\d+)?\s*(?:ms|s|sec|m|min|h|hr)(\W|$)|\d{1,2}:\d{2}(?::\d{2})?)",
    ))
});

fn bare(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

/// A long side of a failed comparison next to its other side, from where the two
/// first differ: the cut of an ordinary line would show only what they share.
fn side(lines: &[&str], at: usize) -> Option<String> {
    let this = SIDE.captures(bare(lines[at]))?;
    let next = if &this[2] == "left" {
        at + 1
    } else {
        at.checked_sub(1)?
    };
    let that = SIDE.captures(bare(lines.get(next)?))?;
    let (value, other) = (this.get(3)?.as_str(), &that[3]);
    if this[0].len() <= MAX_LINE || this[2] == that[2] {
        return None;
    }
    let same: usize = value
        .chars()
        .zip(other.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    if same < MAX_LINE / 2 {
        return None;
    }
    let mut from = same - 60;
    while !value.is_char_boundary(from) {
        from -= 1;
    }
    Some(format!(
        "{}: {}… [the first {same} bytes are the same on both sides] …{}",
        &this[1],
        scrub::head(value, 40),
        scrub::head(&value[from..], MAX_LINE - 120)
    ))
}

/// An interleaved diagnostic takes precedence over a routine prefix. A bar
/// can also carry a measurement or checkpoint that must not be overwritten.
fn significant(line: &str, progress: bool) -> bool {
    FAILED.is_match(line)
        || WARNED.is_match(line)
        || NOT_FINITE.is_match(line)
        || (progress && MILESTONE.is_match(line))
}

/// Whether a coloured state says more than progress. A colour code ends in a letter,
/// which hides where the word after it starts, so it is read without its codes.
fn coloured(state: &str) -> bool {
    state.contains('\u{1b}') && {
        let plain = scrub::plain(state);
        // A milestone in a routine state is only a name, as in `Compiling best`.
        significant(&plain, !ROUTINE.is_match(&plain))
    }
}

/// The last state of a line that was drawn several times, and how many went. None
/// goes if that would lose a coloured diagnostic, which then speaks for the line.
fn settled(line: &str) -> (&str, usize) {
    let body = bare(line);
    match body.rsplit_once('\r') {
        Some((before, last)) if PROGRESS.is_match(body) && !significant(body, true) => {
            // A final blank only clears the bar.
            let last = match last.trim() {
                "" => before.rsplit('\r').find(|s| !s.trim().is_empty()),
                _ => Some(last),
            };
            let last = last.unwrap_or_default();
            // Without a colour, `significant` has read every state.
            if before.contains('\u{1b}') {
                let mut seen = last;
                for state in before.split('\r') {
                    // One is often drawn again as it was; that needs no second look.
                    if state != seen && state != last && coloured(state) {
                        // That state, not the whole line: `noise` redacts what it gets, which takes
                        // the returns out and would join the last word of a state to the next one.
                        return (state, 0);
                    }
                    seen = state;
                }
            }
            (last, body.matches('\r').count())
        }
        _ => (body, 0),
    }
}

/// A line without its totals that count no failure. What is left of one that has some is
/// put together in `scratch`, so that no line of a long log needs a buffer of its own.
fn without_totals<'a>(line: &'a str, scratch: &'a mut String) -> &'a str {
    scratch.clear();
    let mut from = 0;
    for total in NONE_FAILED.find_iter(line) {
        if !NO_TOTAL.is_match(&line[total.start()..]) {
            scratch.push_str(&line[from..total.start()]);
            from = total.end();
        }
    }
    if from == 0 {
        return line;
    }
    scratch.push_str(&line[from..]);
    scratch
}

fn is_step(line: &str, scratch: &mut String) -> bool {
    if !STEP.is_match(line) || MILESTONE.is_match(line) {
        return false;
    }
    let line = without_totals(line, scratch);
    !FAILED.is_match(line) && !WARNED.is_match(line)
}

/// Which lines are noise. Nothing is said about rows too short to matter.
fn noise(output: &Output<'_>) -> Vec<bool> {
    let lines = &output.lines;
    let mut noise = vec![false; lines.len()];
    let mut steps: Vec<usize> = Vec::new();
    let (mut shape, mut scratch) = (String::new(), String::new());
    let row = |steps: &mut Vec<usize>, noise: &mut [bool]| {
        let broken = steps.iter().find(|at| NOT_FINITE.is_match(lines[**at]));
        let last = steps.len().saturating_sub(2);
        for at in steps.get(1..last).unwrap_or_default() {
            noise[*at] = Some(at) != broken;
        }
        steps.clear();
    };
    for at in 0..lines.len() {
        let shown = output.shown(at).0;
        if shown.len() < 4 {
            // Too short for any pattern, and some outputs have millions of them.
            if !shown.trim().is_empty() {
                row(&mut steps, &mut noise);
            }
            continue;
        }
        let plain = if shown.contains('\u{1b}') {
            scrub::redact(shown)
        } else {
            Cow::Borrowed(shown)
        };
        if plain.trim().is_empty() {
            continue;
        }
        let bar = plain.contains('%') && BAR.is_match(&plain);
        let probe = || PROBE_OK.is_match(&plain) && !PROBE_BAD.is_match(&plain);
        if bar || ROUTINE.is_match(&plain) || probe() {
            if significant(&plain, bar) {
                row(&mut steps, &mut noise);
            } else {
                noise[at] = true;
            }
        } else if is_step(&plain, &mut scratch) {
            // A series is made of lines that differ in numbers alone.
            let now = DIGITS.replace_all(&plain, "0");
            if !steps.is_empty() && now != shape {
                row(&mut steps, &mut noise);
            }
            shape = now.into_owned();
            steps.push(at);
        } else {
            row(&mut steps, &mut noise);
        }
    }
    row(&mut steps, &mut noise);

    // A message of one or two lines that comes again and again.
    for every in [1, 2] {
        let mut from = every;
        for at in every..=lines.len() {
            let same = lines.get(at).is_some_and(|line| {
                let text = bare(line);
                text == bare(lines[at - every])
                    && text.len() >= 8
                    && text.bytes().any(|b| b.is_ascii_alphabetic())
            });
            if !same {
                if at - from >= MIN_REPEATS {
                    noise[from..at].fill(true);
                }
                from = at + 1;
            }
        }
    }

    // Blank lines between two noisy ones go with them; short rows stay.
    let mut at = 0;
    while at < lines.len() {
        if !noise[at] {
            at += 1;
            continue;
        }
        let (from, mut last) = (at, at);
        while at < lines.len() && (noise[at] || bare(lines[at]).trim().is_empty()) {
            if noise[at] {
                last = at;
            }
            at += 1;
        }
        noise[from..=last].fill(last + 1 - from >= MIN_RUN);
    }
    noise
}

/// Numbers are those of the whole text, for a reader that wants these lines.
fn marker(from: usize, to: usize) -> String {
    let count = to - from;
    format!(
        "[lines {}-{to} left out: {count} routine or repeated lines]\n",
        from + 1
    )
}

/// A text split into lines, with the noisy ones known.
pub struct Output<'a> {
    text: &'a str,
    lines: Vec<&'a str>,
    /// Cache long redraws only: one line may have thousands of states, but
    /// allocating a tree entry for every tiny bar can dwarf the entire log.
    settled: BTreeMap<usize, (&'a str, usize)>,
    noise: Vec<bool>,
    /// Nothing in it may change.
    diff: bool,
}

impl<'a> Output<'a> {
    pub fn new(text: &'a str) -> Self {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let diff = DIFF.is_match(text);
        let settled = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.len() > MAX_LINE && bare(line).contains('\r'))
            .take(4096)
            .map(|(at, line)| (at, settled(line)))
            .collect();
        let mut out = Self {
            text,
            lines,
            settled,
            noise: Vec::new(),
            diff,
        };
        out.noise = if diff {
            vec![false; out.lines.len()]
        } else {
            noise(&out)
        };
        out
    }

    fn shown(&self, at: usize) -> (&'a str, usize) {
        self.settled
            .get(&at)
            .copied()
            .unwrap_or_else(|| settled(self.lines[at]))
    }

    /// Everything but the noise.
    pub fn reduced(&self) -> Digest {
        let Self {
            text, lines, noise, ..
        } = self;
        let mut out = String::with_capacity(text.len() / 2);
        let (mut dropped, mut at) = (0, 0);
        while at < lines.len() {
            if noise[at] {
                let from = at;
                while noise.get(at) == Some(&true) {
                    at += 1;
                }
                dropped += at - from;
                out.push_str(&marker(from, at));
                continue;
            }
            let (shown, states) = self.shown(at);
            if states > 0 {
                dropped += states;
                out.push_str(shown);
                out.push_str(&lines[at][bare(lines[at]).len()..]);
            } else {
                out.push_str(lines[at]);
            }
            at += 1;
        }
        // A source file may hold a piece of such a log; a small gain is not worth it.
        if self.diff || dropped == 0 || out.len() > text.len() / 10 * 9 {
            return Digest {
                text: text.to_string(),
                dropped: 0,
            };
        }
        Digest { text: out, dropped }
    }

    /// At most `max` bytes. Keep the tail and single-line diagnostic anchors
    /// before filling the remaining space with context, warnings and the start.
    pub fn summary(&self, max: usize) -> String {
        let mut short = self.reduced().text;
        if short.len() <= max {
            short.truncate(short.trim_end().len());
            return short;
        }
        let Self { lines, noise, .. } = self;
        let settled = |at: usize| self.shown(at).0;
        let cut = |at: usize| match side(lines, at) {
            Some(shown) => Cow::Owned(shown),
            None => Cow::Borrowed(scrub::head(settled(at), MAX_LINE)),
        };
        let mut chosen = BTreeSet::new();
        // Each line may open a gap, so it pays for a marker unless it has a neighbour.
        let mut room = max.saturating_sub(80);
        let take = |at: usize, limit: &mut usize, chosen: &mut BTreeSet<usize>| {
            if chosen.contains(&at) || lines.get(at).is_none() || noise[at] {
                return true;
            }
            let beside = at > 0 && chosen.contains(&(at - 1)) || chosen.contains(&(at + 1));
            let cost = cut(at).len() + 5 + if beside { 0 } else { 60 };
            let fits = cost <= *limit;
            if fits {
                *limit -= cost;
                chosen.insert(at);
            }
            fits
        };

        let mut end = room * 35 / 100;
        room -= end;
        let last = lines.iter().rposition(|l| !l.trim().is_empty());
        for at in (0..=last.unwrap_or(0)).rev() {
            if !take(at, &mut end, &mut chosen) {
                break;
            }
        }
        room += end;
        let mut scratch = String::new();
        let mut matches = |at: usize, pattern: &Regex| {
            !noise[at] && {
                let line = settled(at);
                // Most lines match nothing, whatever totals they have.
                pattern.is_match(line) && pattern.is_match(without_totals(line, &mut scratch))
            }
        };
        let take_near = |at: usize,
                         before: usize,
                         after: usize,
                         room: &mut usize,
                         chosen: &mut BTreeSet<usize>| {
            if !take(at, room, chosen) {
                return false;
            }
            for near in at + 1..=at + after {
                if lines.get(near).is_none_or(|l| l.trim().is_empty()) {
                    break;
                }
                take(near, room, chosen);
            }
            for near in (at.saturating_sub(before)..at).rev() {
                if lines[near].trim().is_empty() {
                    break;
                }
                take(near, room, chosen);
            }
            true
        };

        // An early assertion can have a long traceback; reserve the first and
        // last failures before spending room on any one failure's context.
        let mut errors = (0..lines.len()).filter(|&at| matches(at, &FAILED));
        for at in [errors.next(), errors.next_back()].into_iter().flatten() {
            take(at, &mut room, &mut chosen);
        }
        if let Some(at) = (0..lines.len()).find(|&at| {
            let line = settled(at);
            !noise[at] && (NOT_FINITE.is_match(line) || DIVERGED.is_match(line))
        }) {
            take(at, &mut room, &mut chosen);
        }
        for pattern in [&*CHECKPOINT, &*THROUGHPUT, &*WALL_TIME] {
            if let Some(at) =
                (0..lines.len()).rfind(|&at| !noise[at] && pattern.is_match(settled(at)))
            {
                take(at, &mut room, &mut chosen);
            }
        }
        let mut seen = HashSet::new();
        for (pattern, before, after) in [(&ASSERTED, 3, 60), (&FAILED, 3, 5), (&WARNED, 0, 2)] {
            for at in 0..lines.len() {
                if !matches(at, pattern) || !seen.insert(settled(at).trim()) {
                    continue;
                }
                if !take_near(at, before, after, &mut room, &mut chosen) {
                    break;
                }
            }
        }
        for at in 0..lines.len() {
            if !take(at, &mut room, &mut chosen) {
                break;
            }
        }

        let mut out = String::new();
        let mut next = 0;
        for at in chosen {
            if at > next {
                out.push_str(&format!("[lines {}-{at} left out]\n", next + 1));
            }
            let line = settled(at);
            out.push_str(&cut(at));
            out.push_str(if line.len() > MAX_LINE { "…\n" } else { "\n" });
            next = at + 1;
        }
        if next < lines.len() {
            out.push_str(&format!("[lines {}-{} left out]\n", next + 1, lines.len()));
        }
        out.truncate(out.trim_end().len());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` lines made from a pattern that holds one `§`.
    fn rows(count: usize, line: &str) -> String {
        (0..count)
            .map(|n| line.replace('§', &n.to_string()) + "\n")
            .collect()
    }
    fn reduce(text: &str) -> Digest {
        Output::new(text).reduced()
    }
    fn summary(text: &str, max: usize) -> String {
        Output::new(text).summary(max)
    }
    fn has(text: &str, words: &[&str]) {
        for word in words {
            assert!(text.contains(word), "no {word:?} in:\n{text}");
        }
    }

    #[test]
    fn cargo_keeps_diagnostics_failures_and_totals() {
        let log = rows(40, "   Compiling crate-§ v1.0.§")
            + "warning: unused variable: `x`\n --> src/lib.rs:7:9\n  |\n7 |     let x = 1;\n\n"
            + "    Finished `test` profile [unoptimized] target(s) in 41.02s\n"
            + "     Running unittests src/lib.rs (target/debug/deps/a-0a1b)\n\nrunning 302 tests\n"
            + &rows(150, "test parser::reads_error_§ ... ok")
            + "test parser::empty_input ... FAILED\n"
            + &rows(151, "test solver::step_§ ... ok")
            + "\nfailures:\n\n---- parser::empty_input stdout ----\n\
               thread 'parser::empty_input' panicked at src/parser.rs:88:5:\n\
               assertion `left == right` failed\n  left: 0\n right: 1\n\n\nfailures:\n    parser::empty_input\n\n\
               test result: FAILED. 301 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        let kept = [
            "unused variable: `x`\n --> src/lib.rs:7:9",
            "test parser::empty_input ... FAILED",
            "panicked at src/parser.rs:88:5:\nassertion `left == right` failed\n  left: 0\n right: 1",
            "301 passed; 1 failed",
        ];
        let short = reduce(&log);
        has(&short.text, &kept);
        has(
            &short.text,
            &["[lines 1-40 left out: 40 routine or repeated lines]\nwarning: "],
        );
        assert!(short.text.len() * 10 < log.len(), "{}", short.text);
        let gone = log.lines().count() - short.text.lines().count();
        assert_eq!(short.dropped, gone + 3, "each marker stands for its lines");
        assert_eq!(summary(&log, 2500), short.text.trim_end());
        assert_eq!(
            reduce(&short.text).text,
            short.text,
            "nothing is left to do"
        );
    }

    #[test]
    fn python_keeps_the_traceback_and_the_failed_test() {
        let log = "============ test session starts ============\ncollected 412 items\n\n"
            .to_string()
            + &rows(30, "tests/test_mod_§.py .......... [ 4%]")
            + "tests/test_dist.py ...F..                  [ 80%]\n"
            + &rows(20, "tests/test_late.py::test_case[§] PASSED [ 90%]")
            + "\n=================== FAILURES ===================\n_______ test_kl _______\n\n\
               >       assert kl(p, q) == approx(0.5)\nE       assert 0.25 == 0.5 ± 5.0e-07\n\n\
               tests/test_dist.py:31: AssertionError\n\
               =========== short test summary info ===========\n\
               FAILED tests/test_dist.py::test_kl - assert 0.25 == 0.5\n\
               ======== 1 failed, 411 passed in 12.31s ========\n";
        let short = reduce(&log).text;
        has(
            &short,
            &[
                "tests/test_dist.py ...F..",
                "E       assert 0.25",
                "test_dist.py:31: AssertionError",
                "1 failed, 411 passed in 12.31s",
            ],
        );
        assert!(
            !short.contains("PASSED") && !short.contains("test_mod_"),
            "{short}"
        );

        // A crash in the middle of unknown output still makes it into a summary.
        let crash = rows(400, "row § of something nobody knows")
            + "Traceback (most recent call last):\n  File \"train.py\", line 41, in <module>\n    main()\n  \
               File \"train.py\", line 12, in main\n    x = load()\nKeyError: 'weights'\n"
            + &rows(400, "cleanup of worker § is done");
        let short = summary(&crash, 2500);
        has(
            &short,
            &[
                "File \"train.py\", line 12, in main",
                "KeyError: 'weights'",
                "worker 399 is done",
            ],
        );
        has(&short, &[" left out]\n", "row 0 of"]);
        assert!(short.len() <= 2500, "{}", short.len());
    }

    #[test]
    fn javascript_go_and_compilers_keep_what_failed() {
        let node = rows(60, "✔ parses form § (0.4ms)")
            + "✖ rejects an empty form (1.2ms)\nℹ tests 61\nℹ pass 60\nℹ fail 1\n";
        has(
            &reduce(&node).text,
            &["✖ rejects an empty form", "ℹ fail 1"],
        );
        let tap = "TAP version 13\n".to_string()
            + &rows(
                30,
                "# Subtest: case §\nok 1 - case §\n  ---\n  duration_ms: 0.4\n  type: 'test'\n  ...",
            )
            + "# Subtest: bad\nnot ok 31 - bad\n  ---\n  duration_ms: 3.1\n  location: 'a.test.js:4:1'\n  \
               error: 'Expected 1'\n  ...\n1..31\n# fail 1\n";
        let short = reduce(&tap).text;
        has(
            &short,
            &[
                "not ok 31 - bad\n  ---\n",
                "location: 'a.test.js:4:1'\n  error:",
                "# fail 1",
            ],
        );
        assert!(short.len() * 5 < tap.len(), "{short}");
        let go = rows(50, "=== RUN   TestCase§\n--- PASS: TestCase§ (0.00s)")
            + "=== RUN   TestSum\n    sum_test.go:14: got 3, want 4\n--- FAIL: TestSum (0.00s)\nFAIL\n\
               FAIL\texample.com/sum\t0.012s\n"
            + &rows(5, "ok  \texample.com/pkg§\t0.101s");
        has(
            &reduce(&go).text,
            &[
                "sum_test.go:14: got 3, want 4\n--- FAIL: TestSum",
                "FAIL\texample.com/sum",
            ],
        );
        let make = rows(
            90,
            "[ 12%] Building CXX object src/CMakeFiles/app.dir/file§.cpp.o",
        ) + &rows(10, "/usr/bin/nvcc -O3 -I. -x cu -c kernel§.cu -o kernel§.o")
            + "kernel7.cu(41): error: identifier \"dim_t\" is undefined\n\
               src/a.c:10:5: warning: implicit declaration of function 'f' [-Wimplicit]\n\
               /usr/bin/ld: main.o: undefined reference to `g'\nmake: *** [Makefile:12: app] Error 1\n";
        let short = reduce(&make).text;
        has(
            &short,
            &[
                "kernel7.cu(41): error:",
                "a.c:10:5: warning:",
                "undefined reference",
                "Error 1",
            ],
        );
        assert_eq!(short.lines().count(), 5, "{short}");
    }

    #[test]
    fn training_keeps_both_ends_milestones_and_the_first_nan() {
        let log = "loading data\n".to_string()
            + &rows(200, "epoch 1 step § | loss 2.31 | lr 3e-4 | 12.1 it/s")
            + "validation: ppl 9.1, saved checkpoint ckpt/1.pt\n"
            + &rows(50, "step § | loss 1.9 | grad_norm 0.4 | epoch 1.§")
            + &rows(50, "epoch 2 step § | loss nan | lr 3e-4")
            + "done in 00:41:10\n";
        let short = reduce(&log).text;
        has(
            &short,
            &[
                "step 0 |",
                "step 199 |",
                "step 49 | loss 1.9",
                "saved checkpoint ckpt/1.pt",
                "epoch 2 step 0 | loss nan",
                "epoch 2 step 49 |",
                "done in 00:41:10",
            ],
        );
        assert!(short.lines().count() < 16, "{short}");

        let bar = (0..300)
            .map(|n| format!("\r{}%|███   | {n}/300 [00:01<00:02, 9.1it/s]", n / 3))
            .collect::<String>()
            + "\r100%|██████| 300/300 [00:30<00:00, 9.9it/s]\nsaved\n";
        let short = reduce(&bar);
        assert_eq!(
            short.text,
            "100%|██████| 300/300 [00:30<00:00, 9.9it/s]\nsaved\n"
        );
        assert_eq!(short.dropped, 301);

        // Cargo and progress prefixes are not evidence of success. Pipes can
        // interleave another process's stderr, even before a carriage return.
        let evidence = [
            "   Compiling mod: src/m.rs:76:3: error: no impl",
            " 50%|██  | 50/100 train.py:82 CUDA out of memory: 23.75 GiB",
            " 51%|██  | 51/100 loss=NaN",
            " 52%|██  | 52/100 slurmstepd: error: Detected 1 oom_kill event",
            " 53%|██  | 53/100 UserWarning: 24.1 ms at cpu.py:7",
            " 54%|██  | 54/100 kernel.cu:9: illegal memory access\r55%|██  | 55/100",
            " 56%|██  | 56/100 eval_loss=0.0381",
        ];
        let interleaved = rows(50, "   Compiling dep-§")
            + &evidence.join("\n")
            + "\n"
            + &rows(50, "   Compiling lib-§");
        let short = reduce(&interleaved);
        for line in evidence {
            assert!(short.text.contains(line), "missing {line}: {}", short.text);
        }
        assert_eq!(short.dropped, 100);

        // Colour does not hide them: the raw line stays, whatever the states next to
        // the diagnostic end and start with. If nothing is lost, the last state will do.
        let around = rows(9, "   Compiling dep-§");
        let (bar, next) = (" 57%|██  | 57/100", "58%|██  | 58/100");
        let error = "\u{1b}[31merror\u{1b}[0m: shard 3";
        let green = "\u{1b}[32m57%\u{1b}[0m|██  | 57/100";
        for (line, last) in [
            (format!("{bar}\r{error}\r{next}"), None),
            (
                format!("{bar} \u{1b}[K\u{1b}[1;31mFAILED\u{1b}[0m\r{next}"),
                None,
            ),
            (
                format!("{bar}\r\u{1b}[33mWARN\u{1b}[0m 느린 디스크\r{error}"),
                None,
            ),
            (format!("{bar} loss=\u{1b}[31mnan\u{1b}[0m\r{next}"), None),
            (
                format!("{bar} \u{1b}[32meval_loss\u{1b}[0m=0.0381\r{next}"),
                None,
            ),
            // States that are drawn again as they were hide none either.
            (format!("{green}\r{green}\r{error}\r{error}\r{next}"), None),
            (format!("{green}\r{error}\r{green}\r{error}"), Some(error)),
            (format!("{bar}\r{next}\r{error}"), Some(error)),
            (format!("{bar}\r{error}\r      "), Some(error)),
            (
                "   Compiling 3/10 \u{1b}[1mbest\u{1b}[0m\r2 shards lost".into(),
                Some("2 shards lost"),
            ),
        ] {
            let short = reduce(&format!("{around}{line}\r\n{around}"));
            let states = last.map_or(0, |_| line.matches('\r').count());
            let shown = last.unwrap_or(&line);
            let want = format!("{}{shown}\r\n{}", marker(0, 9), marker(10, 19));
            assert_eq!((short.text, short.dropped), (want, 18 + states));
        }
        // Coloured progress alone settles as any, and a summary stays in its bound.
        let bars: String = (0..100)
            .map(|n| format!("\r\u{1b}[32m{n}%\u{1b}[0m|██  | {n}/100"))
            .collect();
        let last = "\u{1b}[32m100%\u{1b}[0m|████| 100/100\r\nsaved\n";
        let short = reduce(&format!("{bars}\r{last}"));
        assert_eq!((short.text.as_str(), short.dropped), (last, 101));
        let log = format!("{bars}\r{error}{bars}\n") + &rows(200, "worker § is up");
        let short = summary(&log, 1000);
        assert!(short.starts_with(error) && short.len() <= 1000, "{short}");

        let warned = "start\n".to_string()
            + &"/x/y.py:3: UserWarning: slow path\n  warnings.warn(text)\n".repeat(80)
            + "end\n";
        let short = reduce(&warned).text;
        assert_eq!(short.matches("UserWarning").count(), 1, "{short}");
    }

    #[test]
    fn what_matters_in_a_step_row_is_never_called_routine() {
        // Evaluation rows and an error inside a step line stay.
        let mut hf = String::new();
        for epoch in 1..=3 {
            hf += &rows(
                100,
                &format!("step {epoch}§ | loss 1.2 | lr 3e-4 | epoch {epoch}.0"),
            );
            hf += &format!(
                "step {epoch}x | eval_loss 0.9{epoch} | eval_accuracy 0.8 | epoch {epoch}.0\n"
            );
        }
        hf += &rows(
            10,
            "step 7§ | loss 1.0 | lr 3e-4 | epoch 3.0 CUDA error: an illegal memory access",
        );
        let short = reduce(&hf).text;
        has(
            &short,
            &[
                "eval_loss 0.91",
                "eval_loss 0.92",
                "eval_loss 0.93",
                "CUDA error",
            ],
        );
        let keras = rows(20, "Epoch §/20 - loss: 0.3 - val_loss: 0.4 - lr: 0.001");
        assert_eq!(reduce(&keras).text, keras);

        // The step where a loss became nan shows, however the nan is written.
        for bad in [
            "loss tensor(nan, device='cuda:0')",
            "loss [nan]",
            "loss 'nan'",
        ] {
            let log = rows(250, "step § | loss tensor(1.5, device='cuda:0')")
                + &rows(150, &format!("step 25§ | {bad}"));
            let short = reduce(&log).text;
            has(&short, &[&format!("step 250 | {bad}")]);
            assert!(short.lines().count() < 12, "{short}");
        }

        // Data is never routine, and a series is one shape.
        let json = rows(300, "{\"step\": §, \"loss\": 0.5, \"lr\": 0.001}");
        assert_eq!(reduce(&json).text, json);
        let mixed = rows(100, "step § | loss 1.0")
            + "step 100 | loss 1.0 | gnorm 3.1 | clipped\n"
            + &rows(100, "step 1§ | loss 1.0");
        has(&reduce(&mixed).text, &["gnorm 3.1 | clipped"]);
    }

    #[test]
    fn an_assertion_keeps_both_sides_whatever_comes_around() {
        let side = |name: &str, last: &str| {
            format!("{name}: Pose {{\n")
                + &rows(20, "    field_§: 1.0,")
                + &format!("    last: {last},\n}}\n")
        };
        // What the program says itself, before and after, as in a workspace run that goes on.
        let said = |from: usize| -> String {
            (from..from + 120)
                .map(|n| {
                    let [a, b, c, d] = [
                        ["index", "about", "login", "search", "cart"][n % 5],
                        ["anna", "bert", "cara", "dirk", "emil", "fran", "gus"][n % 7],
                        ["get", "put", "head", "post"][n % 4],
                        ["the cache", "the disk", "the origin"][n / 140 % 3],
                    ];
                    format!("[server] {c} /{a} for {b} served from {d}\n")
                })
                .collect()
        };
        let log = said(0)
            + "running 2 tests\ntest pose::turns ... FAILED\ntest pose::moves ... ok\n\nfailures:\n\n---- pose::turns stdout ----\n\
               thread 'pose::turns' panicked at src/pose.rs:9:5:\nassertion `left == right` failed\n"
            + &side("  left", "1.0")
            + &side(" right", "99.0")
            + "\n"
            + &said(120);
        let sides = [
            "assertion `left == right` failed",
            "    last: 1.0,",
            " right: Pose {",
            "    last: 99.0,",
        ];
        has(&summary(&log, 2500), &sides);
        // In a full report too, after errors that fill it: the last failure is the one that ended the run.
        let log = (0..300)
            .map(|n| format!("error[E0425]: cannot find value `v{n}` in this scope\n --> src/m{n}.rs:{n}:5\n  |\n{n} |     v{n} + 1\n  |     ^^ not found\n\n"))
            .collect::<String>()
            + &log
            + &said(240)
            + &said(360);
        has(&summary(&log, 20_000), &sides);

        // Each side on one long line, as `{:?}` of a long text prints it, and more than a report holds:
        // where they differ, not where they agree.
        let long = |sha: &str| {
            rows(600, r#"\"key_§\": §,\n"#).replace('\n', "")
                + &format!(r#"\"sha\": \"{sha}\",\n\"tail\": 1"#)
        };
        let log = format!(
            "---- dock::replays stdout ----\nassertion `left == right` failed\n  left: (\"{}\")\n right: (\"{}\")\nnote: run with `RUST_BACKTRACE=1`\n",
            long("9322b16f"),
            long("54995198")
        ) + &said(0);
        for max in [2500, 20_000] {
            has(
                &summary(&log, max),
                &[
                    " bytes are the same on both sides] …",
                    r#"\"sha\": \"9322b16f\",\n\"tail\": 1")"#,
                    r#"\"sha\": \"54995198\","#,
                ],
            );
        }
    }

    #[test]
    fn a_passed_test_is_known_by_its_verdict() {
        let log = rows(50, "test_a (mod.Case.test_a§) ... ok")
            + &rows(50, "test_b[§] ... ok")
            + "test_b[50] ... FAILED\ntest_b[51] ... okay, but slow\n"
            + &rows(50, "test_c§ ... skipped 'no GPU'");
        let short = reduce(&log).text;
        has(&short, &["test_b[50] ... FAILED", "test_b[51] ... okay"]);
        assert_eq!(short.lines().count(), 4, "{short}");
    }

    #[test]
    fn a_probe_that_found_nothing_is_not_routine() {
        let good = rows(
            6,
            "-- Looking for lib§.h - found\nchecking for lib§.h... yes",
        );
        let cmake = "-- Looking for pthread.h - not found\n-- Performing Test HAS_FOO - Failed\n\
            -- Check for working C compiler: /usr/bin/cc - broken\n-- Detecting C compiler ABI info - failed\n\
            -- Found Foo: FALSE\nchecking for zlib.h... no\n";
        let short = reduce(&(good.clone() + &cmake.repeat(3) + &good)).text;
        assert_eq!(short.matches("not found").count(), 3, "{short}");
        has(
            &short,
            &[
                "HAS_FOO - Failed",
                "- broken",
                "ABI info - failed",
                "zlib.h... no",
                "Found Foo: FALSE",
            ],
        );
        let all = reduce(&good).text;
        assert!(all.starts_with("[lines 1-12 left out"), "{all}");
    }

    #[test]
    fn text_without_noise_comes_back_byte_for_byte() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        for file in std::fs::read_dir(root).unwrap() {
            let path = file.unwrap().path();
            if path.is_file() {
                let text = std::fs::read_to_string(&path).unwrap();
                let short = reduce(&text);
                assert_eq!((short.dropped, short.text == text), (0, true), "{path:?}");
            }
        }
        let log = rows(60, " test a::b§ ... ok") + &rows(60, "   Compiling x§ v1");
        let csv = "epoch,step,loss\n".to_string() + &rows(300, "1,§,0.25");
        for text in [
            format!("diff --git a/log b/log\n--- a/log\n+++ b/log\n@@ -1,120 +1,121 @@\n{log}+x\n"),
            csv,
            "a: 1\r\nb: 2\r\n\r\nc: 3".into(),
            "old\rmac\rtext\r".repeat(50),
            "}\n".repeat(200),
            "\n".repeat(50),
            String::new(),
        ] {
            let short = reduce(&text);
            assert_eq!((short.dropped, &short.text), (0, &text));
        }
        let few = "   Compiling a v1\n   Compiling b v1\nhello\n";
        assert_eq!(reduce(few).text, few, "too little to be worth a marker");
    }

    #[test]
    fn a_summary_fits_whatever_comes() {
        for text in [
            "x".repeat(100_000),
            rows(5000, "error: number § of very many"),
            "é".repeat(5000) + "\n" + &rows(900, "line §"),
        ] {
            let short = summary(&text, 2500);
            assert!(short.len() <= 2500 && !short.is_empty(), "{}", short.len());
        }
        let none = summary(&rows(300, "1 passed, 0 errors in file §"), 1000);
        has(&none, &["file 0\n", "file 299"]);
    }

    #[test]
    fn summary_keeps_root_final_error_divergence_and_run_metrics() {
        let log = rows(30, "init: loaded shard §")
            + "INF startup complete\n"
            + "error: root cause: dataloader shard 0 corrupt\n"
            + &rows(80, "error: retry worker § failed on batch §")
            + &rows(12, "saved checkpoint ckpt/step_§.pt")
            + &rows(30, "worker § flushed telemetry buffer")
            + "step 412 | loss=nan | grad_norm=inf\n"
            + &rows(30, "worker § syncing metrics")
            + "throughput: 1842.5 tok/s\n"
            + "wall_time: 183.4s\n"
            + &rows(30, "worker § draining queue")
            + "fatal: training aborted after unrecoverable NCCL timeout\n"
            + &rows(100, "teardown: releasing worker § handle");
        let short = summary(&log, 2500);
        assert!(short.len() <= 2500, "{}", short.len());
        has(
            &short,
            &[
                "error: root cause: dataloader shard 0 corrupt",
                "fatal: training aborted after unrecoverable NCCL timeout",
                "step 412 | loss=nan | grad_norm=inf",
                "saved checkpoint ckpt/step_11.pt",
                "throughput: 1842.5 tok/s",
                "wall_time: 183.4s",
                "[lines ",
            ],
        );
        assert!(
            short.matches("saved checkpoint").count() <= 2,
            "over-retained checkpoints:\n{short}"
        );
        // Gaps and retained lines must reconstruct the original line numbers.
        let raw: Vec<_> = log.lines().collect();
        let mut at = 0;
        for line in short.lines() {
            if let Some(span) = line
                .strip_prefix("[lines ")
                .and_then(|s| s.strip_suffix(" left out]"))
            {
                let (first, last) = span.split_once('-').unwrap();
                assert_eq!(first.parse::<usize>().unwrap(), at + 1);
                at = last.parse().unwrap();
            } else {
                assert_eq!(line, raw[at]);
                at += 1;
            }
        }
        assert_eq!(at, raw.len());
    }

    #[test]
    fn a_word_ends_where_a_boundary_would_be() {
        // What the patterns for whole lines spell out, and what it stands for.
        let spelled = [
            (r"\W(?:.{0,58}\W)?in", r"\b.{0,60}\bin"),
            (r"\W(.*(\W|_))?", r"\b.*(\b|_)"),
            (r"s?[\s:=\[('\x22#]+\d", r"s?\b[\s:=\[('\x22#]*\d"),
            (r"(\W.*)?", r"\b.*"),
            (r"(^|\W|_)", r"(\b|_)"),
            (r"(\W|_)", r"(\b|_)"),
            (r"(^|\W)", r"\b"),
            (r"(\W|$)", r"\b"),
        ];
        let whole = [&FAILED, &NOT_FINITE, &MILESTONE, &STEP, &PROGRESS]
            .into_iter()
            .chain([&THROUGHPUT, &WALL_TIME])
            .map(|pattern| pattern.as_str())
            .chain(ROUTINE.patterns().iter().map(String::as_str));
        let whole: Vec<&str> = whole.collect();
        for (edge, _) in spelled {
            assert!(whole.iter().any(|text| text.contains(edge)), "no {edge}");
        }

        let words = "error|KeyError|FAIL|oom_killer|nan|-inf|best|early stopping|eta|2 MB|ok 3|\
            12.5 tok/s|throughput: 3|runtime=4 s|step 5 loss|steps5 loss|lr epoch 7|lr_epoch 7|\
            test a ... ignored";
        let apart = [60, 61].map(|count| format!("done{}in 5 s", ".".repeat(count)));
        // Nothing, a space, parts of a word and other characters, in ASCII and beyond.
        let beside = ["", " ", "_", "7", "é", "\u{301}", "✔", "\r"];
        let lines: Vec<String> = (words.split('|').chain(apart.iter().map(String::as_str)))
            .flat_map(|word| beside.map(|a| beside.map(|b| format!("{a}{word}{b}"))))
            .flatten()
            .collect();
        for text in whole {
            assert!(!text.contains(r"\b"), "slow beyond ASCII: {text}");
            let twin = (spelled.iter()).fold(text.to_string(), |t, (a, b)| t.replace(a, b));
            let (is, was) = (pattern(text), pattern(&twin));
            for line in &lines {
                assert_eq!(is.is_match(line), was.is_match(line), "{line:?}: {text}");
            }
            let found = lines.iter().filter(|line| is.is_match(line)).count();
            assert!(twin == text || found > 0, "never matched: {text}");
        }
    }

    #[test]
    fn summary_avoids_metric_and_zero_error_false_positives() {
        for line in [
            "INF startup complete",
            "  INF: loading weights",
            "INF 2026-01-01 ready",
        ] {
            assert!(!NOT_FINITE.is_match(line), "{line}");
        }
        for line in ["inf", "  -Inf", "NaN", "inf,0", "INF step 3 loss=inf"] {
            assert!(NOT_FINITE.is_match(line), "{line}");
        }
        let zero_steps = rows(80, "step § | loss 1.2 | errors=0 | failed=0 | warnings=0");
        let reduced = reduce(&zero_steps);
        assert!(reduced.dropped > 70, "{}", reduced.text);

        let log = rows(60, "startup: worker § ready")
            + "info: gradient checkpointing enabled\n"
            + "note: throughput was lower than expected in dry run\n"
            + "note: the duration of each epoch depends on batch size\n"
            + "note: behaviors may diverge in v2\n"
            + "status: batch ok errors=0 failed=0\n"
            + &rows(60, "cleanup: worker § done");
        let short = summary(&log, 1000);
        assert!(short.len() <= 1000, "{}", short.len());
        for noise_line in [
            "gradient checkpointing enabled",
            "throughput was lower than expected",
            "duration of each epoch",
            "behaviors may diverge",
            "errors=0 failed=0",
        ] {
            assert!(
                !short.contains(noise_line),
                "false positive retained {noise_line:?}:\n{short}"
            );
        }
    }

    #[test]
    fn a_time_or_another_count_is_no_total_of_zero() {
        let kept = |line: &&str| {
            let log = rows(200, "case 1§ passed 0.41s")
                + line
                + "\n"
                + &rows(200, "case 2§ passed 0.40s");
            let short = summary(&log, 1000);
            assert!(short.len() <= 1000, "{}", short.len());
            short.lines().any(|shown| shown == *line)
        };
        // As scripts, CTest, Meson and Slurm's sacct write a failure, and what else is not zero.
        let failures = [
            "case 7 failed 0.42s",
            "case 7 failed: 0.00 s",
            "case 7 FAILED 0 sec",
            " 7/9 Test #7: rejects ...........***Failed    0.00 sec",
            "7/9 unit / rejects   FAIL   0.02s   exit status 1",
            "1234567  train  gpu  lab  8  FAILED  0:53",
            "7 tests, 2 errors 0.42s",
            "failed 0.5% of 2000 requests",
            "bind failed: 0.0.0.0:80",
            "warnings=0 errors=0 case 7 failed 0.42s",
            // The zero counts the word before it, not the one after.
            "passed=0 failed=3",
            "passed: 0 failed: 3 skipped: 0",
            "skipped:0 failed:0 errors:12",
            "errors=0 warnings=0 failures=1",
            "cached=0 warnings=2",
            // A total in the name of a failed test.
            "---- reports no errors stdout ----",
        ];
        let lost: Vec<_> = failures.iter().filter(|line| !kept(line)).collect();
        assert!(lost.is_empty(), "failures taken for totals: {lost:#?}");
        let totals = [
            "7 passed 0 failed 0.42s",
            "failed 0 in 0.42s",
            "Passed 7 Failed 0 Skipped 3",
            "passed=7 failed=0 seconds=0.42",
            "skipped:0 failed:0 errors:0",
            "Tests run: 7, Failures: 0, Errors: 0, Skipped: 0",
            "failures: 0.",
            "failed 0/7",
            "failed 0.00% of 2000 requests",
            "errors=0.0 | failed=0.0",
            "errors    0.000000",
            "passed=0 failed=0 errors=0",
            "passed: 0 failed: 0",
            "result: 0 failed, 3 passed",
            "0 errors: all clean",
        ];
        let shown: Vec<_> = totals.iter().filter(|line| kept(line)).collect();
        assert!(shown.is_empty(), "totals taken for failures: {shown:#?}");

        for told in ["upload failed 0.42s", "passed=0 failed=3"] {
            let steps = rows(20, &format!("step § | loss 1.2 | {told}"));
            assert_eq!(reduce(&steps).text, steps, "no plain training steps");
        }
    }
}
