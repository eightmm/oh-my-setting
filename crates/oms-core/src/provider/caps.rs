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

/// The adapters as they are: one column per provider, in the order of `Kind::ALL`.
const TABLE: [(Capability, [Support; 5]); 16] = [
    //                  codex claude agy kiro pi
    (ReadOnly, [S, S, S, S, S]),
    // A trusted Kiro write tool also writes outside the workspace. Pi's writes
    // need the boundary OMS makes, which its probe checks.
    (Write, [S, S, S, N, S]),
    (Streaming, [S, S, S, S, S]),
    (StructuredOutput, [N, N, N, N, N]),
    // Pi runs without a session.
    (SessionResume, [S, S, S, S, N]),
    (SessionFork, [N, N, N, N, N]),
    // The others read one task; see docs/providers.md.
    (LiveSteering, [N, S, N, N, N]),
    (QueuedFollowup, [S, S, S, S, N]),
    (Interrupt, [N, N, N, N, N]),
    (Cancellation, [S, S, S, S, S]),
    (UsageReporting, [S, S, S, S, S]),
    (ModelDiscovery, [S, S, S, S, S]),
    // Kiro's catalog names no effort levels.
    (EffortSelection, [S, S, S, N, S]),
    // Every worker runs without approval prompts.
    (ApprovalEvents, [N, N, N, N, N]),
    (Sandbox, [S, S, S, N, S]),
    (PersistentSession, [N, N, N, N, N]),
];

impl Capabilities {
    pub fn of(kind: Kind) -> Self {
        let at = Kind::ALL.iter().position(|k| *k == kind).expect("listed");
        Self(TABLE.iter().map(|(c, row)| (*c, row[at])).collect())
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
        let at = TABLE.iter().position(|(c, _)| *c == self);
        IDS[at.expect("every capability is in the table")]
    }
}

/// The names `Capability` serializes to, in table order.
const IDS: [&str; 16] = [
    "read_only",
    "write",
    "streaming",
    "structured_output",
    "session_resume",
    "session_fork",
    "live_steering",
    "queued_followup",
    "interrupt",
    "cancellation",
    "usage_reporting",
    "model_discovery",
    "effort_selection",
    "approval_events",
    "sandbox",
    "persistent_session",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_every_capability_once_and_ids_match_serde() {
        for (at, (capability, _)) in TABLE.iter().enumerate() {
            assert_eq!(serde_json::to_value(capability).unwrap(), IDS[at]);
            assert_eq!(capability.id(), IDS[at]);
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
