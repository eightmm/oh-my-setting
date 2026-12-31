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

/// Codex's workspace spend control is reached: the admin's setting, apart from the plan's windows.
pub const SPEND_LIMIT: &str = "spend_limit";
/// Codex allows no plan usage now; only credits would run.
pub const ORDINARY_USAGE_OFF: &str = "ordinary_usage_off";
/// Codex sets a member's own spend cap (`individualLimit`) without saying how much is left.
pub const INDIVIDUAL_UNREAD: &str = "individual_unread";
/// A reported window with unreadable usage may be the binding one.
const UNREAD: &str = "window_unread";
/// Codex names a limit that is reached (`rateLimitReachedType`): `reached:` and its words.
pub const REACHED: &str = "reached:";
/// Claude says the plan is locked (`locked_reason`): `locked:` and its words.
pub const LOCKED: &str = "locked:";

impl Window {
    /// Why the provider refuses plan use, where this window is such a refusal and no
    /// share of a plan. None says when it ends.
    pub fn cause(&self) -> Option<String> {
        let id = self.id.as_str();
        if let Some(said) = id.strip_prefix(REACHED) {
            return Some(format!(
                "Codex reports {}; when that ends is unknown",
                words(said)
            ));
        }
        if let Some(said) = id.strip_prefix(LOCKED) {
            return Some(format!(
                "Claude reports the plan locked ({}); when that ends is unknown",
                words(said)
            ));
        }
        match id {
            UNREAD => Some("a plan limit was reported but its usage could not be read".into()),
            SPEND_LIMIT => Some(
                "Codex reports the workspace spend limit reached, which is the admin's setting; \
                 whether a run would still use what is left of the plan, or credits, is unknown, \
                 and so is when that ends"
                    .into(),
            ),
            INDIVIDUAL_UNREAD => Some(
                "a spend cap of this member is set but how much of it is left could not be read; \
                 when that changes is unknown"
                    .into(),
            ),
            ORDINARY_USAGE_OFF => Some(
                "plan usage is not allowed now and only credits would run; when that ends is unknown"
                    .into(),
            ),
            _ => None,
        }
    }
}

