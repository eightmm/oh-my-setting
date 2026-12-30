//! What OMS can do with each provider through its adapter, which is less than
//! what a CLI advertises: only what the adapter starts, enforces or parses.
//! Routing and steering decide by `Write`, `SessionResume`, `LiveSteering` and
//! `QueuedFollowup`; the other rows are informational.
use super::Kind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ReadOnly,
    Write,
    Streaming,
    StructuredOutput,
    SessionResume,
    SessionFork,
    /// An instruction that the running turn reads.
    LiveSteering,
    /// A follow-up that continues the session once the run has ended.
    QueuedFollowup,
    /// Ending a turn while the session stays usable.
    Interrupt,
    Cancellation,
    UsageReporting,
    ModelDiscovery,
    EffortSelection,
    ApprovalEvents,
    Sandbox,
    /// A worker process that outlives one turn.
    PersistentSession,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    /// The adapter does it.
    Supported,
    /// OMS does not do it with this provider, whatever its CLI offers.
    Unsupported,
    /// The adapter does it through an interface that its CLI calls experimental.
    Experimental,
    /// Whether it works is not known.
    Unknown,
    /// The adapter does it, but not here: the CLI or its login is missing, or a
    /// requirement on this machine is not met.
    Unavailable,
    /// Supported, and seen working in a run of the installed version.
    Verified,
}

impl Support {
    pub fn usable(self) -> bool {
        matches!(self, Self::Supported | Self::Experimental | Self::Verified)
    }
}

/// Every capability with its level; unknown when absent from a reading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(BTreeMap<Capability, Support>);

use Capability::*;
use Support::{Supported as S, Unsupported as N};

/// Each with the name it serializes to, and the adapters as they are: one column per provider, in the order of `Kind::ALL`.
const TABLE: [(Capability, &str, [Support; 5]); 16] = [
    //                  codex claude agy kiro pi
    (ReadOnly, "read_only", [S, S, S, S, S]),
    // A trusted Kiro write tool also writes outside the workspace. Pi's writes
    // need the boundary OMS makes, which its probe checks.
    (Write, "write", [S, S, S, N, S]),
    (Streaming, "streaming", [S, S, S, S, S]),
    (StructuredOutput, "structured_output", [N, N, N, N, N]),
    // Pi runs without a session.
    (SessionResume, "session_resume", [S, S, S, S, N]),
    (SessionFork, "session_fork", [N, N, N, N, N]),
    // The others read one task; see docs/providers.md.
    (LiveSteering, "live_steering", [N, S, N, N, S]),
    (QueuedFollowup, "queued_followup", [S, S, S, S, N]),
    (Interrupt, "interrupt", [N, N, N, N, N]),
    (Cancellation, "cancellation", [S, S, S, S, S]),
    (UsageReporting, "usage_reporting", [S, S, S, S, S]),
    (ModelDiscovery, "model_discovery", [S, S, S, S, S]),
    // Kiro's catalog names no effort levels.
    (EffortSelection, "effort_selection", [S, S, S, N, S]),
    // Every worker runs without approval prompts.
    (ApprovalEvents, "approval_events", [N, N, N, N, N]),
    (Sandbox, "sandbox", [S, S, S, N, S]),
    (PersistentSession, "persistent_session", [N, N, N, N, N]),
];

impl Capabilities {
    pub fn of(kind: Kind) -> Self {
        let at = Kind::ALL.iter().position(|k| *k == kind).expect("listed");
        Self(TABLE.iter().map(|(c, _, row)| (*c, row[at])).collect())
    }
    pub fn get(&self, capability: Capability) -> Support {
        self.0.get(&capability).copied().unwrap_or(Support::Unknown)
    }
    pub fn usable(&self, capability: Capability) -> bool {
        self.get(capability).usable()
    }
    pub fn set(&mut self, capability: Capability, support: Support) {
        self.0.insert(capability, support);
    }
    /// The CLI or its login is missing: nothing it could do works here.
    pub fn unavailable(&mut self) {
        for support in self.0.values_mut().filter(|s| s.usable()) {
            *support = Support::Unavailable;
        }
    }
    /// Raises what `seen` names to verified: what a run showed on this version.
    pub fn verify(&mut self, seen: impl Fn(Capability) -> bool) {
        for (capability, support) in &mut self.0 {
            if *support == Support::Supported && seen(*capability) {
                *support = Support::Verified;
            }
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = (Capability, Support)> + '_ {
        self.0.iter().map(|(c, s)| (*c, *s))
    }
}

impl Capability {
    pub fn id(self) -> &'static str {
        let row = TABLE.iter().find(|(c, ..)| *c == self);
        row.expect("every capability is in the table").1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_every_capability_once_and_ids_match_serde() {
        for (capability, id, _) in TABLE {
            assert_eq!(serde_json::to_value(capability).unwrap(), id);
            assert_eq!(capability.id(), id);
        }
        let caps = Capabilities::of(Kind::Kiro);
        assert_eq!(caps.iter().count(), 16);
        assert_eq!(caps.get(Write), N);
    }

    #[test]
    fn only_a_supported_capability_becomes_verified_or_unavailable() {
        let mut caps = Capabilities::of(Kind::Codex);
        caps.set(LiveSteering, Support::Experimental);
        caps.verify(|_| true);
        assert_eq!(caps.get(Write), Support::Verified);
        assert_eq!(caps.get(LiveSteering), Support::Experimental);
        assert_eq!(caps.get(SessionFork), N);
        caps.unavailable();
        assert_eq!(caps.get(Write), Support::Unavailable);
        assert_eq!(caps.get(SessionFork), N);
        assert!(!caps.usable(Write));
    }
}
