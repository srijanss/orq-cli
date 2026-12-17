//! Before the push: bring the run branch up to date with the target branch.
//! A conflict is never resolved or aborted here: the worktree stays mid-rebase
//! so the next step (or a person) can finish it.

use crate::implement::{next_event_id, now_rfc3339};
use crate::outcome::git_raw;
use crate::store::{Event, RunRecord, RunStore, StoreError};
use orq_core::project_settings::Delivery;

const STAGE: &str = "rebase";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebaseOutcome {
    /// The run branch now sits on this commit of the target branch.
    Rebased { target_sha: String },
    /// Rebasing is switched off for this run.
    Skipped,
    /// The rebase stopped on conflicts, recorded as `rebase.conflict`; the worktree is mid-rebase.
    Conflict { reason: String },
}

pub fn rebase_onto_target(
    store: &RunStore,
    run_id: &str,
    enabled: bool,
) -> Result<RebaseOutcome, StoreError> {
    let record = store.load(run_id)?;
    if !enabled {
        record_event(store, &record, "rebase.skipped", serde_json::json!({}))?;
        return Ok(RebaseOutcome::Skipped);
    }
    on_run_branch(&record)?;
    let (target_sha, source) = match record.delivery {
        Delivery::MergeLocal => (local_target(&record)?, "local"),
        Delivery::Review | Delivery::Push => (fetched_target(&record)?, "remote"),
    };
    rebase_record_onto(store, &record, target_sha, "before_gate", source)
}

/// The commit the local target branch is on now: a merge-local run lands there, not on the
/// remote's copy, which nothing pushes until a person does.
fn local_target(record: &RunRecord) -> Result<String, StoreError> {
    let local = git_raw(
        &record.worktree,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}^{{commit}}", record.target_branch),
        ],
    )?;
    if !local.success {
        return Err(StoreError::Corrupt(format!(
            "the local target branch {} does not exist",
            record.target_branch
        )));
    }
    Ok(local.stdout.trim().to_string())
}

/// The commit the remote's target branch is on, fetched into a ref of this run.
fn fetched_target(record: &RunRecord) -> Result<String, StoreError> {
    let worktree = record.worktree.as_path();
    // Fetch into a ref of this run instead of the FETCH_HEAD that every worktree
    // of the repository shares, so a concurrent fetch cannot swap the commit.
    let private_ref = private_ref_name(&record.run_id);
    let refspec = format!("+refs/heads/{}:{private_ref}", record.target_branch);
    let fetched = git_raw(
        worktree,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            &record.remote,
            &refspec,
        ],
    )?;
    if !fetched.success {
        return Err(StoreError::Corrupt(format!(
            "could not fetch {} from the remote: {}",
            record.target_branch,
            fetched.stderr.replace(&record.remote, "<remote>").trim()
        )));
    }
    let target_sha = git_raw(
        worktree,
        &[
            "rev-parse",
            "--verify",
            &format!("{private_ref}^{{commit}}"),
        ],
    )?;
    let _ = git_raw(worktree, &["update-ref", "-d", &private_ref])?;
    if !target_sha.success {
        return Err(StoreError::Corrupt(
            "the fetched target branch has no commit".to_string(),
        ));
    }
    Ok(target_sha.stdout.trim().to_string())
}

/// Rebase `run_id`'s branch onto `target_sha`, a commit the repository already has, without
/// fetching: a merge-local run whose local base branch moved is rebased onto where it is now.
pub fn rebase_onto_commit(
    store: &RunStore,
    run_id: &str,
    target_sha: &str,
) -> Result<RebaseOutcome, StoreError> {
    let record = store.load(run_id)?;
    // Only a full object id of a commit is taken: anything else, an option or a name, never
    // reaches `git rebase`.
    let full_id = matches!(target_sha.len(), 40 | 64)
        && target_sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !full_id
        || !git_raw(
            &record.worktree,
            &["cat-file", "-e", &format!("{target_sha}^{{commit}}")],
        )?
        .success
    {
        return Err(StoreError::Corrupt(format!(
            "{target_sha:?} is not the id of a commit to rebase onto"
        )));
    }
    on_run_branch(&record)?;
    rebase_record_onto(store, &record, target_sha.to_string(), "at_merge", "local")
}

