//! Resolve calendar rules and local wall times, including clock changes.

use crate::types::{Failure, Result};
use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use time::{
    Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset,
    format_description::{parse_borrowed, parse_owned},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    fn of(day: time::Weekday) -> Self {
        use Day::*;
        [Mon, Tue, Wed, Thu, Fri, Sat, Sun][usize::from(day.number_days_from_monday())]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiOn {
    /// Whatever the outcome.
    Done,
    /// Only if a check failed or was cancelled; passing checks end the schedule unfired.
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOn {
    #[default]
    Completed,
    Succeeded,
    Failed,
    Cancelled,
    ArtifactsVerified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    At {
        at: i64,
    },
    Every {
        minutes: u64,
        from: i64,
    },
    /// At this local time, `HH:MM`, on these days, or on every day.
    Daily {
        at: String,
        days: Vec<Day>,
    },
    /// When this run, background command or remote job ends, however.
    AfterRun {
        run: String,
    },
    /// A separate variant prevents an older core from firing on any exit.
    AfterOutcome {
        run: String,
        on: RunOn,
    },
    Watch {
        event: String,
    },
    /// When GitHub's checks of this commit end, the one checked out when it was set.
    Ci {
        on: CiOn,
        commit: String,
    },
}

/// Seconds east of UTC that the local clock shows at a moment.
pub type Offset<'a> = &'a dyn Fn(i64) -> Result<i64>;

impl When {
    pub fn recurring(&self) -> bool {
        matches!(self, Self::Every { .. } | Self::Daily { .. })
    }
    pub(super) fn event(&self) -> bool {
        matches!(
            self,
            Self::AfterRun { .. }
                | Self::AfterOutcome { .. }
                | Self::Watch { .. }
                | Self::Ci { .. }
        )
    }
    /// The first due time after `t` of what follows a clock; none for an event or
    /// when none is left.
    pub(super) fn after(&self, t: i64, offset: Offset) -> Result<Option<i64>> {
        Ok(match self {
            Self::At { at } => (*at > t).then_some(*at),
            Self::Every { minutes, from } => {
                let step = *minutes as i64 * 60;
                Some(if t < *from {
                    *from
                } else {
                    from + ((t - from) / step + 1) * step
                })
            }
            Self::Daily { at, days } => Some(daily(at, days, t, offset)?),
            Self::AfterRun { .. }
            | Self::AfterOutcome { .. }
            | Self::Watch { .. }
            | Self::Ci { .. } => None,
        })
    }
}

fn bad_time(text: &str) -> Failure {
    Failure::invalid(format!(
        "not a time: `{text}`; give YYYY-MM-DDTHH:MM in local time, or with Z or +HH:MM"
    ))
}

pub(super) fn clock(text: &str) -> Result<(u8, u8)> {
    let (h, m) = text.trim().split_once(':').ok_or_else(|| bad_time(text))?;
    let (h, m) = (h.parse::<u8>(), m.parse::<u8>());
    match (h, m) {
        (Ok(h), Ok(m)) if h < 24 && m < 60 => Ok((h, m)),
        _ => Err(Failure::invalid(format!(
            "not a time of day: `{text}`; give HH:MM"
        ))),
    }
}

/// The moment the local clock shows `wall`, counted as if it were UTC. In the hour
/// a clock skips, the moment an hour later; in the hour it repeats, the first.
fn local(wall: i64, offset: Offset) -> Result<i64> {
    // The offsets of a day before and after: those on both sides of a change.
    let a = wall - offset(wall - 86_400)?;
    let b = wall - offset(wall + 86_400)?;
    let fits = |t: i64| -> Result<bool> { Ok(t + offset(t)? == wall) };
    Ok(match (fits(a)?, fits(b)?) {
        (true, true) => a.min(b),
        (true, false) => a,
        (false, true) => b,
        (false, false) => a.max(b),
    })
}

/// The next `at` on one of `days` after `t`. Days are the local calendar's, so a
/// repeated hour does not fire twice and a skipped one fires once.
pub(super) fn daily(at: &str, days: &[Day], t: i64, offset: Offset) -> Result<i64> {
    let (hour, minute) = clock(at)?;
    let wall = OffsetDateTime::from_unix_timestamp(t + offset(t)?).map_err(|_| bad_time(at))?;
    let mut date = wall.date();
    let next = |d: Date| d.next_day().ok_or_else(|| bad_time(at));
    if (wall.hour(), wall.minute()) >= (hour, minute) {
        date = next(date)?;
    }
    let time = Time::from_hms(hour, minute, 0).map_err(|_| bad_time(at))?;
    // Eight: in a repeated hour today's time may lie behind, a week before the next one.
    for _ in 0..8 {
        if days.is_empty() || days.contains(&Day::of(date.weekday())) {
            let wall = PrimitiveDateTime::new(date, time)
                .assume_utc()
                .unix_timestamp();
            let due = local(wall, offset)?;
            if due > t {
                return Ok(due);
            }
        }
        date = next(date)?;
    }
    Err(Failure::invalid("no day to run on"))
}

/// `YYYY-MM-DDTHH:MM[:SS]`, in local time or with `Z` or `±HH:MM`.
pub fn moment(text: &str, offset: Offset) -> Result<i64> {
    let bad = || bad_time(text);
    let t = text.trim().replacen([' ', 't'], "T", 1).replace('z', "Z");
    let t = t
        .strip_suffix('Z')
        .map_or(t.clone(), |t| format!("{t}+00:00"));
    let wall = "[year]-[month]-[day]T[hour]:[minute][optional [:[second]]]";
    let zoned = format!("{wall}[offset_hour sign:mandatory]:[offset_minute]");
    let form = |f: &str| parse_owned::<2>(f).map_err(|_| bad());
    if let Ok(at) = OffsetDateTime::parse(&t, &form(&zoned)?) {
        return Ok(at.unix_timestamp());
    }
    let at = PrimitiveDateTime::parse(&t, &form(wall)?).map_err(|_| bad())?;
    local(at.assume_utc().unix_timestamp(), offset)
}

/// Asks `date` rather than a time zone database of our own; GNU and BSD spell it apart.
pub fn local_offset(t: i64) -> Result<i64> {
    let (at, plain) = (format!("@{t}"), t.to_string());
    let form = parse_borrowed::<2>("[offset_hour sign:mandatory][offset_minute]");
    let form = form.map_err(|e| Failure::invalid(e.to_string()))?;
    for args in [["-d", &at, "+%z"], ["-r", &plain, "+%z"]] {
        let out = Command::new("date")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let text = out.ok().filter(|o| o.status.success()).map(|o| o.stdout);
        let text = String::from_utf8_lossy(&text.unwrap_or_default())
            .trim()
            .to_string();
        if let Ok(offset) = UtcOffset::parse(&text, &form) {
            return Ok(offset.whole_seconds().into());
        }
    }
    Err(Failure::invalid(
        "the local time zone cannot be read: `date` answered neither way",
    ))
}
