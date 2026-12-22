use std::time::Duration;

use orq_core::review_lifecycle::ObservationError;
use orq_orchestrator::{observe_review, RunStore};
use orq_test_support::FakeProvider;

use crate::support::{forge_run, record_review_created as record_created};

const WAIT: Duration = Duration::from_secs(10);
const REPO: &str = "https://github.example/o/r";

fn world(tag: &str, provider: &str, repository: &str) -> RunStore {
    world_at(tag, provider, repository, "https://github.example/o/r.git")
}

fn world_at(tag: &str, provider: &str, repository: &str, remote_url: &str) -> RunStore {
    forge_run("orq-review-obs", tag, provider, remote_url, repository)
}

#[test]
fn a_provider_that_hangs_is_given_up_on_promptly() {
    let store = world("hang", "github", REPO);
    record_created(&store, "7");
    let provider = FakeProvider::builder()
        .reply_slowly(&["pr", "list"], "[]", 20_000)
        .build();
    let started = std::time::Instant::now();
    let outcome =
        observe_review(&store, "run-1", &provider.gh(), Duration::from_millis(400)).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
    assert!(
        matches!(outcome, Err(ObservationError::Unavailable(ref d)) if d.contains("timed out")),
        "{outcome:?}"
    );
}

#[test]
fn a_missing_provider_program_is_unavailable() {
    let store = world("missing", "github", REPO);
    record_created(&store, "7");
    let nowhere = std::path::Path::new("/nonexistent/orq-test/gh");
    let outcome = observe_review(&store, "run-1", nowhere, WAIT).unwrap();
    assert!(
        matches!(outcome, Err(ObservationError::Unavailable(_))),
        "{outcome:?}"
    );
}

#[test]
fn oversized_stderr_is_bounded_and_still_classified() {
    let store = world("noisy", "github", REPO);
    record_created(&store, "7");
    let stderr = format!("HTTP 403: Forbidden\n{}", "noise ".repeat(100_000));
    let provider = FakeProvider::builder()
        .fail(&["pr", "list"], 1, &stderr)
        .build();
    let outcome = observe_review(&store, "run-1", &provider.gh(), WAIT).unwrap();
    match outcome {
        Err(ObservationError::PermissionDenied(detail)) => {
            assert!(detail.chars().count() <= 600, "{}", detail.len())
        }
        other => panic!("{other:?}"),
    }
}