/// Only ever rewrite the run's own branch: a switched or detached HEAD is left alone.
fn on_run_branch(record: &RunRecord) -> Result<(), StoreError> {
    let head = git_raw(&record.worktree, &["symbolic-ref", "-q", "HEAD"])?;
    if head.stdout.trim() != format!("refs/heads/{}", record.branch) {
        return Err(StoreError::Corrupt(format!(
            "the worktree is not on the run branch {}",
            record.branch
        )));
    }
    Ok(())
}

/// Rebase the run's branch onto `target_sha`: recorded when done. A conflict is recorded with its
/// files, the commit being replayed onto and `place` (`before_gate` or `at_merge`); it is not a
/// block yet, as a session may still resolve it. The rebase is a stage, started before `git rebase`
/// and completed with its outcome, so whatever judges the run by its last stage (a restart bounded
/// by `restart_max_wait`) sees it rebasing throughout; only a run going through its stages gets them
/// ([`crate::merge_local::goes_through_stages`]).
fn rebase_record_onto(
    store: &RunStore,
    record: &RunRecord,
    target_sha: String,
    place: &str,
    source: &str,
) -> Result<RebaseOutcome, StoreError> {
    let worktree = record.worktree.as_path();
    let staged = crate::merge_local::goes_through_stages(store, &record.run_id)?;
    let stage = |kind: &str, payload: serde_json::Value| {
        if staged {
            record_event(store, record, kind, payload)
        } else {
            Ok(())
        }
    };
    stage("stage.started", serde_json::json!({}))?;
    let rebased = git_raw(worktree, &["rebase", &target_sha])?;
    if rebased.success {
        record_event(
            store,
            record,
            "rebase.completed",
            serde_json::json!({ "target_sha": target_sha, "source": source }),
        )?;
        stage(
            "stage.completed",
            serde_json::json!({ "outcome": "rebased" }),
        )?;
        return Ok(RebaseOutcome::Rebased { target_sha });
    }
    let files = unmerged_files(worktree)?;
    if files.is_empty() {
        return Err(StoreError::Corrupt(format!(
            "git rebase failed: {}",
            rebased.stderr.trim()
        )));
    }
    let reason = format!(
        "the rebase onto {} stopped on a conflict",
        record.target_branch
    );
    record_event(
        store,
        record,
        "rebase.conflict",
        serde_json::json!({ "files": files, "onto": target_sha, "where": place, "source": source }),
    )?;
    stage(
        "stage.completed",
        serde_json::json!({ "outcome": "conflict" }),
    )?;
    Ok(RebaseOutcome::Conflict { reason })
}

/// The files with unmerged entries, named as they are: NUL-separated, so git neither quotes nor
/// escapes them, and not trimmed.
pub(crate) fn unmerged_files(worktree: &std::path::Path) -> Result<Vec<String>, StoreError> {
    let unmerged = git_raw(worktree, &["diff", "--name-only", "-z", "--diff-filter=U"])?;
    Ok(unmerged
        .stdout
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect())
}

