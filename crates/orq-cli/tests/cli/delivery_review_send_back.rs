//! A run sent back from its delivery review: the owner picks some of its findings (and may add a
//! note), and the run is resumed with them as its session's task, as a quick fix is sent back. The
//! session fixes them on the run's branch, the gate runs, and the delivery review runs again on the
//! new diff: a merge-local run, already merged, lands the fix on top of its merged change, and a
//! review delivery pushes its branch, which updates its MR.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::mpsc::Receiver;

use orq_core::project_settings::ProjectSettings;
use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};
use serde_json::{json, Value};

use crate::delivery_review_stage::{answer, position, reviewer_answers};
use crate::orq_serve::{announced, Running};
use crate::support::{committing_agent, github, printed, wait_until, ProviderWorld, World, PR_URL};

fn quote(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

/// A project with one pending feature, a gate that passes, a remote and a forge. Its `claude` runs
/// the first session as a fake agent that adds feature.txt; a session sent back from the delivery
/// review keeps its arguments as `seen/fix-<n>` and commits fix-<n>.txt.
fn world(tag: &str) -> (ProviderWorld, FakeAgent) {
    // The pull request the first run creates is open from then on.
    world_showing(tag, &[pull(7, "OPEN", PUSHED)])
}

/// The head of a pull request that the forge shows as the commit pushed to the run's branch.
const PUSHED: &str = "PUSHED";

/// Pull request `number` as the forge lists it.
fn pull(number: u32, state: &str, head: &str) -> Value {
    json!({"number": number, "url": PR_URL.replace('7', &number.to_string()), "state": state,
        "isCrossRepository": false, "headRefOid": head})
}

/// [`world`], whose forge lists the pull requests `shown` once the first run asked to create its own.
fn world_showing(tag: &str, shown: &[Value]) -> (ProviderWorld, FakeAgent) {
    let agent = committing_agent();
    let w = World::new("orq-delivery-send-back", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings("gate = [\"true\"]\n");
    std::fs::create_dir_all(w.base.join("seen")).unwrap();
    std::fs::create_dir_all(w.base.join("bin")).unwrap();
    write_executable(
        &w.base.join("bin/claude"),
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in *'local gate failed'*) exit 0;; esac\n\
             case \"$*\" in *'--tools Read,Grep,Glob'*) cat '{seen}/../bin/judged.json'; exit 0;; esac\n\
             case \"$*\" in *'sent this run back from its delivery review'*) ;; *) exec '{agent}' \"$@\";; esac\n\
             n=$(ls '{seen}' | grep -c '^fix-')\n\
             n=$((n + 1))\n\
             printf '%s\\n' \"$@\" > '{seen}'/fix-$n\n\
             echo $n > fix-$n.txt\n\
             export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             git add fix-$n.txt\n\
             git -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null -c commit.gpgsign=false commit -q -m \"fix: delivery review findings $n\"\n",
            agent = quote(agent.path()),
            seen = quote(&w.base.join("seen")),
        ),
    );
    let green = "{\"state\":\"success\",\"statuses\":[],\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n";
    let listed = ["pr", "list", "--repo"];
    let forge = github()
        .reply(&["api"], green)
        .reply_once(&listed, "[]\n")
        .reply(&listed, &format!("{}\n", json!(shown)))
        .build();
    write_executable(
        &w.base.join("bin/gh"),
        &format!(
            "#!/bin/sh\n\
             said=$('{gh}' \"$@\")\n\
             code=$?\n\
             head=$(git -C '{remote}' for-each-ref --format='%(refname) %(objectname)' refs/heads | sed -n '/heads.main /!s/.* //p')\n\
             printf '%s\\n' \"$said\" | sed \"s/{PUSHED}/$head/g\"\n\
             exit $code\n",
            gh = quote(&forge.gh()),
            remote = quote(&w.remote),
        ),
    );
    (w.with_provider(forge), agent)
}

/// The project has its finished runs sent back by themselves, and its implementer's second look answers
/// `judged` for the review's only "fix now" finding. The file its owner's notices go to.
fn goes_back_by_itself(w: &ProviderWorld, judged: &str) -> PathBuf {
    w.save_settings(&ProjectSettings {
        send_back_finished_runs: true,
        ..ProjectSettings::default()
    });
    let mut findings = two_findings();
    findings[0]["action"] = json!("fix now");
    findings[0]["why"] = json!("orders are lost");
    findings[1]["action"] = json!("optional");
    findings[1]["why"] = json!("nobody looks for one");
    reviewer_answers(w, &answer("hold", findings));
    let answers =
        json!({"answers": [{"finding": 0, "answer": judged, "reason": "feature.txt does it"}]});
    let result = json!({"type": "result", "subtype": "success", "is_error": false,
        "result": answers.to_string(), "usage": {"input_tokens": 900, "output_tokens": 40}});
    std::fs::write(w.base.join("bin/judged.json"), format!("{result}\n")).unwrap();
    let heard = w.base.join("heard.txt");
    w.run_settings(&format!(
        "gate = [\"true\"]\nnotify_cmd = [\"sh\", \"-c\", \"printf '%s\\\\n' \\\"$NOTIFY_MESSAGE\\\" >> '{}'\"]\n",
        heard.display()
    ));
    heard
}

