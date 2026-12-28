//! Posting the stored delivery review to the run's review request, through a fake provider CLI.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use orq_core::review_report::DELIVERY_REVIEW_AREAS;
use orq_orchestrator::{
    post_delivery_review, run_delivery_review, stored_delivery_review, DeliveryReviewRequest,
    DeliveryReviewer, ReviewFailure, ReviewerAnswer, RunRecord, RunStore,
};
use orq_test_support::{FakeProvider, ProviderCall};
use serde_json::{json, Value};

use crate::support::{append_stage_event, git, run_record, scratch};

const RUN: &str = "run-1";
const WAIT: Duration = Duration::from_secs(10);

struct World {
    store: RunStore,
    head: String,
}

struct Answers(String);

impl DeliveryReviewer for Answers {
    fn review(&mut self, _prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        Ok(ReviewerAnswer {
            text: self.0.clone(),
            usage: None,
        })
    }
}

/// A finding of the functional correctness area at `file`:`line`.
fn finding(file: &str, line: u64, problem: &str) -> Value {
    json!({
        "area": "functional_correctness",
        "file": file,
        "line": line,
        "problem": problem,
        "failure_scenario": "it breaks",
        "check": "look at it",
    })
}

fn answer(findings: &[Value]) -> String {
    let flagged = !findings.is_empty();
    let areas: Vec<Value> = DELIVERY_REVIEW_AREAS
        .iter()
        .map(|a| {
            let verdict = if flagged && a.id == "functional_correctness" {
                "findings"
            } else {
                "ok"
            };
            json!({"area": a.id, "verdict": verdict, "checked": "the diff"})
        })
        .collect();
    json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": [{"file": "src/lib.rs", "line": 3, "why": "the new value"}],
        "verdict": if flagged { "hold" } else { "ready" },
    })
    .to_string()
}

/// A run whose branch changes line 3 of `src/lib.rs` and adds line 6, with `findings` reviewed and
/// its review request number 3 recorded.
fn world(tag: &str, provider: &str, findings: &[Value]) -> World {
    let root = scratch("orq-review-post", tag);
    let worktree = root.join("worktree");
    fs::create_dir_all(worktree.join("src")).unwrap();
    git(&worktree, &["init", "-q", "-b", "main"]);
    let remote = format!("https://{provider}.example/o/r.git");
    git(&worktree, &["remote", "add", "origin", &remote]);
    let file = worktree.join("src/lib.rs");
    fs::write(&file, "one\ntwo\nthree\nfour\nfive\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-qm", "base"]);
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["checkout", "-qb", "fix--COM-02"]);
    fs::write(&file, "one\ntwo\nTHREE\nfour\nfive\nadded\n").unwrap();
    git(&worktree, &["commit", "-qam", "change"]);
    let head = git(&worktree, &["rev-parse", "HEAD"]);

    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            provider: provider.to_string(),
            base_sha: base,
            ..run_record("COM-02", worktree)
        })
        .unwrap();
    review(&store, findings);
    let created = json!({"url": "https://example/3", "id": "3"});
    append_stage_event(&store, RUN, "review", "review.created", created);
    World { store, head }
}

fn review(store: &RunStore, findings: &[Value]) {
    run_delivery_review(
        store,
        RUN,
        &DeliveryReviewRequest::default(),
        &mut Answers(answer(findings)),
    )
    .unwrap();
}

const MR: &str = "projects/o%2Fr/merge_requests/3";

/// The argv prefix of a `method` call on `endpoint` of the GitLab fake host.
fn call<'a>(method: &'a str, endpoint: &'a str) -> [&'a str; 6] {
    [
        "api",
        "--hostname",
        "gitlab.example",
        "--method",
        method,
        endpoint,
    ]
}

fn versions(head: &str) -> String {
    json!([{
        "head_commit_sha": head,
        "base_commit_sha": "b".repeat(40),
        "start_commit_sha": "c".repeat(40),
    }])
    .to_string()
}

/// The calls as `METHOD endpoint`.
fn asked(calls: &[ProviderCall]) -> Vec<String> {
    calls
        .iter()
        .map(|c| format!("{} {}", c.args[4], c.args[5]))
        .collect()
}

/// The request bodies of the calls `method endpoint`, in order.
fn bodies(calls: &[ProviderCall], method: &str, endpoint: &str) -> Vec<Value> {
    calls
        .iter()
        .filter(|c| c.args[4] == method && c.args[5] == endpoint)
        .map(|c| {
            let at = c.args.iter().position(|a| a == "--input").unwrap();
            let path = PathBuf::from(&c.args[at + 1]);
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        })
        .collect()
}

