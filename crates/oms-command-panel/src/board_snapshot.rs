//! A Board refresh classifies its final display projection exactly once.
use crate::{attention, render};
use oms_panel_core::Value;
use std::collections::BTreeMap;

pub(crate) struct BoardSnapshot {
    pub calls: Vec<Value>,
    pub attention: attention::Snapshot,
}

impl BoardSnapshot {
    pub(crate) fn build(report: &Value, read: &BTreeMap<String, String>) -> Self {
        // Keep the validated worker inventory for Plan-held evidence even when
        // display projection replaces or hides an operation's lifecycle rows.
        let workers = render::calls(report);
        let mut calls = workers.clone();
        render::apply_board_projection(report, &mut calls);
        attention::prepare_calls(report, &mut calls);
        let attention = attention::Snapshot::build(report, &calls, &workers, read);
        Self { calls, attention }
    }
}