/// A running `orq serve` that shows the projects in `projects_root`.
fn serving(w: &ProviderWorld, projects_root: &Path) -> (Running, Receiver<String>) {
    let mut serve = World::orq(w, &w.path);
    serve
        .args(["serve", "--listen", "127.0.0.1:0"])
        .env("ORQ_REMOTE_PROJECTS_ROOT", projects_root)
        .env("ORQ_TEST_CI_POLL_INTERVAL_MS", "100")
        .current_dir(w.repo.root());
    announced(serve)
}

/// Two findings: a critical one, and a medium one.
fn two_findings() -> Value {
    json!([
        {
            "area": "functional_correctness",
            "severity": "critical",
            "file": "feature.txt",
            "line": 1,
            "problem": "the feature deletes every order on save",
            "failure_scenario": "a shopper saves a cart and all orders are gone",
            "check": "saving keeps the orders",
        },
        {
            "area": "maintainability",
            "severity": "medium",
            "file": "feature.txt",
            "line": 1,
            "problem": "the file names no owner",
            "failure_scenario": "a reader cannot tell who wrote it",
            "check": "add the owner to feature.txt",
        }
    ])
}

fn run(w: &ProviderWorld, delivery: &str) -> Output {
    w.run_feature(&w.path, "COM-01")
        .args(["--no-ci-check", "--delivery", delivery])
        .output()
        .unwrap()
}

/// What the run page's send back does: record the chosen findings with the run, then resume it with
/// the task they make.
fn send_back(w: &ProviderWorld, run_id: &str, chosen: &[usize], note: &str) -> Output {
    let task = orq_orchestrator::send_back_delivery_review(&w.store(), run_id, chosen, note)
        .unwrap_or_else(|why| panic!("the send back is refused: {why}"));
    w.orq(&[
        "run",
        "resume",
        run_id,
        "--yes",
        "--repo",
        w.repo.root().to_str().unwrap(),
        "--no-ci-check",
        "--answer",
        &task,
    ])
}

fn fix_session(w: &World, n: usize, out: &Output) -> String {
    std::fs::read_to_string(w.base.join(format!("seen/fix-{n}")))
        .unwrap_or_else(|_| panic!("no fix session {n} ran\n{}", printed(out)))
}

#[test]
fn a_merged_merge_local_run_sent_back_fixes_the_chosen_findings_on_top_of_the_merged_change() {
    let (w, _agent) = world("merge-local");
    reviewer_answers(&w, &answer("hold", two_findings()));
    let merged = run(&w, "merge-local");
    assert_eq!(merged.status.code(), Some(0), "{}", printed(&merged));
    let run_id = w.only_run();
    let main_before = git(w.repo.root(), &["rev-parse", "main"]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[0], "keep the orders table as it is");

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let task = fix_session(&w, 1, &out);
    assert!(
        task.contains("the feature deletes every order on save")
            && task.contains("a shopper saves a cart and all orders are gone")
            && task.contains("saving keeps the orders"),
        "the session is given the chosen finding: {task}"
    );
    assert!(
        !task.contains("the file names no owner"),
        "and no finding that was not chosen: {task}"
    );
    assert!(task.contains("keep the orders table as it is"), "{task}");
    assert!(task.contains("add a test"), "{task}");
    let kinds = w.stage_events(&w.resumed_run(&run_id));
    assert!(
        position(&kinds, "implement_and_review:stage.completed")
            < position(&kinds, "verify:stage.completed")
            && position(&kinds, "verify:stage.completed")
                < position(&kinds, "delivery_review:stage.started"),
        "the session, then the gate, then the delivery review: {kinds:#?}"
    );
    let heads = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    let main = git(w.repo.root(), &["rev-parse", "main"]);
    assert_eq!(main.trim(), heads[1], "the reviewed fix landed");
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main~1"]),
        main_before,
        "on top of the merged change"
    );
    assert_eq!(
        git(w.repo.root(), &["log", "-1", "--format=%s", "main"]).trim(),
        "fix: delivery review findings 1"
    );
}

