//! Attempt lifecycle states shared by the attempt ledger writer and its projections.

pub fn state(value: &str) -> bool {
    matches!(
        value,
        "queued"
            | "starting"
            | "working"
            | "waiting_input"
            | "waiting_approval"
            | "verifying"
            | "review"
            | "blocked"
            | "done"
            | "failed"
            | "cancelled"
            | "timed_out"
            | "abandoned"
    )
}
pub fn terminal(value: &str) -> bool {
    matches!(
        value,
        "done" | "failed" | "cancelled" | "timed_out" | "abandoned"
    )
}
pub fn transition(old: &str, new: &str) -> bool {
    match old {
        "queued" => matches!(
            new,
            "starting" | "blocked" | "failed" | "timed_out" | "cancelled"
        ),
        "starting" => matches!(
            new,
            "working" | "blocked" | "failed" | "timed_out" | "cancelled"
        ),
        "working" => matches!(
            new,
            "waiting_input"
                | "waiting_approval"
                | "verifying"
                | "review"
                | "blocked"
                | "failed"
                | "timed_out"
                | "cancelled"
        ),
        "waiting_input" | "waiting_approval" => matches!(
            new,
            "working" | "blocked" | "failed" | "timed_out" | "cancelled"
        ),
        "verifying" => matches!(
            new,
            "review" | "working" | "blocked" | "failed" | "timed_out" | "cancelled"
        ),
        "review" => matches!(new, "done" | "working" | "blocked" | "failed" | "cancelled"),
        "blocked" => matches!(
            new,
            "working" | "failed" | "timed_out" | "cancelled" | "abandoned"
        ),
        _ => false,
    }
}
