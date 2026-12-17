use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: String,
    /// Set when a window covers only part of the provider's models.
    pub group: Option<String>,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    pub windows: Vec<Window>,
    /// The account could pay beyond the plan once a window is full.
    pub credits_possible: bool,
    pub observed_at: i64,
    pub source: String,
}

impl Quota {
    /// The most used window that applies to `group` and has not reset since it
    /// was observed. A window past its reset time says nothing about now, and
    /// one without a reset time counts for an hour.
    pub fn fullest(&self, group: Option<&str>, now: i64) -> Option<&Window> {
        self.windows
            .iter()
            .filter(|w| w.group.is_none() || group.is_none() || w.group.as_deref() == group)
            .filter(|w| w.resets_at.unwrap_or(self.observed_at + 3600) > now)
            .max_by(|a, b| a.used_percent.total_cmp(&b.used_percent))
    }
}

/// `account/rateLimits/read` of the Codex app server.
pub fn codex(result: &Value) -> Option<Quota> {
    let limits = result.get("rateLimits")?;
    let window = |key: &str| -> Option<Window> {
        let row = limits.get(key)?;
        let minutes = row.get("windowDurationMins").and_then(Value::as_i64);
        Some(Window {
            id: match minutes {
                Some(10080) => "weekly".into(),
                Some(m) if m % 60 == 0 => format!("{}h", m / 60),
                _ => key.into(),
            },
            group: None,
            used_percent: row.get("usedPercent")?.as_f64()?,
            resets_at: row.get("resetsAt").and_then(Value::as_i64),
        })
    };
    let mut windows: Vec<_> = ["primary", "secondary"]
        .into_iter()
        .filter_map(window)
        .collect();
    // The server can refuse plan usage before a percentage reaches 100.
    if result.get("ordinaryUsageAllowed") == Some(&Value::Bool(false)) {
        windows.push(Window {
            id: "plan".into(),
            group: None,
            used_percent: 100.0,
            resets_at: windows.iter().filter_map(|w| w.resets_at).max(),
        });
    }
    let credits = limits.get("credits");
    let flag = |key: &str| credits.and_then(|c| c.get(key)) == Some(&Value::Bool(true));
    (!windows.is_empty()).then(|| Quota {
        windows,
        credits_possible: flag("hasCredits") || flag("unlimited"),
        observed_at: crate::now(),
        source: "codex app-server".into(),
    })
}

/// `agy usage --json`. It does not include the credit balance; reading that
/// takes another slow call, so credits are assumed to exist.
pub fn agy(usage: &Value) -> Option<Quota> {
    let groups = usage.pointer("/command/data/groups")?.as_array()?;
    let windows: Vec<_> = groups
        .iter()
        .filter_map(|g| g.get("buckets")?.as_array())
        .flatten()
        .filter_map(|bucket| {
            let id = bucket.get("id")?.as_str()?;
            Some(Window {
                id: id.into(),
                group: id.rsplit_once('-').map(|(group, _)| group.to_string()),
                used_percent: 100.0 * (1.0 - bucket.get("remaining_fraction")?.as_f64()?),
                resets_at: bucket
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(epoch),
            })
        })
        .collect();
    (!windows.is_empty()).then(|| Quota {
        windows,
        credits_possible: true,
        observed_at: crate::now(),
        source: "agy usage".into(),
    })
}

/// The `get_usage` reply of Claude Code.
pub fn claude_usage(reply: &Value) -> Option<Quota> {
    let limits = reply.get("rate_limits")?;
    let windows: Vec<_> = limits
        .get("limits")?
        .as_array()?
        .iter()
        .filter_map(|row| {
            let name = row.pointer("/scope/model/display_name");
            let group = name.and_then(Value::as_str).map(str::to_lowercase);
            let span = match row.get("kind")?.as_str()? {
                "session" => "5h",
                kind if kind.starts_with("weekly") => "weekly",
                other => other,
            };
            let percent = row.get("percent_precise").or_else(|| row.get("percent"));
            Some(Window {
                id: group
                    .as_ref()
                    .map_or(span.into(), |g| format!("{g}-{span}")),
                group,
                used_percent: percent?.as_f64()?,
                resets_at: row.get("resets_at").and_then(Value::as_str).and_then(epoch),
            })
        })
        .collect();
    let extra = |key: &str| limits.pointer(&format!("/extra_usage/{key}"));
    (!windows.is_empty()).then(|| Quota {
        windows,
        credits_possible: extra("is_enabled") != Some(&Value::Bool(false))
            || extra("credits_can_pay").and_then(Value::as_str) != Some("no"),
        observed_at: crate::now(),
        source: "claude get_usage".into(),
    })
}

/// `rate_limit_info` of a Claude Code stream event.
pub fn claude(info: &Value) -> Option<Quota> {
    let mut windows: Vec<_> = info
        .get("unifiedWindows")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, row)| {
            Some(Window {
                id: claude_window(id).into(),
                group: None,
                used_percent: 100.0 * row.get("utilization")?.as_f64()?,
                resets_at: row.get("resetsAt").and_then(Value::as_i64),
            })
        })
        .collect();
    let text = |key: &str| info.get(key).and_then(Value::as_str);
    if text("status") == Some("rejected") {
        windows.push(Window {
            id: text("rateLimitType").map_or("plan", claude_window).into(),
            group: None,
            used_percent: 100.0,
            resets_at: info.get("resetsAt").and_then(Value::as_i64),
        });
    }
    (!windows.is_empty()).then(|| Quota {
        windows,
        credits_possible: text("overageStatus").is_some_and(|s| s != "rejected"),
        observed_at: crate::now(),
        source: "claude stream".into(),
    })
}

