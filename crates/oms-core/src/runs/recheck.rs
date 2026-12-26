//! Recheck the ordered candidate patches on a new snapshot, never applying
//! them or promoting a custom command to the original integration check.
use super::{MAX_TASK, Manager};
use crate::{
    history::{History, Temp},
    store::plain_id,
    types::{Failure, Result, Verified},
    workspace::{self, Base},
};
use serde::Serialize;
use std::{collections::HashSet, path::Path};
use tokio::sync::watch;

#[derive(Serialize)]
pub struct Rechecked {
    pub ids: Vec<String>,
    /// Actual HEAD or named ref before the check.
    pub head: String,
    /// Snapshot with any local edits, then the candidate result.
    pub base_tree: String,
    pub result_tree: String,
    pub changed_base: Vec<String>,
    pub verified: Verified,
    /// A moving base invalidates the result for integration, even on exit 0.
    pub current: bool,
}

impl Manager {
    pub async fn recheck(
        &self,
        cwd: &Path,
        ids: Vec<String>,
        reference: Option<&str>,
        command: &str,
        stop: watch::Receiver<bool>,
    ) -> Result<Rechecked> {
        let unique = ids.iter().collect::<HashSet<_>>();
        if ids.is_empty()
            || ids.len() > 16
            || unique.len() != ids.len()
            || ids
                .iter()
                .any(|id| !plain_id(id) || !id.starts_with(['r', 'g']))
        {
            return Err(Failure::invalid(
                "give up to 16 distinct worker or group IDs",
            ));
        }
        if command.trim().is_empty() || command.len() > MAX_TASK {
            return Err(Failure::invalid("missing or oversized check command"));
        }
        let history = History::open(&self.store, cwd)
            .await
            .ok_or_else(|| Failure::invalid("a recheck needs the project's Git worktree"))?;
        let root = history.root();
        let dir = self.store.history();
        let index = Temp::new(&dir);
        let baseline = async || {
            if let Some(name) = reference {
                let commit = workspace::commit(root, name).await?;
                return Ok(Base {
                    head: commit.clone(),
                    commit,
                    ..Default::default()
                });
            }
            let (_, base) = Base::take(root, &index.0).await?;
            base.ensure_head(root).await?;
            if !base.skipped.is_empty() {
                return Err(Failure::invalid(
                    "incomplete workspace snapshot; give an explicit --base commit",
                ));
            }
            Ok(base)
        };
        let base = baseline().await?;
        let base_tree = workspace::tree(root, &base.commit).await?;
        let mut changed_base = Vec::new();
        let mut inputs = Vec::with_capacity(ids.len());
        for id in &ids {
            let owner = if id.starts_with('r') {
                let run = self.get(id)?;
                if run.status.is_live() || run.of.is_some() || run.patch_identity.is_none() {
                    return Err(Failure::invalid(format!(
                        "run {id} has no finished candidate patch with a recorded identity"
                    )));
                }
                run.root
            } else {
                let group = self.load_group(id)?;
                if group
                    .combined
                    .as_ref()
                    .and_then(|c| c.result_tree.as_ref())
                    .is_none()
                {
                    return Err(Failure::invalid(format!(
                        "group {id} has no combined tree identity"
                    )));
                }
                group.root
            };
            if owner.as_deref().map(Path::new) != Some(root) {
                return Err(Failure::invalid(format!(
                    "candidate {id} is from another worktree"
                )));
            }
            let step = self.step(&history, id).await?;
            if step.before != base_tree {
                changed_base.push(id.clone());
            }
            inputs.push(history.candidate(&step).await?);
        }
        let patches: Vec<_> = inputs.iter().map(|p| p.0.as_path()).collect();
        let output = Temp::new(&dir);
        let (stack, misfits) = base.stack(root, &patches, &index.0, &output.0).await?;
        for (id, why) in ids.iter().zip(misfits) {
            if let Some(why) = why {
                return Err(Failure::invalid(format!(
                    "patch conflict at {id}; no check started: {why}"
                )));
            }
        }
        let result_tree = workspace::tree(root, &stack.commit).await?;
        let at = Temp::new(&dir);
        let verified = self
            .check_stack(cwd, &at.0, &stack, command, stop, None)
            .await?;
        let current = baseline()
            .await
            .is_ok_and(|latest| latest.head == base.head && latest.commit == base.commit);
        Ok(Rechecked {
            ids,
            head: base.head,
            base_tree,
            result_tree,
            changed_base,
            verified,
            current,
        })
    }
}