/// A GitLab that takes every call of a post on the first try.
fn gitlab(head: &str) -> orq_test_support::FakeProviderBuilder {
    let drafts = format!("{MR}/draft_notes");
    FakeProvider::builder()
        .reply(&call("GET", &format!("{MR}/versions")), &versions(head))
        .reply(&call("GET", &drafts), "[]")
        .reply(&call("GET", &format!("{MR}/discussions")), "[]")
        .reply(&call("POST", &drafts), "{\"id\":1}")
        .reply(&call("POST", &format!("{drafts}/bulk_publish")), "")
}

#[test]
fn a_finding_whose_line_is_not_in_the_diff_goes_into_the_summary() {
    let w = world(
        "gitlab-outside",
        "gitlab",
        &[
            finding("src/lib.rs", 40, "past the end"),
            finding("README.md", 1, "the docs are silent"),
        ],
    );
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    assert_eq!(notes.len(), 1, "only the summary: {notes:?}");
    let summary = notes[0]["note"].as_str().unwrap();
    assert!(
        summary.contains("### Findings outside the diff"),
        "{summary}"
    );
    assert!(summary.contains("`src/lib.rs:40`"), "{summary}");
    assert!(summary.contains("past the end"), "{summary}");
    assert!(summary.contains("`README.md:1`"), "{summary}");
}

#[test]
fn a_comment_folds_the_detail_and_keeps_text_from_a_finding_escaped() {
    let hostile = |file: &str, line: u64, plain: &str, action: &str| {
        let mut finding = finding(file, line, "the total </details><img src=x> is wrong");
        finding["plain"] = json!(plain);
        finding["action"] = json!(action);
        finding["severity"] = json!("medium");
        finding["risk"] = json!("none");
        // Markdown pairs a code span's backticks across lines, so the second line's first one
        // closes the span and what follows it is not code.
        finding["why"] = json!("people meet it `a\nb` </details><img src=x> `c");
        finding
    };
    let w = world(
        "gitlab-folded",
        "gitlab",
        &[
            hostile("src/lib.rs", 3, "Totals are </details> wrong.", "fix now"),
            hostile("src/lib.rs", 6, "A label reads oddly.", "optional"),
        ],
    );
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    let notes: Vec<&str> = notes.iter().map(|n| n["note"].as_str().unwrap()).collect();
    let [comment, _, summary] = notes[..] else {
        panic!("two line comments and the summary: {notes:?}");
    };
    let at = |text: &str| comment.find(text).unwrap_or_else(|| panic!("{comment}"));
    assert!(at("Totals are") < at("<details>"), "{comment}");
    assert!(at("<details>") < at("people meet it"), "{comment}");
    for note in &notes {
        assert!(!note.contains("<img"), "{note}");
        assert_eq!(
            note.matches("<details>").count(),
            note.matches("</details>").count(),
            "{note}"
        );
    }
    // What can wait is in a folded group with its count; what is to fix is not.
    let fix = summary.find("Totals are").unwrap();
    let group = summary.find("(1)").unwrap();
    let optional = summary.find("A label reads oddly.").unwrap();
    assert!(fix < group && group < optional, "{summary}");
    assert!(!summary[..fix].contains("(1)"), "{summary}");
}

#[test]
fn a_findings_only_review_is_posted_with_its_findings_then_one_line_per_list_of_areas() {
    let w = world(
        "gitlab-findings-only",
        "gitlab",
        &[finding("README.md", 1, "the docs are silent")],
    );
    let mut stored = stored_delivery_review(&w.store, RUN).unwrap().unwrap();
    for area in stored["review"]["areas"].as_array_mut().unwrap() {
        area.as_object_mut().unwrap().remove("checked");
        if area["area"] == "deployment" {
            area["verdict"] = json!("not applicable");
        }
    }
    w.store
        .write_run_file(RUN, "delivery-review.json", stored.to_string().as_bytes())
        .unwrap();
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    let summary = notes[0]["note"].as_str().unwrap();
    let lines: Vec<&str> = summary.lines().collect();
    let naming = |text: &str| -> Vec<usize> {
        (0..lines.len())
            .filter(|n| lines[*n].contains(text))
            .collect()
    };
    let (found, ok, not_applicable) = (
        naming("the docs are silent"),
        naming("Security"),
        naming("Deployment"),
    );
    assert_eq!(
        (found.len(), ok.len(), not_applicable.len()),
        (1, 1, 1),
        "{summary}"
    );
    assert!(found[0] < ok[0] && ok[0] < not_applicable[0], "{summary}");
    assert_eq!(naming("Performance"), ok, "one line for all: {summary}");
    assert!(naming("| Verdict |").is_empty(), "no table: {summary}");
    assert!(!naming("the new value").is_empty(), "{summary}");
}