fn claude_window(id: &str) -> &str {
    match id {
        "five_hour" => "5h",
        "seven_day" => "weekly",
        other => other,
    }
}

/// Plan and credits from the text of Kiro's `/usage`:
/// `… | resets on 2027-01-01 | KIRO PRO` and
/// `Credits (12.50 of 1000 covered in plan), 1.3%`.
pub fn kiro(report: &str) -> Option<(String, Quota)> {
    let head = report.lines().find(|l| l.contains("resets on "))?;
    let (reset, plan) = head.split_once("resets on ")?.1.split_once('|')?;
    let credits = report.lines().find(|l| l.contains("covered in plan"))?;
    let used = credits.rsplit_once(',')?.1.trim().strip_suffix('%')?;
    let window = Window {
        id: "monthly".into(),
        group: None,
        used_percent: used.parse().ok()?,
        resets_at: epoch(&format!("{}T00:00:00Z", reset.trim())),
    };
    let quota = Quota {
        windows: vec![window],
        // Paid plans may hold add-on credits; the report does not say.
        credits_possible: true,
        observed_at: crate::now(),
        source: "kiro-cli /usage".into(),
    };
    Some((plan.trim().to_lowercase(), quota))
}

fn epoch(text: &str) -> Option<i64> {
    time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_reports_credits_and_a_refused_plan_as_full() {
        let row = json!({"ordinaryUsageAllowed": false, "rateLimits": {
            "primary": {"usedPercent": 85, "windowDurationMins": 10080, "resetsAt": 4102444800i64},
            "secondary": null, "credits": {"hasCredits": true, "unlimited": false}}});
        let quota = codex(&row).unwrap();
        assert!(quota.credits_possible);
        assert_eq!(quota.windows[0].id, "weekly");
        assert_eq!(
            quota.fullest(None, crate::now()).unwrap().used_percent,
            100.0
        );
    }

    #[test]
    fn agy_windows_apply_to_their_model_group_only() {
        let bucket = |id: &str, left: f64| {
            json!({"id": id, "remaining_fraction": left,
            "reset_time": "2099-12-20T11:03:35Z"})
        };
        let row = json!({"command": {"data": {"groups": [
            {"buckets": [bucket("gemini-weekly", 0.0), bucket("gemini-5h", 1.0)]},
            {"buckets": [bucket("3p-weekly", 0.9)]}]}}});
        let quota = agy(&row).unwrap();
        let used = |g| {
            quota
                .fullest(Some(g), crate::now())
                .unwrap()
                .used_percent
                .round()
        };
        assert_eq!((used("gemini"), used("3p")), (100.0, 10.0));
        assert!(quota.credits_possible);
    }

    #[test]
    fn claude_usage_keeps_a_model_limit_apart_and_credits_visible() {
        let row = |extra: Value| {
            json!({"rate_limits": {"extra_usage": extra, "limits": [
                {"kind": "weekly_all", "percent": 61, "percent_precise": 60.2,
                 "resets_at": "2099-01-01T00:00:00+00:00", "scope": null},
                {"kind": "weekly_scoped", "percent": 100, "resets_at": "2099-01-01T00:00:00+00:00",
                 "scope": {"model": {"display_name": "Fable"}}}]}})
        };
        let off =
            claude_usage(&row(json!({"is_enabled": false, "credits_can_pay": "no"}))).unwrap();
        let used = |g| off.fullest(Some(g), crate::now()).unwrap().used_percent;
        assert_eq!((used("plan"), used("fable")), (60.2, 100.0));
        assert_eq!(off.windows[1].id, "fable-weekly");
        assert!(!off.credits_possible);
        assert!(
            claude_usage(&row(json!({"is_enabled": true})))
                .unwrap()
                .credits_possible
        );
        assert!(claude_usage(&row(Value::Null)).unwrap().credits_possible);
        assert!(claude_usage(&json!({"rate_limits": null})).is_none());
    }

    #[test]
    fn kiro_usage_text_gives_plan_and_credits() {
        let text = "Estimated Usage | resets on 2099-01-01 | KIRO STUDENT\n\
                    Credits (125.00 of 1000 covered in plan), 12.5%\nManage your plan";
        let (plan, quota) = kiro(text).unwrap();
        assert_eq!(plan, "kiro student");
        assert_eq!(quota.windows[0].used_percent, 12.5);
        assert_eq!(quota.windows[0].resets_at, Some(4070908800));
        assert!(kiro("Usage is managed by your administrator").is_none());
    }

    #[test]
    fn claude_rejection_fills_its_window_and_a_past_reset_is_ignored() {
        let row = json!({"status": "rejected", "rateLimitType": "five_hour", "resetsAt": 100,
            "overageStatus": "rejected"});
        let quota = claude(&row).unwrap();
        assert!(!quota.credits_possible);
        assert_eq!(quota.fullest(None, 99).unwrap().used_percent, 100.0);
        assert!(quota.fullest(None, 101).is_none());
        let mut quota = quota;
        quota.windows[0].resets_at = None;
        let seen = quota.observed_at;
        assert!(quota.fullest(None, seen + 60).is_some());
        assert!(quota.fullest(None, seen + 3601).is_none());
    }
}
