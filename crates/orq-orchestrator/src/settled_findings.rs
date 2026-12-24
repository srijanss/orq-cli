//! The features orq set back to pending for a reopened finding whose finding is no longer open: the
//! session left it as it is, so no fix completes the feature again and the run's delivery does.

use std::collections::{BTreeMap, HashSet};

use crate::ledger_events::record_ledger_features;
use crate::store::{RunRecord, RunStore, StoreError};

/// The event `orq_features` records when it sets a feature back to pending for a finding.
const REOPENED: &str = "ledger.finding_reopened";

/// What was settled while the worktree was still there to read.
const SETTLED: &str = "ledger.findings_settled";

/// Each feature `run_id`, or a run it was resumed from, set back to pending for a finding that the
/// review records in its worktree no longer have open, and no other run took since; once the
/// worktree is gone, as last recorded. The caller leaves out those a run started after that took.
/// What cannot be read is said and settles nothing.
pub fn settled_reopened_features(store: &RunStore, run_id: &str) -> Vec<String> {
    read_settled(store, run_id).unwrap_or_else(|why| {
        eprintln!("orq: {run_id}: cannot tell which reopened findings are settled: {why}");
        Vec::new()
    })
}

/// Records what is settled now, before `record`'s worktree goes. Best effort: a failure is said.
pub fn record_settled_findings(store: &RunStore, record: &RunRecord) {
    if !record.worktree.is_dir() {
        return;
    }
    let settled = settled_reopened_features(store, &record.run_id);
    // An empty record replaces an earlier one, whose finding may have been raised again since.
    let recorded_before = store
        .events(&record.run_id)
        .is_ok_and(|events| events.iter().any(|e| e.kind == SETTLED));
    if settled.is_empty() && !recorded_before {
        return;
    }
    if let Err(err) = record_ledger_features(store, record, SETTLED, &settled) {
        eprintln!(
            "orq: {}: cannot record its settled findings: {err:?}",
            record.run_id
        );
    }
}

fn features_of(payload: &serde_json::Value) -> Vec<String> {
    payload["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect()
}

fn read_settled(store: &RunStore, run_id: &str) -> Result<Vec<String>, String> {
    let text = |err: StoreError| format!("{err:?}");
    let record = store.load(run_id).map_err(text)?;
    let mut runs = crate::discard::resumed_from(store, run_id).map_err(text)?;
    // Oldest first, so each entry keeps the last run that reopened it.
    runs.reverse();
    runs.push(run_id.to_string());
    let mut reopened: BTreeMap<(String, String), String> = BTreeMap::new();
    // Completed by a delivery and not reopened since: not this run's to complete again.
    let mut completed: HashSet<String> = HashSet::new();
    for run in &runs {
        for event in store.events(run).map_err(text)? {
            if event.kind == "ledger.completed_by_run" {
                completed.extend(features_of(&event.payload));
            }
            if event.kind != REOPENED {
                continue;
            }
            let (Some(feature), Some(finding)) = (
                event.payload["feature"].as_str(),
                event.payload["finding"].as_str(),
            ) else {
                continue;
            };
            completed.remove(feature);
            reopened.insert((feature.to_string(), finding.to_string()), run.clone());
        }
    }
    if !record.worktree.is_dir() {
        let events = store.events(run_id).map_err(text)?;
        let last = events.iter().rev().find(|e| e.kind == SETTLED);
        let mut settled: Vec<String> = last.map_or_else(Vec::new, |e| features_of(&e.payload));
        settled.retain(|feature| !completed.contains(feature));
        return Ok(settled);
    }
    reopened.retain(|(feature, _), _| !completed.contains(feature));
    if reopened.is_empty() {
        return Ok(Vec::new());
    }
    let Some(open) = crate::review_escalation::open_finding_ids(&record.worktree)? else {
        return Ok(Vec::new());
    };
    let open: HashSet<&str> = open.iter().map(String::as_str).collect();
    let mut settled = Vec::new();
    for ((feature, finding), since) in reopened {
        if !open.contains(finding.as_str()) {
            settled.extend(crate::discard::features_no_later_run_took_since(
                store,
                run_id,
                &since,
                &[feature],
            )?);
        }
    }
    Ok(settled)
}