/// A provider's word, bounded and plain: `workspace_member_credits_depleted` is
/// "workspace member credits depleted".
fn words(text: &str) -> String {
    let plain: String = text
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A refusal of the provider's own, beside the windows; it holds until a reading says otherwise.
fn refusal(prefix: &str, said: &str, group: Option<&str>) -> Window {
    Window {
        id: format!("{prefix}{}", words(said).replace(' ', "_")),
        group: group.map(Into::into),
        used_percent: 100.0,
        resets_at: None,
    }
}

/// Whether the account pays for use beyond its plan, as far as its provider says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overage {
    Disabled,
    Enabled,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    pub windows: Vec<Window>,
    pub overage: Overage,
    pub observed_at: i64,
    pub source: String,
    /// Kept from an earlier reading for one that failed; see `runs::KEPT`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// Without a reset time, a measured percentage is good for at most an hour.
pub(crate) fn until(observed_at: i64, resets_at: Option<i64>) -> i64 {
    resets_at.unwrap_or_else(|| observed_at.saturating_add(3600))
}

impl Quota {
    /// Active windows that apply to `group` and have not reset since they were
    /// observed. A window past its reset time says nothing about now, and one
    /// without a reset time counts for an hour; a refusal (`Window::cause`)
    /// holds until the next reading.
    pub(crate) fn active(&self, group: Option<&str>, now: i64) -> impl Iterator<Item = &Window> {
        self.windows
            .iter()
            .filter(move |w| w.group.is_none() || group.is_none() || w.group.as_deref() == group)
            .filter(move |w| w.cause().is_some() || until(self.observed_at, w.resets_at) > now)
    }

    /// The most used window that applies to `group` and has not reset since it
    /// was observed.
    pub fn fullest(&self, group: Option<&str>, now: i64) -> Option<&Window> {
        self.active(group, now)
            .max_by(|a, b| a.used_percent.total_cmp(&b.used_percent))
    }
}

/// `account/rateLimits/read` of the Codex app server.
pub fn codex(result: &Value) -> Option<Quota> {
    let limits = result.get("rateLimits")?;
    let rows = |limits: &Value, group: Option<&str>| -> Vec<Window> {
        let window = |key: &str| {
            let row = limits.get(key).filter(|v| !v.is_null())?;
            let Some(used_percent) = row["usedPercent"].as_f64().filter(|u| *u >= 0.0) else {
                return Some(refusal(UNREAD, "", group));
            };
            let minutes = row.get("windowDurationMins").and_then(Value::as_i64);
            let span = match minutes {
                Some(10080) => "weekly".into(),
                Some(m) if m % 60 == 0 => format!("{}h", m / 60),
                _ => key.into(),
            };
            Some(Window {
                id: group.map_or(span.clone(), |g| format!("{g}-{span}")),
                group: group.map(Into::into),
                used_percent,
                resets_at: row.get("resetsAt").and_then(Value::as_i64),
            })
        };
        let mut found: Vec<_> = ["primary", "secondary"]
            .into_iter()
            .filter_map(window)
            .collect();
        // A member's own spend cap in a workspace, given as the share left.
        let cap = limits
            .get("individualLimit")
            .filter(|c| !c["limit"].is_null() && c["limit"] != "unlimited");
        if let Some(cap) = cap {
            let left = cap["remainingPercent"].as_f64().filter(|n| *n <= 100.0);
            found.push(match left {
                Some(left) => Window {
                    id: group.map_or("individual".into(), |g| format!("{g}-individual")),
                    group: group.map(Into::into),
                    used_percent: (100.0 - left).clamp(0.0, 100.0),
                    resets_at: cap.get("resetsAt").and_then(Value::as_i64),
                },
                // A cap of unknown use may be spent.
                None => refusal(INDIVIDUAL_UNREAD, "", group),
            });
        }
        if let Some(said) = limits.get("rateLimitReachedType").and_then(Value::as_str) {
            found.push(refusal(REACHED, said, group));
        }
        found
    };
    let mut windows = rows(limits, None);
    // Limits of single models come beside the plan's own.
    let others = result.get("rateLimitsByLimitId").and_then(Value::as_object);
    for (id, row) in others.into_iter().flatten() {
        if limits.get("limitId").and_then(Value::as_str) != Some(id) {
            let model = row.get("normalModelSlug").and_then(Value::as_str);
            windows.extend(rows(row, Some(model.unwrap_or(id))));
        }
    }
    // The server can refuse plan usage before a percentage reaches 100. Whether a run
    // would then go to the workspace's credits or be refused is unknown, so it is refused.
    if limits["spendControlReached"] == true {
        windows.push(refusal(SPEND_LIMIT, "", None));
    }
    if result["ordinaryUsageAllowed"] == false {
        windows.push(refusal(ORDINARY_USAGE_OFF, "", None));
    }
    let credit = |key: &str| limits.get("credits")?.get(key)?.as_bool();
    let overage = match (credit("hasCredits"), credit("unlimited")) {
        (Some(true), _) | (_, Some(true)) => Overage::Enabled,
        (Some(false), _) => Overage::Disabled,
        _ => Overage::Unknown,
    };
    reading(windows, overage, "codex app-server")
}

/// Windows as just read; none is no reading.
fn reading(windows: Vec<Window>, overage: Overage, source: &str) -> Option<Quota> {
    (!windows.is_empty()).then(|| Quota {
        windows,
        overage,
        observed_at: crate::now(),
        source: source.into(),
        kept: false,
    })
}

/// `agy usage --json`, which says nothing about credits.
pub fn agy(usage: &Value) -> Option<Quota> {
    let groups = usage.pointer("/command/data/groups")?.as_array()?;
    // A discarded bucket could be the binding limit. Never certify a plan
    // from the remaining windows of a malformed reading.
    let mut windows = Vec::new();
    for group in groups {
        for bucket in group.get("buckets")?.as_array()? {
            let id = bucket.get("id")?.as_str()?.trim();
            let left = bucket.get("remaining_fraction")?.as_f64()?;
            if id.is_empty() || !(0.0..=1.0).contains(&left) {
                return None;
            }
            windows.push(Window {
                id: id.into(),
                group: id.rsplit_once('-').map(|(group, _)| group.to_string()),
                used_percent: 100.0 * (1.0 - left),
                resets_at: bucket
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(epoch),
            });
        }
    }
    reading(windows, Overage::Unknown, "agy usage")
}

/// Which quota group (the prefix of its bucket ids) each model name belongs to,
/// as `agy usage --json` lists them: "Models within this group: A, B".
pub fn agy_groups(usage: &Value) -> Vec<(String, Vec<String>)> {
    let Some(groups) = usage
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    groups
        .iter()
        .filter_map(|g| {
            let bucket = g.pointer("/buckets/0/id")?.as_str()?;
            let (group, _) = bucket.rsplit_once('-')?;
            let list = g.get("description")?.as_str()?.split_once(": ")?.1;
            Some((
                group.to_string(),
                list.split(", ").map(str::to_string).collect(),
            ))
        })
        .collect()
}

/// The `get_usage` reply of Claude Code.
pub fn claude_usage(reply: &Value) -> Option<Quota> {
    let limits = reply.get("rate_limits")?;
    let extra = |key: &str| limits.pointer(&format!("/extra_usage/{key}"));
    let overage = match (
        extra("is_enabled").and_then(Value::as_bool),
        extra("credits_can_pay").and_then(Value::as_str),
        extra("spend_limit_reached").and_then(Value::as_bool),
    ) {
        // Extra usage that has reached its own spend limit pays for nothing more.
        (_, _, Some(true)) | (Some(false), Some("no"), _) => Overage::Disabled,
        (Some(true), _, _) => Overage::Enabled,
        _ => Overage::Unknown,
    };
    let mut windows: Vec<_> = limits
        .get("limits")?
        .as_array()?
        .iter()
        // A model's limit that does not apply now, where nothing could pay beyond it.
        .filter(|row| row["is_active"] != false || overage != Overage::Disabled)
        .map(|row| {
            let name = row.pointer("/scope/model/display_name");
            let group = name.and_then(Value::as_str).map(str::to_lowercase);
            let percent = row.get("percent_precise").unwrap_or(&row["percent"]);
            let (Some(kind), Some(used_percent)) =
                (row["kind"].as_str(), percent.as_f64().filter(|u| *u >= 0.0))
            else {
                return refusal(UNREAD, "", group.as_deref());
            };
            let span = match kind {
                "session" => "5h",
                kind if kind.starts_with("weekly") => "weekly",
                other => other,
            };
            Window {
                id: group
                    .as_ref()
                    .map_or(span.into(), |g| format!("{g}-{span}")),
                group,
                used_percent,
                resets_at: row.get("resets_at").and_then(Value::as_str).and_then(epoch),
            }
        })
        .collect();
    let listed = limits.get("limits").and_then(Value::as_array);
    let rows = limits.as_object().into_iter().flatten().map(|(_, row)| row);
    let locked = rows
        .chain(listed.into_iter().flatten())
        .filter_map(|row| row.get("locked_reason"))
        .find(|why| !why.is_null());
    // Any reason locks it; one that is no text says nothing more.
    windows
        .extend(locked.map(|said| refusal(LOCKED, said.as_str().unwrap_or("unspecified"), None)));
    reading(windows, overage, "claude get_usage")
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
        used_percent: used
            .parse()
            .ok()
            .filter(|n: &f64| n.is_finite() && *n >= 0.0)?,
        resets_at: epoch(&format!("{}T00:00:00Z", reset.trim())),
    };
    // Paid plans may hold add-on credits; the report does not say.
    let quota = reading(vec![window], Overage::Unknown, "kiro-cli /usage")?;
    Some((plan.trim().to_lowercase(), quota))
}