/// The private ref of a run. Hex keeps any id the store accepts (`run..1`,
/// `run.lock`) a valid ref name; it is cut into path components of at most 64
/// characters so a long id stays under the filesystem's name limit. The final
/// `end` component cannot be a hex chunk, so no name is a directory of another.
pub fn private_ref_name(run_id: &str) -> String {
    let hex: Vec<u8> = run_id
        .bytes()
        .flat_map(|byte| format!("{byte:02x}").into_bytes())
        .collect();
    let mut name = String::from("refs/orq/rebase");
    for chunk in hex.chunks(64) {
        name.push('/');
        name.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    name.push_str("/end");
    name
}

pub(crate) fn record_event(
    store: &RunStore,
    record: &RunRecord,
    kind: &str,
    payload: serde_json::Value,
) -> Result<(), StoreError> {
    store.append_event(&Event {
        schema_version: 1,
        event_id: next_event_id(&record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: Some(STAGE.to_string()),
        attempt: 1,
        occurred_at: now_rfc3339(),
        payload,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let out = git_raw(dir, args).unwrap();
        assert!(out.success, "git {args:?}: {}", out.stderr);
        out.stdout.trim().to_string()
    }

    fn commit(dir: &Path, file: &str, content: &str) -> String {
        std::fs::write(dir.join(file), content).unwrap();
        git_ok(dir, &["add", "."]);
        git_ok(dir, &["commit", "-q", "-m", file]);
        git_ok(dir, &["rev-parse", "HEAD"])
    }

    /// A started run one commit ahead, in its own worktree, of where `main` was; `main` has since moved on
    /// with a commit of its own to `theirs.txt`, whose id is returned. The run's commit writes `file`: the
    /// same file conflicts.
    fn running(name: &str, file: &str) -> (RunStore, RunRecord, String) {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-rebase-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "/dev/null"),
        ] {
            git_ok(&repo, &["config", key, value]);
        }
        let base_sha = commit(&repo, "a.txt", "a\n");
        let worktree = root.join("run");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "orq/run-1",
                worktree.to_str().unwrap(),
            ],
        );
        commit(&worktree, file, "mine\n");
        let target = commit(&repo, "theirs.txt", "theirs\n");
        let store = RunStore::new(&root.join("state"));
        let record = RunRecord {
            delivery: Delivery::MergeLocal,
            run_id: "run-1".into(),
            project_id: "p".into(),
            feature_id: "F".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha,
            branch: "orq/run-1".into(),
            worktree,
            repository: String::new(),
            profiles: Default::default(),
        };
        store.start_run(&record).unwrap();
        (store, record, target)
    }

    /// The run's events after the first `from`: kind, stage and outcome.
    fn since(store: &RunStore, from: usize) -> Vec<(String, String, String)> {
        store.events("run-1").unwrap()[from..]
            .iter()
            .map(|event| {
                (
                    event.kind.clone(),
                    event.stage.clone().unwrap_or_default(),
                    event.payload["outcome"].as_str().unwrap_or_default().into(),
                )
            })
            .collect()
    }

    fn row(kind: &str, outcome: &str) -> (String, String, String) {
        (kind.into(), STAGE.into(), outcome.into())
    }

    #[test]
    fn a_running_runs_rebase_is_a_stage_started_before_git_and_completed_with_its_outcome() {
        let (store, _, target) = running("staged", "mine.txt");
        let from = store.events("run-1").unwrap().len();
        let outcome = rebase_onto_commit(&store, "run-1", &target).unwrap();
        assert_eq!(outcome, RebaseOutcome::Rebased { target_sha: target });
        assert_eq!(
            since(&store, from),
            [
                row("stage.started", ""),
                row("rebase.completed", ""),
                row("stage.completed", "rebased"),
            ]
        );
    }

    #[test]
    fn a_rebase_that_stops_on_a_conflict_completes_its_stage_after_the_conflict() {
        let (store, _, target) = running("conflict", "theirs.txt");
        let from = store.events("run-1").unwrap().len();
        let outcome = rebase_onto_commit(&store, "run-1", &target).unwrap();
        assert!(
            matches!(outcome, RebaseOutcome::Conflict { .. }),
            "{outcome:?}"
        );
        assert_eq!(
            since(&store, from),
            [
                row("stage.started", ""),
                row("rebase.conflict", ""),
                row("stage.completed", "conflict"),
            ]
        );
    }

    #[test]
    fn an_accepts_rebase_adds_no_stage_so_the_run_still_reads_as_accepting() {
        let (store, record, target) = running("accepting", "mine.txt");
        record_event(&store, &record, "run.accept_started", serde_json::json!({})).unwrap();
        let from = store.events("run-1").unwrap().len();
        rebase_onto_commit(&store, "run-1", &target).unwrap();
        assert_eq!(since(&store, from), [row("rebase.completed", "")]);
        assert_eq!(
            crate::summarize_run(&store.events("run-1").unwrap()).phase,
            crate::RunPhase::Accepting
        );
    }
}
