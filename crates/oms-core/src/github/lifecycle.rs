//! A long-lived PR watch is deliberately separate from a check of one commit.
//! The implementer sees the work to address. The independent reviewer only
//! sees the exact revision to review, never another reviewer's conclusions.
use super::{Checks, Discussion, Here, Hosted, begin_watch, changed, feedback, incomplete, over};
use crate::{store::Store, types::Result};

pub enum Update {
    /// Refresh at the new head before saying anything about its checks.
    Moved,
    Ended,
    Paused(u64),
    Reopened(u64),
    Reassigned(u64),
    Review,
    Owner {
        checks_changed: bool,
        remarks: Discussion,
    },
    Unchanged,
}

pub struct Following {
    here: Here,
    reviewer: bool,
    issue: Option<super::issue::Link>,
    last: Option<(String, Checks)>,
    review: Option<(Option<String>, usize)>,
}

impl Following {
    pub fn open(
        store: &Store,
        here: &Here,
        reviewer: bool,
        number: Option<u64>,
        me: Option<&str>,
    ) -> Result<Self> {
        let mut here = here.clone();
        here.issue = number;
        let issue = number
            .map(|n| super::issue::Link::claim(store, &here, n, me))
            .transpose()?;
        Ok(Self {
            here,
            reviewer,
            issue,
            last: None,
            review: None,
        })
    }

    pub fn here(&self) -> &Here {
        &self.here
    }

    pub async fn update(&mut self, store: &Store, seen: &Hosted) -> Result<Update> {
        let pull = seen
            .pull
            .as_ref()
            .ok_or_else(|| incomplete("missing pull request"))?;
        if self.here.number != Some(pull.number) || seen.commit != self.here.commit {
            return Err(incomplete("unexpected commit or pull request"));
        }
        if over(pull) {
            return Ok(Update::Ended);
        }
        if let Some(link) = &mut self.issue {
            let issue = seen
                .issue
                .as_ref()
                .ok_or_else(|| incomplete("missing linked issue"))?;
            if let Some(event) = link.observe(store, &self.here, pull, issue)? {
                self.last = None;
                return Ok(event);
            }
        }
        if !pull.here {
            if !super::sha(&pull.commit) {
                return Err(incomplete("invalid pull request head"));
            }
            self.here.commit.clone_from(&pull.commit);
            self.last = None;
            return Ok(Update::Moved);
        }
        if !super::sha(&pull.base_commit) {
            return Err(incomplete("invalid base commit"));
        }
        let first = self
            .last
            .as_ref()
            .is_none_or(|(base, _)| *base != pull.base_commit);
        let checks_changed = first
            || self
                .last
                .as_ref()
                .is_some_and(|(_, checks)| *checks != seen.checks);
        if checks_changed {
            self.last = Some((pull.base_commit.clone(), seen.checks.clone()));
        }
        if self.reviewer {
            return Ok(if first {
                Update::Review
            } else {
                Update::Unchanged
            });
        }
        if first {
            begin_watch(store, &self.here, pull).await?;
        }
        let remarks = if changed(store, pull)? || first && pull.unresolved > 0 {
            feedback(&self.here, pull, Some(store)).await?
        } else {
            Discussion::default()
        };
        let state = (pull.review.clone(), pull.unresolved);
        let review_changed = first || self.review.as_ref() != Some(&state);
        self.review = Some(state);
        if !checks_changed && !review_changed && remarks.remarks.is_empty() {
            return Ok(Update::Unchanged);
        }
        Ok(Update::Owner {
            checks_changed,
            remarks,
        })
    }
}