#[test]
fn a_refused_publish_falls_back_to_discussions_and_drops_the_drafts() {
    let w = world(
        "gitlab-publish-refused",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let drafts = format!("{MR}/draft_notes");
    let discussions = format!("{MR}/discussions");
    // The two drafts the failed publish leaves.
    let made = json!([
        {"id": 11, "note": "<!-- orq:delivery-review:finding -->\na finding"},
        {"id": 12, "note": "<!-- orq:delivery-review:summary -->\na summary"},
    ]);
    let provider = FakeProvider::builder()
        .reply(&call("GET", &format!("{MR}/versions")), &versions(&w.head))
        .reply_once(&call("GET", &drafts), "[]")
        .reply(&call("GET", &drafts), &made.to_string())
        .reply(&call("GET", &discussions), "[]")
        .reply_once(&call("POST", &drafts), "{\"id\":11}")
        .reply_once(&call("POST", &drafts), "{\"id\":12}")
        .fail(
            &call("POST", &format!("{drafts}/bulk_publish")),
            1,
            "403 Forbidden",
        )
        .reply(&call("DELETE", &format!("{drafts}/11")), "")
        .reply(&call("DELETE", &format!("{drafts}/12")), "")
        .reply(&call("POST", &discussions), "{\"id\":\"d1\"}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    let posted = bodies(&calls, "POST", &discussions);
    assert_eq!(posted.len(), 2, "{posted:?}");
    assert_eq!(posted[0]["position"]["new_line"], 3);
    assert!(posted[0]["body"]
        .as_str()
        .unwrap()
        .contains("the value is wrong"));
    assert!(posted[1].get("position").is_none());
    assert!(posted[1]["body"]
        .as_str()
        .unwrap()
        .contains("**Verdict:** hold"));
    let asked = asked(&calls);
    assert!(asked.contains(&format!("DELETE {drafts}/11")), "{asked:?}");
    assert!(asked.contains(&format!("DELETE {drafts}/12")), "{asked:?}");
    assert!(
        asked.iter().all(|call| !call.ends_with("/notes")),
        "{asked:?}"
    );
}

#[test]
fn drafts_a_person_has_not_published_are_never_published_with_orqs() {
    let w = world(
        "gitlab-pending",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let drafts = format!("{MR}/draft_notes");
    let discussions = format!("{MR}/discussions");
    let pending = json!([
        {"id": 4, "note": "my half written remark"},
        {"id": 5, "note": "<!-- orq:delivery-review:finding -->\nleft by an earlier try"},
    ]);
    let provider = gitlab(&w.head)
        .reply_once(&call("GET", &drafts), &pending.to_string())
        .reply(&call("DELETE", &format!("{drafts}/5")), "")
        .reply(&call("POST", &discussions), "{\"id\":\"d1\"}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    assert_eq!(bodies(&calls, "POST", &discussions).len(), 2);
    let asked = asked(&calls);
    assert!(
        !asked.contains(&format!("POST {drafts}/bulk_publish")),
        "{asked:?}"
    );
    assert!(!asked.contains(&format!("POST {drafts}")), "{asked:?}");
    // Orq's own leftover goes; the person's draft stays.
    assert!(asked.contains(&format!("DELETE {drafts}/5")), "{asked:?}");
    assert!(!asked.contains(&format!("DELETE {drafts}/4")), "{asked:?}");
}

/// A listed GitLab discussion of one note by the user `author`.
fn discussion(id: &str, note: u64, author: u64, body: &str, resolved: bool) -> Value {
    json!({"id": id, "notes": [{
        "id": note,
        "author": {"id": author},
        "body": body,
        "resolvable": body.contains(":finding"),
        "resolved": resolved,
    }]})
}

const OLD_SUMMARY: &str = "<!-- orq:delivery-review:summary -->\nan older verdict";
const OLD_FINDING: &str = "<!-- orq:delivery-review:finding -->\nan older finding";

#[test]
fn a_second_review_replaces_the_summary_and_resolves_the_old_line_comments() {
    let w = world(
        "gitlab-again",
        "gitlab",
        &[finding("src/lib.rs", 3, "still wrong")],
    );
    let drafts = format!("{MR}/draft_notes");
    let discussions = format!("{MR}/discussions");
    let quoted = format!("> {OLD_FINDING}");
    let first = json!([
        discussion("aa1", 100, 9, OLD_SUMMARY, false),
        discussion("aa2", 101, 9, OLD_FINDING, false),
        discussion("aa3", 102, 77, OLD_FINDING, false),
    ]);
    // A second page of the listing.
    let second = json!([
        discussion("aa4", 103, 9, OLD_FINDING, true),
        discussion("aa5", 104, 9, &quoted, false),
        discussion("aa6", 105, 77, OLD_SUMMARY, false),
    ]);
    let provider = gitlab(&w.head)
        .reply_once(&call("GET", &discussions), &format!("{first}{second}"))
        .reply(&call("GET", "user"), "{\"id\":9}")
        .reply(&call("PUT", &format!("{discussions}/aa1/notes/100")), "{}")
        .reply(&call("PUT", &format!("{discussions}/aa2")), "{}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    let notes = bodies(&calls, "POST", &drafts);
    assert_eq!(notes.len(), 1, "only the new line comment: {notes:?}");
    let edited = bodies(&calls, "PUT", &format!("{discussions}/aa1/notes/100"));
    let body = edited[0]["body"].as_str().unwrap();
    assert!(
        body.starts_with("<!-- orq:delivery-review:summary -->"),
        "{body}"
    );
    assert!(body.contains("**Verdict:** hold"), "{body}");
    assert_eq!(
        bodies(&calls, "PUT", &format!("{discussions}/aa2")),
        [json!({"resolved": true})]
    );
    // Nobody else's note, no resolved thread and no quote of a marker is touched.
    let changed: Vec<String> = asked(&calls)
        .into_iter()
        .filter(|c| c.starts_with("PUT "))
        .collect();
    assert_eq!(changed.len(), 2, "{changed:?}");
}

#[test]
fn a_token_that_may_not_read_its_user_takes_the_merge_requests_author_for_it() {
    let w = world("gitlab-no-user", "gitlab", &[]);
    let discussions = format!("{MR}/discussions");
    let old = json!([discussion("aa1", 100, 9, OLD_SUMMARY, false)]);
    let provider = gitlab(&w.head)
        .reply_once(&call("GET", &discussions), &old.to_string())
        .fail(&call("GET", "user"), 1, "403 Forbidden")
        .reply(&call("GET", MR), "{\"author\":{\"id\":9}}")
        .reply(&call("PUT", &format!("{discussions}/aa1/notes/100")), "{}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    assert_eq!(
        bodies(&calls, "PUT", &format!("{discussions}/aa1/notes/100")).len(),
        1
    );
}

const PULL_REVIEWS: &str = "repos/o/r/pulls/3/reviews";

/// The argv prefix of a `method` call on `endpoint` of the GitHub fake host.
fn gh_call<'a>(method: &'a str, endpoint: &'a str) -> [&'a str; 6] {
    [
        "api",
        "--hostname",
        "github.example",
        "--method",
        method,
        endpoint,
    ]
}

/// The argv prefix of the GraphQL `operation` of the GitHub fake host.
fn graphql(operation: &str) -> [&str; 6] {
    [
        "api",
        "--hostname",
        "github.example",
        "graphql",
        "-f",
        operation,
    ]
}

const REVIEWS: &str = "operationName=OrqReviews";
const THREADS: &str = "operationName=OrqThreads";
const RESOLVE: &str = "operationName=OrqResolve";

/// One page of the pull request's `connection`.
fn page(connection: &str, nodes: &[Value]) -> String {
    json!({"data": {"repository": {"pullRequest": {connection: {"nodes": nodes}}}}}).to_string()
}

/// A GitHub with no earlier review that takes a new one.
fn github() -> orq_test_support::FakeProviderBuilder {
    FakeProvider::builder()
        .reply(&graphql(REVIEWS), &page("reviews", &[]))
        .reply(&graphql(THREADS), &page("reviewThreads", &[]))
        .reply(&gh_call("POST", PULL_REVIEWS), "{\"id\":1}")
}

#[test]
fn a_second_github_review_replaces_the_summary_and_resolves_the_old_line_comments() {
    let w = world(
        "github-again",
        "github",
        &[finding("src/lib.rs", 3, "still wrong")],
    );
    let old = |id: u64, body: &str, mine: bool| json!({"databaseId": id, "body": body, "viewerDidAuthor": mine});
    let thread = |id: &str, body: &str, mine: bool, resolved: bool| {
        json!({"id": id, "isResolved": resolved, "comments": {"nodes": [
            {"body": body, "viewerDidAuthor": mine},
        ]}})
    };
    let quoted = format!("> {OLD_SUMMARY}");
    // Two pages of reviews, as paginating prints them.
    let reviews = format!(
        "{}{}",
        page(
            "reviews",
            &[old(101, OLD_SUMMARY, false), old(102, &quoted, true)]
        ),
        page("reviews", &[old(100, OLD_SUMMARY, true)])
    );
    let threads = page(
        "reviewThreads",
        &[
            thread("T1", OLD_FINDING, true, false),
            thread("T2", OLD_FINDING, false, false),
            thread("T3", OLD_FINDING, true, true),
            thread("T4", &format!("> {OLD_FINDING}"), true, false),
        ],
    );
    let edit = format!("{PULL_REVIEWS}/100");
    let provider = github()
        .reply_once(&graphql(REVIEWS), &reviews)
        .reply_once(&graphql(THREADS), &threads)
        .reply(&gh_call("PUT", &edit), "{}")
        .reply(&graphql(RESOLVE), "{}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.gh(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    let edited = bodies(&calls, "PUT", &edit);
    let body = edited[0]["body"].as_str().unwrap();
    assert!(
        body.starts_with("<!-- orq:delivery-review:summary -->"),
        "{body}"
    );
    assert!(body.contains("**Verdict:** hold"), "{body}");
    let new = bodies(&calls, "POST", PULL_REVIEWS);
    assert_eq!(new.len(), 1, "{new:?}");
    assert_eq!(new[0]["event"], "COMMENT");
    // The new line comments do not bring a second summary with them.
    let body = new[0]["body"].as_str().unwrap();
    assert!(!body.is_empty() && !body.contains("**Verdict:**"), "{body}");
    assert_eq!(new[0]["comments"].as_array().unwrap().len(), 1);
    let resolved: Vec<&ProviderCall> = calls.iter().filter(|c| c.args[5] == RESOLVE).collect();
    assert_eq!(resolved.len(), 1, "{resolved:?}");
    assert!(
        resolved[0].args.contains(&"threadId=T1".to_string()),
        "{resolved:?}"
    );
}

#[test]
fn a_github_review_is_one_comment_review_with_the_line_comments() {
    let w = world(
        "github-review",
        "github",
        &[
            finding("src/lib.rs", 3, "the value is wrong"),
            finding("README.md", 1, "the docs are silent"),
        ],
    );
    let provider = github().build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.gh(), WAIT);

    assert_eq!(not_posted, None);
    let reviews = bodies(&provider.calls(), "POST", PULL_REVIEWS);
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    assert_eq!(reviews[0]["event"], "COMMENT");
    assert_eq!(reviews[0]["commit_id"], json!(w.head));
    let body = reviews[0]["body"].as_str().unwrap();
    assert!(
        body.starts_with("<!-- orq:delivery-review:summary -->"),
        "{body}"
    );
    assert!(body.contains("`README.md:1`"), "{body}");
    let comments = reviews[0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert_eq!(comments[0]["path"], "src/lib.rs");
    assert_eq!(comments[0]["line"], 3);
    assert_eq!(comments[0]["side"], "RIGHT");
    let comment = comments[0]["body"].as_str().unwrap();
    assert!(
        comment.starts_with("<!-- orq:delivery-review:finding -->"),
        "{comment}"
    );
    assert!(comment.contains("the value is wrong"), "{comment}");
}

#[test]
fn a_secret_in_the_review_is_never_posted() {
    let secret = format!("ghp_{}", "a".repeat(36));
    let w = world(
        "gitlab-secret",
        "gitlab",
        &[finding("src/lib.rs", 3, &format!("{secret} is committed"))],
    );
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    let comment = notes[0]["note"].as_str().unwrap();
    assert!(comment.contains("[REDACTED] is committed"), "{comment}");
    assert!(!format!("{notes:?}").contains(&secret), "{notes:?}");
}

#[test]
fn a_review_that_is_unavailable_posts_nothing() {
    let w = world("gitlab-unavailable", "gitlab", &[]);
    let stored = json!({"status": "unavailable", "reason": "timed out", "head_sha": w.head});
    w.store
        .write_run_file(RUN, "delivery-review.json", stored.to_string().as_bytes())
        .unwrap();
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    assert_eq!(asked(&provider.calls()), Vec::<String>::new());
}

#[test]
fn a_failed_post_is_noted_with_the_review_until_a_later_one_works() {
    let w = world("gitlab-failed", "gitlab", &[]);
    let refusing = FakeProvider::builder()
        .fail(
            &call("GET", &format!("{MR}/versions")),
            1,
            "401 glpat-aaaaaaaaaaaaaaaaaaaa",
        )
        .build();
    let noted = || {
        let stored = stored_delivery_review(&w.store, RUN).unwrap().unwrap();
        stored["not_posted"].clone()
    };

    let not_posted = post_delivery_review(&w.store, RUN, &refusing.glab(), WAIT).unwrap();

    assert!(
        not_posted.contains("merge_requests/3/versions"),
        "{not_posted}"
    );
    assert!(!not_posted.contains("glpat-"), "{not_posted}");
    assert_eq!(noted(), json!(not_posted));

    let provider = gitlab(&w.head).build();
    assert_eq!(
        post_delivery_review(&w.store, RUN, &provider.glab(), WAIT),
        None
    );
    assert_eq!(noted(), Value::Null);
}

#[test]
fn a_merge_request_that_moved_past_the_reviewed_head_gets_no_line_comments() {
    let w = world(
        "gitlab-moved",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let provider = gitlab(&"d".repeat(40)).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    assert_eq!(notes.len(), 1, "only the summary: {notes:?}");
    assert!(notes[0]["note"]
        .as_str()
        .unwrap()
        .contains("the value is wrong"));
}

#[test]
fn a_github_review_whose_line_comments_are_refused_carries_them_in_its_summary() {
    let w = world(
        "github-refused",
        "github",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let provider = github()
        .fail_once(
            &gh_call("POST", PULL_REVIEWS),
            1,
            "422 Unprocessable Entity",
        )
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.gh(), WAIT);

    assert_eq!(not_posted, None);
    let posted = bodies(&provider.calls(), "POST", PULL_REVIEWS);
    assert_eq!(posted.len(), 2, "{posted:?}");
    assert_eq!(posted[1]["event"], "COMMENT");
    assert_eq!(posted[1]["comments"], json!([]));
    let body = posted[1]["body"].as_str().unwrap();
    assert!(body.contains("### Findings outside the diff"), "{body}");
    assert!(body.contains("the value is wrong"), "{body}");
}

#[test]
fn no_line_of_a_posted_gitlab_note_is_a_quick_action() {
    let hostile = |line: u64| {
        let mut finding = finding("src/lib.rs", line, "wrong\n/merge");
        finding["failure_scenario"] = json!("it breaks\n  /close");
        finding["check"] = json!("look\r\n/approve");
        finding
    };
    // One on the diff, for a line comment, and one outside it, for the summary.
    let w = world("gitlab-quick-actions", "gitlab", &[hostile(3), hostile(40)]);
    let mut stored = stored_delivery_review(&w.store, RUN).unwrap().unwrap();
    stored["review"]["where_to_look"][0]["why"] = json!("here\n/assign me");
    stored["review"]["areas"][0]["checked"] = json!("this\r/unapprove");
    w.store
        .write_run_file(RUN, "delivery-review.json", stored.to_string().as_bytes())
        .unwrap();
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    assert_eq!(notes.len(), 2, "{notes:?}");
    for note in &notes {
        let body = note["note"].as_str().unwrap();
        let command = body
            .split(['\n', '\r'])
            .find(|line| line.trim_start().starts_with('/'));
        assert_eq!(command, None, "{body}");
        // The words stay, written so GitLab shows them rather than runs them.
        assert!(body.contains("\\/merge"), "{body}");
    }
}

#[test]
fn a_merge_request_with_pages_of_diff_versions_is_reviewed_at_its_latest() {
    let w = world(
        "gitlab-version-pages",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    // Newest first, over two pages, as paginating prints them.
    let pages = format!("{}{}", versions(&w.head), versions(&"d".repeat(40)));
    let provider = gitlab(&w.head)
        .reply_once(&call("GET", &format!("{MR}/versions")), &pages)
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    assert_eq!(notes[0]["position"]["head_sha"], json!(w.head), "{notes:?}");
}

#[test]
fn pages_of_diff_versions_do_not_stop_the_summary() {
    let w = world("gitlab-version-pages-summary", "gitlab", &[]);
    let pages = format!("{}{}", versions(&w.head), versions(&"d".repeat(40)));
    let provider = gitlab(&w.head)
        .reply_once(&call("GET", &format!("{MR}/versions")), &pages)
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
}

#[test]
fn a_line_gitlab_will_not_place_goes_into_the_summary_and_the_rest_is_posted() {
    let w = world(
        "gitlab-unplaceable",
        "gitlab",
        &[
            finding("src/lib.rs", 3, "the value is wrong"),
            finding("src/lib.rs", 2, "this is now stale"),
        ],
    );
    let drafts = format!("{MR}/draft_notes");
    let discussions = format!("{MR}/discussions");
    // GitLab refuses the first line's position, as a draft and as a discussion.
    let provider = FakeProvider::builder()
        .reply(&call("GET", &format!("{MR}/versions")), &versions(&w.head))
        .reply(&call("GET", &drafts), "[]")
        .reply(&call("GET", &discussions), "[]")
        .fail(&call("POST", &drafts), 1, "400 Bad Request")
        .fail_once(&call("POST", &discussions), 1, "400 Bad Request")
        .reply(&call("POST", &discussions), "{\"id\":\"d1\"}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let posted = bodies(&provider.calls(), "POST", &discussions);
    assert_eq!(posted.len(), 3, "{posted:?}");
    assert_eq!(posted[1]["position"]["new_line"], 2);
    let summary = posted[2]["body"].as_str().unwrap();
    assert!(
        summary.starts_with("<!-- orq:delivery-review:summary -->"),
        "{summary}"
    );
    assert!(summary.contains("the value is wrong"), "{summary}");
    assert!(!summary.contains("this is now stale"), "{summary}");
}

#[test]
fn an_edited_summary_carries_a_finding_gitlab_will_not_place() {
    let w = world(
        "gitlab-unplaceable-again",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let drafts = format!("{MR}/draft_notes");
    let discussions = format!("{MR}/discussions");
    let old = json!([discussion("aa1", 100, 9, OLD_SUMMARY, false)]);
    let edit = format!("{discussions}/aa1/notes/100");
    let provider = FakeProvider::builder()
        .reply(&call("GET", &format!("{MR}/versions")), &versions(&w.head))
        .reply(&call("GET", &drafts), "[]")
        .reply(&call("GET", &discussions), &old.to_string())
        .reply(&call("GET", "user"), "{\"id\":9}")
        .fail(&call("POST", &drafts), 1, "400 Bad Request")
        .fail(&call("POST", &discussions), 1, "400 Bad Request")
        .reply(&call("PUT", &edit), "{}")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let edited = bodies(&provider.calls(), "PUT", &edit);
    let summary = edited[0]["body"].as_str().unwrap();
    assert!(summary.contains("the value is wrong"), "{summary}");
}

/// A GitLab that refuses to publish, lists `left` once the review's drafts are made, and takes
/// discussions.
fn refusing_publish(head: &str, left: &Value) -> orq_test_support::FakeProviderBuilder {
    let drafts = format!("{MR}/draft_notes");
    FakeProvider::builder()
        .reply(&call("GET", &format!("{MR}/versions")), &versions(head))
        .reply_once(&call("GET", &drafts), "[]")
        .reply(&call("GET", &drafts), &left.to_string())
        .reply(&call("GET", &format!("{MR}/discussions")), "[]")
        .reply(&call("POST", &drafts), "{\"id\":11}")
        .fail(
            &call("POST", &format!("{drafts}/bulk_publish")),
            1,
            "403 Forbidden",
        )
        .reply(
            &call("POST", &format!("{MR}/discussions")),
            "{\"id\":\"d1\"}",
        )
}

#[test]
fn a_draft_note_that_cannot_be_removed_is_reported_after_the_fallback() {
    let w = world(
        "gitlab-draft-stuck",
        "gitlab",
        &[finding("src/lib.rs", 3, "the value is wrong")],
    );
    let left = json!([{"id": 11, "note": "<!-- orq:delivery-review:finding -->\nstuck"}]);
    let provider = refusing_publish(&w.head, &left)
        .fail(
            &call("DELETE", &format!("{MR}/draft_notes/11")),
            1,
            "403 Forbidden",
        )
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    // The review still goes out; the person is told what is left behind.
    let posted = bodies(&provider.calls(), "POST", &format!("{MR}/discussions"));
    assert_eq!(posted.len(), 2, "{posted:?}");
    let reason = not_posted.unwrap_or_default();
    assert!(reason.contains("draft notes"), "{reason}");
    assert!(reason.contains("delete them"), "{reason}");
}

#[test]
fn a_draft_made_by_a_call_that_failed_is_found_and_removed() {
    let w = world("gitlab-draft-timeout", "gitlab", &[]);
    let drafts = format!("{MR}/draft_notes");
    // The call times out here, but GitLab did make the draft.
    let made = json!([{"id": 21, "note": "<!-- orq:delivery-review:summary -->\nmade"}]);
    let provider = refusing_publish(&w.head, &made)
        .fail_once(&call("POST", &drafts), 1, "timed out")
        .reply(&call("DELETE", &format!("{drafts}/21")), "")
        .build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let asked = asked(&provider.calls());
    assert!(asked.contains(&format!("DELETE {drafts}/21")), "{asked:?}");
}

/// Make the run's stored diff impossible to read.
fn unreadable_diff(store: &RunStore) {
    let path = store
        .write_run_file(RUN, "delivery-review.diff", b"")
        .unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
}

#[test]
fn a_review_with_no_findings_is_posted_without_reading_the_diff() {
    let w = world("gitlab-no-diff", "gitlab", &[]);
    unreadable_diff(&w.store);
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    assert_eq!(notes.len(), 1, "{notes:?}");
}

#[test]
fn a_github_review_with_no_findings_does_not_read_the_diff() {
    let w = world("github-no-diff", "github", &[]);
    unreadable_diff(&w.store);
    let provider = github().build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.gh(), WAIT);

    assert_eq!(not_posted, None);
}

#[test]
fn a_command_in_a_line_comment_is_escaped_where_it_stands() {
    let w = world(
        "gitlab-escaped",
        "gitlab",
        &[finding("src/lib.rs", 3, "wrong\n  /merge now")],
    );
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    let comment = notes[0]["note"].as_str().unwrap();
    assert!(comment.contains("wrong\n  \\/merge now\n"), "{comment}");
}

#[test]
fn a_gitlab_review_is_draft_notes_on_the_diff_lines_published_together() {
    let w = world(
        "gitlab-drafts",
        "gitlab",
        &[
            finding("src/lib.rs", 3, "the value is wrong"),
            finding("src/lib.rs", 2, "this is now stale"),
        ],
    );
    let drafts = format!("{MR}/draft_notes");
    let publish = format!("{drafts}/bulk_publish");
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let calls = provider.calls();
    assert_eq!(asked(&calls).last().unwrap(), &format!("POST {publish}"));
    let notes = bodies(&calls, "POST", &drafts);
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert_eq!(
        notes[0]["position"],
        json!({
            "position_type": "text",
            "base_sha": "b".repeat(40),
            "start_sha": "c".repeat(40),
            "head_sha": w.head,
            "old_path": "src/lib.rs",
            "new_path": "src/lib.rs",
            "new_line": 3,
        })
    );
    // An unchanged line is placed by both of its numbers.
    assert_eq!(notes[1]["position"]["old_line"], 2);
    assert_eq!(notes[1]["position"]["new_line"], 2);
    assert!(notes[0]["note"]
        .as_str()
        .unwrap()
        .contains("the value is wrong"));
    let summary = notes[2]["note"].as_str().unwrap();
    assert!(notes[2].get("position").is_none());
    assert!(
        summary.starts_with("<!-- orq:delivery-review:summary -->"),
        "{summary}"
    );
    assert!(summary.contains("**Verdict:** hold"), "{summary}");
    assert!(
        summary.contains("| Functional correctness | findings | the diff |"),
        "{summary}"
    );
    assert!(
        summary.contains("`src/lib.rs:3` the new value"),
        "{summary}"
    );
}

/// The notes posted for a review that says to fix two findings now, the first on the diff and the
/// second outside it, with `second_look` stored beside it: that of the first, then the summary.
fn notes_with_second_look(tag: &str, second_look: Value) -> (String, String) {
    let to_fix = |line: u64, problem: &str| {
        let mut finding = finding("src/lib.rs", line, problem);
        finding["action"] = json!("fix now");
        finding["why"] = json!("it breaks today");
        finding
    };
    let findings = [to_fix(3, "the value is wrong"), to_fix(40, "past the end")];
    let w = world(tag, "gitlab", &[]);
    let mut stored = stored_delivery_review(&w.store, RUN).unwrap().unwrap();
    stored["review"]["findings"] = json!(findings);
    stored["review"]["recommendation"] = json!("fix now");
    stored["review"]["recommendation_reason"] = json!("two values break");
    stored["second_look"] = second_look;
    w.store
        .write_run_file(RUN, "delivery-review.json", stored.to_string().as_bytes())
        .unwrap();
    let provider = gitlab(&w.head).build();

    let not_posted = post_delivery_review(&w.store, RUN, &provider.glab(), WAIT);

    assert_eq!(not_posted, None);
    let notes = bodies(&provider.calls(), "POST", &format!("{MR}/draft_notes"));
    let note = |at: usize| notes[at]["note"].as_str().unwrap().to_string();
    (note(0), note(1))
}

#[test]
fn the_second_look_is_posted_beside_its_findings_and_counted_with_the_recommendation() {
    let secret = format!("ghp_{}", "a".repeat(36));
    let hostile = format!("the caller checks it, {secret}\n/merge");
    let (comment, summary) = notes_with_second_look(
        "gitlab-second-look",
        json!({"status": "answered", "answers": [
            {"finding": 0, "answer": "skip", "reason": hostile},
            {"finding": 1, "answer": "worth fixing", "reason": "nothing bounds the index"},
        ]}),
    );

    assert!(comment.contains("the value is wrong"), "{comment}");
    assert!(comment.contains("Action: fix now"), "{comment}");
    assert!(comment.contains("skip"), "{comment}");
    assert!(comment.contains("the caller checks it"), "{comment}");
    assert!(summary.contains("1 of 2 worth fixing"), "{summary}");
    // The first in its one line, as its line comment says the rest, and the second in full.
    assert!(summary.contains("the caller checks it"), "{summary}");
    assert!(summary.contains("nothing bounds the index"), "{summary}");
    for note in [&comment, &summary] {
        assert!(!note.contains(&secret), "{note}");
        assert!(!note.contains("\n/merge"), "{note}");
    }
}

#[test]
fn a_decision_the_second_look_asks_for_is_posted_with_its_finding() {
    let (comment, summary) = notes_with_second_look(
        "gitlab-second-look-decision",
        json!({"status": "answered", "answers": [
            {"finding": 0, "answer": "needs decision", "reason": "the fix needs a column",
                "decision": "Add a migration for the value?\n/merge"},
        ]}),
    );

    for note in [&comment, &summary] {
        assert!(note.contains("Add a migration for the value?"), "{note}");
        assert!(!note.contains("\n/merge"), "{note}");
    }
}

#[test]
fn a_missing_second_look_is_one_line_of_the_posted_summary() {
    let (comment, summary) = notes_with_second_look(
        "gitlab-second-look-missing",
        json!({"status": "missing", "reason": "the second agent ran out of time"}),
    );

    let said = summary
        .lines()
        .filter(|line| line.contains("the second agent ran out of time"));
    assert_eq!(said.count(), 1, "{summary}");
    assert!(!summary.contains("worth fixing"), "{summary}");
    assert!(comment.contains("the value is wrong"), "{comment}");
}