#[test]
fn orq_serve_sends_a_finished_run_back_once_and_its_owner_hears_only_of_the_run_that_is_theirs() {
    let (w, _agent) = world("by-itself");
    let heard = goes_back_by_itself(&w, "worth fixing");
    let root = std::fs::canonicalize(w.repo.root()).unwrap();
    let _server = serving(&w, root.parent().unwrap());

    let ready = run(&w, "review");
    assert_eq!(ready.status.code(), Some(0), "{}", printed(&ready));
    wait_until("the owner is told", || heard.exists());

    let task = fix_session(&w, 1, &ready);
    assert!(task.contains("the feature deletes every order"), "{task}");
    assert!(!task.contains("the file names no owner"), "{task}");
    assert_eq!(w.store().run_ids().unwrap().len(), 2, "sent back once");
    // The run it went on as is as ready, and its review as before, which leaves it to the owner.
    let heard = std::fs::read_to_string(&heard).unwrap();
    assert_eq!(heard.lines().count(), 1, "{heard}");
    for said in [
        "ready for review, CI green",
        "already sent back once",
        PR_URL,
    ] {
        assert!(heard.contains(said), "{said}: {heard}");
    }
}

#[test]
fn a_finished_run_whose_merge_request_is_not_as_it_was_reviewed_is_left_to_its_owner() {
    let changed = [pull(7, "OPEN", &"a".repeat(40))];
    let another = [pull(7, "CLOSED", PUSHED), pull(8, "OPEN", PUSHED)];
    for (tag, shown, why) in [
        ("changed", &changed[..], "changed since it was reviewed"),
        ("another-open", &another[..], "another merge request"),
    ] {
        let (w, _agent) = world_showing(tag, shown);
        let heard = goes_back_by_itself(&w, "worth fixing");
        let root = std::fs::canonicalize(w.repo.root()).unwrap();
        let _server = serving(&w, root.parent().unwrap());

        let ready = run(&w, "review");
        assert_eq!(ready.status.code(), Some(0), "{}", printed(&ready));
        wait_until("the owner is told", || heard.exists());

        assert_eq!(w.store().run_ids().unwrap().len(), 1, "{tag}: sent back");
        let heard = std::fs::read_to_string(&heard).unwrap();
        assert!(heard.contains(why), "{tag}: {heard}");
    }
}

#[test]
fn a_run_that_finishes_with_no_server_for_its_project_stays_with_its_owner_who_hears_it_at_once() {
    for server_of_others in [false, true] {
        let (w, _agent) = world(&format!("no-server-{server_of_others}"));
        let heard = goes_back_by_itself(&w, "worth fixing");
        let others = w.base.join("others");
        std::fs::create_dir_all(&others).unwrap();
        let _server = server_of_others.then(|| serving(&w, &others));

        let ready = run(&w, "review");

        assert_eq!(ready.status.code(), Some(0), "{}", printed(&ready));
        let heard = std::fs::read_to_string(&heard).unwrap_or_default();
        assert_eq!(heard.lines().count(), 1, "{server_of_others}: {heard}");
        assert!(
            heard.contains("ready for review") && heard.contains(PR_URL),
            "{heard}"
        );
        // A server started later does not send back a run its owner was told is theirs.
        let held = orq_orchestrator::held_stops(&w.store()).unwrap();
        assert!(held.is_empty(), "{server_of_others}: {held:?}");
    }
}

#[test]
fn a_review_delivery_sent_back_pushes_the_fix_to_its_mr_after_its_review_again() {
    let (w, _agent) = world("review");
    reviewer_answers(&w, &answer("check findings", two_findings()));
    let ready = run(&w, "review");
    assert_eq!(ready.status.code(), Some(0), "{}", printed(&ready));
    let run_id = w.only_run();
    let branch = w.store().load(&run_id).unwrap().branch;
    let pushed_before = git(&w.remote, &["rev-parse", &branch]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[1], "");

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let task = fix_session(&w, 1, &out);
    assert!(task.contains("the file names no owner"), "{task}");
    assert!(!task.contains("the feature deletes every order"), "{task}");
    let heads = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    let pushed = git(&w.remote, &["rev-parse", &branch]);
    assert_ne!(pushed, pushed_before, "the MR's branch is updated");
    assert_eq!(pushed.trim(), heads[1], "with the reviewed fix");
    assert_eq!(
        git(&w.remote, &["log", "-1", "--format=%s", &branch]).trim(),
        "fix: delivery review findings 1"
    );
    assert_eq!(
        git(&w.remote, &["rev-parse", "main"]),
        git(w.repo.root(), &["rev-parse", "main"]),
        "nothing lands on main"
    );
}