/// Seconds since the epoch of an RFC 3339 time.
pub(crate) fn epoch(text: &str) -> Option<i64> {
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
        let mut row = json!({"ordinaryUsageAllowed": false, "rateLimits": {
            "primary": {"usedPercent": 85, "windowDurationMins": 10080, "resetsAt": 4102444800i64},
            "secondary": null, "credits": {"hasCredits": true, "unlimited": false}}});
        let quota = codex(&row).unwrap();
        assert_eq!(quota.overage, Overage::Enabled);
        assert_eq!(quota.windows[0].id, "weekly");
        let full = quota.fullest(None, crate::now()).unwrap();
        assert_eq!(
            (full.id.as_str(), full.used_percent),
            (ORDINARY_USAGE_OFF, 100.0)
        );
        assert!(full.cause().unwrap().contains("only credits would run"));
        // Real replies of codex 0.178, ids left out. A workspace's spend control, as an Edu
        // account reported it: its plan windows are nearly unused, and the refusal
        // borrows no reset of theirs.
        let reply = |primary: Value, secondary: Value, credits: Value, spent: bool, plan: &str| {
            let limits = json!({"limitId": "codex", "limitName": null, "normalModelSlug": null,
                "primary": primary, "secondary": secondary, "credits": credits,
                "individualLimit": null, "spendControlReached": spent, "planType": plan,
                "rateLimitReachedType": null});
            json!({"ordinaryUsageAllowed": true, "rateLimits": limits,
                "rateLimitsByLimitId": {"codex": limits},
                "rateLimitResetCredits": {"availableCount": 0, "credits": []}, "rateLimitUpsell": null})
        };
        let window = |used: u32, minutes: u32| json!({"usedPercent": used, "windowDurationMins": minutes, "resetsAt": 4102444800i64});
        let pro = reply(
            window(92, 10080),
            Value::Null,
            json!({"hasCredits": true, "unlimited": false, "balance": "0"}),
            false,
            "pro",
        );
        let quota = codex(&pro).unwrap();
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.fullest(None, crate::now()).unwrap().id, "weekly");
        assert_eq!(quota.overage, Overage::Enabled);
        let edu = reply(
            window(0, 300),
            window(20, 10080),
            json!({"hasCredits": true, "unlimited": false, "balance": null}),
            true,
            "edu",
        );
        let quota = codex(&edu).unwrap();
        let ids: Vec<_> = quota.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["5h", "weekly", SPEND_LIMIT]);
        let full = quota.fullest(None, crate::now()).unwrap();
        assert_eq!((full.id.as_str(), full.resets_at), (SPEND_LIMIT, None));
        assert!(full.cause().unwrap().contains("is unknown"));
        // Unlike a window that just lacks a reset time, it outlasts the hour.
        assert!(
            quota
                .fullest(None, quota.observed_at + 7200)
                .is_some_and(|w| w.cause().is_some())
        );
        // Constructed from the app server's schema (`generate-ts`), not seen in a reply: a
        // member's own cap, given as the share left, and a limit Codex names as reached.
        let mut capped = pro.clone();
        capped["rateLimits"]["individualLimit"] = json!({"unit": "credits", "limit": "100",
            "used": "40", "remainingPercent": 60, "resetsAt": 4102444800i64});
        capped["rateLimits"]["rateLimitReachedType"] =
            json!("workspace_member_usage_limit_reached");
        let quota = codex(&capped).unwrap();
        let ids: Vec<_> = quota
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w.used_percent))
            .collect();
        let reached = "reached:workspace_member_usage_limit_reached";
        assert_eq!(
            ids,
            [("weekly", 92.0), ("individual", 40.0), (reached, 100.0)]
        );
        let full = quota.fullest(None, crate::now()).unwrap().cause().unwrap();
        assert!(
            full.starts_with("Codex reports workspace member usage limit reached;"),
            "{full}"
        );
        capped["rateLimits"]["individualLimit"]["limit"] = json!("unlimited");
        capped["rateLimits"]["rateLimitReachedType"] =
            json!("<b>odd\nvalue</b> that goes on and on and on and on and on and on");
        let quota = codex(&capped).unwrap();
        let ids: Vec<_> = quota.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "weekly",
                "reached:b_odd_value_b_that_goes_on_and_on_and_on_and_on_and_on_and_on"
            ]
        );
        // A cap whose share left is missing may be spent; one out of range is bounded.
        capped["rateLimits"]["rateLimitReachedType"] = Value::Null;
        capped["rateLimits"]["individualLimit"] = json!({"limit": "100", "remainingPercent": -20});
        assert_eq!(codex(&capped).unwrap().windows[1].used_percent, 100.0);
        capped["rateLimits"]["individualLimit"] = json!({"limit": "100", "remainingPercent": "x"});
        let quota = codex(&capped).unwrap();
        assert_eq!(quota.windows[1].id, INDIVIDUAL_UNREAD);
        assert!(quota.windows[1].cause().is_some());
        row["rateLimits"]["credits"]["hasCredits"] = json!(false);
        assert_eq!(codex(&row).unwrap().overage, Overage::Disabled);
        row["rateLimits"]["credits"] = Value::Null;
        assert_eq!(codex(&row).unwrap().overage, Overage::Unknown);
    }

    #[test]
    fn a_codex_limit_of_one_model_does_not_count_for_others() {
        let limit = |id: &str, model: Value, used: u32| {
            json!({"limitId": id, "normalModelSlug": model,
                "primary": {"usedPercent": used, "windowDurationMins": 300, "resetsAt": 4102444800i64}})
        };
        let plan = limit("codex", Value::Null, 20);
        let row = json!({"ordinaryUsageAllowed": null, "rateLimits": plan,
            "rateLimitsByLimitId": {"codex": plan, "x": limit("x", json!("gpt-9-astra"), 100)}});
        let quota = codex(&row).unwrap();
        let used = |g| quota.fullest(Some(g), crate::now()).unwrap().used_percent;
        assert_eq!((used("gpt-9-astra"), used("gpt-9-sol")), (100.0, 20.0));
        assert_eq!(quota.windows.len(), 2);
    }

    #[test]
    fn an_unread_window_cannot_grant_the_other_windows_headroom() {
        for bad in [json!(null), json!("?"), json!(-1)] {
            let q = codex(&json!({"rateLimits": {
                "primary": {"usedPercent": 10}, "secondary": {"usedPercent": bad}
            }}))
            .unwrap();
            assert_eq!(q.fullest(None, crate::now()).unwrap().id, UNREAD);
            let q = claude_usage(&json!({"rate_limits": {"limits": [
                {"kind":"weekly", "percent":10}, {"kind":"session", "percent":bad,
                 "scope":{"model":{"display_name":"Small"}}}
            ]}}))
            .unwrap();
            assert_eq!(q.fullest(Some("small"), crate::now()).unwrap().id, UNREAD);
            assert_eq!(
                q.fullest(Some("other"), crate::now()).unwrap().used_percent,
                10.0
            );
        }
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
        assert_eq!(quota.overage, Overage::Unknown);
        // Never infer a healthy allowance from just the surviving bucket.
        for bad in [json!(1.2), json!(-0.1), json!(null)] {
            let mut partial = row.clone();
            partial["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = bad;
            assert!(agy(&partial).is_none());
        }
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
        assert_eq!(off.overage, Overage::Disabled);
        let overage = |extra| claude_usage(&row(extra)).unwrap().overage;
        assert_eq!(overage(json!({"is_enabled": true})), Overage::Enabled);
        assert_eq!(overage(json!({"is_enabled": false})), Overage::Unknown);
        assert_eq!(overage(Value::Null), Overage::Unknown);
        assert!(claude_usage(&json!({"rate_limits": null})).is_none());
        // As claude 2.1 sends it: a model's limit marked inactive does not count. A locked
        // plan (constructed; no reply has shown one) is a refusal with its reason.
        let mut real = row(json!({"is_enabled": false, "credits_can_pay": "no"}));
        real["rate_limits"]["limits"][1]["is_active"] = json!(false);
        real["rate_limits"]["seven_day"] = json!({"utilization": 61, "locked_reason": null});
        let quota = claude_usage(&real).unwrap();
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(
            quota.fullest(Some("fable"), crate::now()).unwrap().id,
            "weekly"
        );
        // Where extra usage could pay beyond it, an inactive limit still counts.
        let mut paying = real.clone();
        paying["rate_limits"]["extra_usage"] = json!({"is_enabled": true});
        assert_eq!(claude_usage(&paying).unwrap().windows.len(), 2);
        // Extra usage at its own spend limit pays for nothing more.
        paying["rate_limits"]["extra_usage"]["spend_limit_reached"] = json!(true);
        let quota = claude_usage(&paying).unwrap();
        assert_eq!((quota.overage, quota.windows.len()), (Overage::Disabled, 1));
        real["rate_limits"]["seven_day"]["locked_reason"] = json!("payment_failed");
        let quota = claude_usage(&real).unwrap();
        let full = quota.fullest(None, crate::now()).unwrap();
        assert_eq!(full.id, "locked:payment_failed");
        assert!(
            full.cause()
                .unwrap()
                .contains("plan locked (payment failed)")
        );
        // In a row of `limits` as well, and a reason that is no text still locks it.
        real["rate_limits"]["seven_day"]["locked_reason"] = Value::Null;
        real["rate_limits"]["limits"][0]["locked_reason"] = json!(true);
        let quota = claude_usage(&real).unwrap();
        let full = quota.fullest(None, crate::now()).unwrap();
        assert_eq!(full.id, "locked:unspecified");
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
        assert!(kiro(&text.replace("12.5%", "NaN%")).is_none());
    }

    #[test]
    fn a_window_past_its_reset_says_nothing() {
        let row = json!({"rateLimits": {"primary": {"usedPercent": 100, "resetsAt": 100}}});
        let mut quota = codex(&row).unwrap();
        assert_eq!(quota.fullest(None, 99).unwrap().used_percent, 100.0);
        assert!(quota.fullest(None, 101).is_none());
        quota.windows[0].resets_at = None;
        let seen = quota.observed_at;
        assert!(quota.fullest(None, seen + 60).is_some());
        assert!(quota.fullest(None, seen + 3601).is_none());
    }
}
