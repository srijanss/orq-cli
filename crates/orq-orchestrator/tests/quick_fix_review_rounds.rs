//! A quick fix's worktree gets one review round, whatever TDD config it has: none, orq's carried copy, or one
//! its branch tracks. Neither the branch's own file nor the main checkout is changed by it, and orq's own
//! reading of an escalated review stops at that one round too.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::limit_review_rounds;
use orq_test_support::GitFixture;
use serde_json::Value;

const TDD_CONFIG: &str = ".tdd-config.json";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn config(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// What `git status` lists in `dir`, ignored files left out.
fn status(dir: &Path) -> String {
    git(dir, &["status", "--porcelain"])
}

#[test]
fn a_quick_fix_worktree_with_no_tdd_config_gets_one_holding_only_the_limit() {
    let repo = GitFixture::new();
    let worktree: PathBuf = repo.add_linked_worktree("none");

    let served = limit_review_rounds(&worktree, 1).unwrap();

    assert_eq!(served, worktree.join(TDD_CONFIG));
    assert_eq!(
        config(&served),
        serde_json::json!({"reviewers": {"maxRounds": 1}})
    );
    // Kept out of the branch: git does not list it, so no commit picks it up.
    assert_eq!(status(&worktree), "");
    assert!(
        !repo.root().join(TDD_CONFIG).exists(),
        "main checkout untouched"
    );
}

/// A branch whose own config allows three rounds, committed in the main checkout and so tracked in the worktree.
const TRACKED: &str =
    "{\"adapter\": \"cargo-adapter\", \"reviewers\": {\"maxRounds\": 3, \"reviewer\": \"pi\"}}\n";

fn tracked_worktree(repo: &GitFixture, name: &str) -> PathBuf {
    std::fs::write(repo.root().join(TDD_CONFIG), TRACKED).unwrap();
    git(repo.root(), &["add", "--force", TDD_CONFIG]);
    git(repo.root(), &["commit", "-qm", "tdd config"]);
    repo.add_linked_worktree(name)
}

#[test]
fn a_tracked_tdd_config_is_limited_in_a_copy_that_never_reaches_the_branch() {
    let repo = GitFixture::new();
    let worktree = tracked_worktree(&repo, "tracked");

    let served = limit_review_rounds(&worktree, 1).unwrap();

    // The server reads a copy with the branch's settings and one round, outside the worktree's files.
    assert!(!served.starts_with(&worktree), "{}", served.display());
    let copy = config(&served);
    assert_eq!(copy["reviewers"]["maxRounds"], 1, "{copy}");
    assert_eq!(copy["reviewers"]["reviewer"], "pi", "{copy}");
    assert_eq!(copy["adapter"], "cargo-adapter", "{copy}");
    // The branch's file is as it was: nothing to commit, nothing to restore.
    assert_eq!(
        std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
        TRACKED
    );
    assert_eq!(status(&worktree), "");
    assert_eq!(
        std::fs::read_to_string(repo.root().join(TDD_CONFIG)).unwrap(),
        TRACKED,
        "main checkout untouched"
    );
}

/// A review ledger in `worktree` whose round 1, of a commit on top of the branch's start, left a medium finding
/// open. Returns the start.
fn round_one_left_open(worktree: &Path) -> String {
    let start = git(worktree, &["rev-parse", "HEAD"]);
    std::fs::write(worktree.join("fix.txt"), "fix\n").unwrap();
    git(worktree, &["add", "fix.txt"]);
    git(worktree, &["commit", "-qm", "fix"]);
    let head = git(worktree, &["rev-parse", "HEAD"]);
    let finding = serde_json::json!({
        "id": "open-one", "severity": "medium", "file": "fix.txt", "line": 1, "category": "bugs",
        "claim": "still wrong", "status": "open", "reviewer": "pi", "model": "m",
    });
    let scope = format!("review:{start}");
    let round = serde_json::json!({
        "start": start, "head": head, "reviewer": "pi", "model": "m", "findings": [finding.clone()],
        "round": 1, "recordedAt": "2026-12-18T12:00:00+00:00",
    });
    std::fs::write(
        worktree.join(".tdd-review-rounds.json"),
        serde_json::json!({ &scope: [round] }).to_string(),
    )
    .unwrap();
    std::fs::write(
        worktree.join(".tdd-review-findings.json"),
        serde_json::json!({ &scope: [finding] }).to_string(),
    )
    .unwrap();
    start
}

#[test]
fn a_quick_fix_review_escalates_after_one_round_whatever_the_branch_s_config_allows() {
    let repo = GitFixture::new();

    // Another run on a branch allowing three rounds goes on after one.
    let normal = tracked_worktree(&repo, "normal");
    let start = round_one_left_open(&normal);
    assert_eq!(
        orq_orchestrator::escalated_review(&normal, &start).unwrap(),
        None
    );

    // A quick fix on such a branch stops at its one round.
    let quick = repo.add_linked_worktree("quick");
    limit_review_rounds(&quick, 1).unwrap();
    let start = round_one_left_open(&quick);
    let review = orq_orchestrator::escalated_review(&quick, &start)
        .unwrap()
        .expect("a quick fix's review escalates at round 1");
    assert_eq!(review.rounds, 1);
    assert_eq!(config(&quick.join(TDD_CONFIG))["reviewers"]["maxRounds"], 3);
}

/// A quick fix that outgrew the lane goes on as a normal run in the same worktree: it gets the usual rounds back,
/// and the config orq wrote only to hold the limit goes.
#[test]
fn a_worktree_that_leaves_the_quick_fix_lane_gets_the_usual_round_limit_back() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("outgrown");
    limit_review_rounds(&worktree, 1).unwrap();

    orq_orchestrator::release_review_round_limit(&worktree);

    assert!(
        !worktree.join(TDD_CONFIG).exists(),
        "orq's limit-only config is gone"
    );
    let start = round_one_left_open(&worktree);
    assert_eq!(
        orq_orchestrator::escalated_review(&worktree, &start).unwrap(),
        None,
        "round 1 of 3 goes on"
    );

    // A config someone changed since orq wrote it is theirs and stays.
    let edited = repo.add_linked_worktree("edited");
    limit_review_rounds(&edited, 1).unwrap();
    std::fs::write(
        edited.join(TDD_CONFIG),
        "{\"reviewers\": {\"maxRounds\": 2}}\n",
    )
    .unwrap();
    orq_orchestrator::release_review_round_limit(&edited);
    assert_eq!(
        config(&edited.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        2
    );
}

/// The main checkout's own untracked config, allowing three rounds, carried into worktrees as orq's copy.
const CARRIED: &str = "{\"adapter\": \"cargo-adapter\", \"reviewers\": {\"maxRounds\": 3}}\n";

/// A quick fix limited in the carried copy of the main checkout's config gets that copy back as it was when it
/// leaves the lane, still orq's to refresh; one someone changed since is theirs and stays.
#[test]
fn a_carried_config_limited_for_a_quick_fix_is_restored_when_it_leaves_the_lane() {
    let repo = GitFixture::new();
    std::fs::write(repo.root().join(TDD_CONFIG), CARRIED).unwrap();
    let worktree = repo.add_linked_worktree("carried");
    orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
    let carried = std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap();
    assert_eq!(
        config(&worktree.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        3
    );
    limit_review_rounds(&worktree, 1).unwrap();
    assert_eq!(
        config(&worktree.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        1
    );

    assert_eq!(
        orq_orchestrator::release_review_round_limit(&worktree),
        Vec::<String>::new()
    );

    assert_eq!(
        std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
        carried
    );
    let start = round_one_left_open(&worktree);
    assert_eq!(
        orq_orchestrator::escalated_review(&worktree, &start).unwrap(),
        None,
        "round 1 of 3 goes on"
    );
    // Still orq's copy: a later carry refreshes it from the main checkout.
    std::fs::write(repo.root().join(TDD_CONFIG), CARRIED.replace('3', "4")).unwrap();
    orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
    assert_eq!(
        config(&worktree.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        4
    );

    // Changed by someone after orq limited it: kept as it is.
    let edited = repo.add_linked_worktree("carried-edited");
    orq_orchestrator::carry_local_files(repo.root(), &edited, None);
    limit_review_rounds(&edited, 1).unwrap();
    std::fs::write(
        edited.join(TDD_CONFIG),
        "{\"reviewers\": {\"maxRounds\": 2}}\n",
    )
    .unwrap();
    orq_orchestrator::release_review_round_limit(&edited);
    assert_eq!(
        config(&edited.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        2
    );
}

/// A config that is not JSON cannot be limited: the run is told why, and nothing of a limit is left behind, so
/// orq's reading of the review loop agrees with the server's (the config's own limit, or the default).
#[test]
fn a_config_that_cannot_be_limited_leaves_no_limit_behind() {
    let broken = "{ not json\n";

    // Tracked by the branch.
    let repo = GitFixture::new();
    std::fs::write(repo.root().join(TDD_CONFIG), broken).unwrap();
    git(repo.root(), &["add", "--force", TDD_CONFIG]);
    git(repo.root(), &["commit", "-qm", "broken tdd config"]);
    let tracked = repo.add_linked_worktree("broken-tracked");
    // The worktree's own, untracked.
    let other = GitFixture::new();
    let untracked = other.add_linked_worktree("broken-untracked");
    std::fs::write(untracked.join(TDD_CONFIG), broken).unwrap();

    for worktree in [tracked, untracked] {
        let err = limit_review_rounds(&worktree, 1).unwrap_err();
        assert!(err.contains(TDD_CONFIG), "{err}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
            broken
        );
        let start = round_one_left_open(&worktree);
        assert_eq!(
            orq_orchestrator::escalated_review(&worktree, &start).unwrap(),
            None,
            "{}: no one-round limit without a limited config",
            worktree.display()
        );
    }
}

/// A worktree's config swapped for a link after orq limited it in place is not followed when the run leaves the
/// lane: the file it points at, even one holding exactly the limited config, is left as it is, and so is the link.
#[test]
fn leaving_the_lane_never_writes_through_a_config_swapped_for_a_link() {
    let repo = GitFixture::new();
    std::fs::write(repo.root().join(TDD_CONFIG), CARRIED).unwrap();
    let worktree = repo.add_linked_worktree("linked");
    orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
    limit_review_rounds(&worktree, 1).unwrap();
    let limited = std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap();
    let elsewhere = repo.root().join("elsewhere.json");
    std::fs::write(&elsewhere, &limited).unwrap();
    std::fs::remove_file(worktree.join(TDD_CONFIG)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, worktree.join(TDD_CONFIG)).unwrap();

    orq_orchestrator::release_review_round_limit(&worktree);

    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), limited);
    assert_eq!(
        std::fs::read_link(worktree.join(TDD_CONFIG)).unwrap(),
        elsewhere
    );
}

/// When the config limited in place cannot be put back as it was, leaving the lane says so and keeps all that
/// restoring it needs: the limit stays recorded, and a later try gets the original back.
#[test]
fn a_config_that_cannot_be_restored_yet_keeps_its_original_for_a_later_try() {
    use std::os::unix::fs::PermissionsExt;
    let repo = GitFixture::new();
    std::fs::write(repo.root().join(TDD_CONFIG), CARRIED).unwrap();
    let worktree = repo.add_linked_worktree("stuck");
    orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
    let carried = std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap();
    limit_review_rounds(&worktree, 1).unwrap();

    // The worktree's directory cannot be written for a while, so the config cannot be replaced.
    let mode =
        |mode| std::fs::set_permissions(&worktree, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    let notes = orq_orchestrator::release_review_round_limit(&worktree);
    mode(0o755);

    assert!(
        notes.iter().any(|note| note.contains(TDD_CONFIG)),
        "{notes:?}"
    );
    assert_eq!(
        config(&worktree.join(TDD_CONFIG))["reviewers"]["maxRounds"],
        1
    );
    let start = round_one_left_open(&worktree);
    assert!(
        orq_orchestrator::escalated_review(&worktree, &start)
            .unwrap()
            .is_some(),
        "the one-round limit is still recorded"
    );

    assert_eq!(
        orq_orchestrator::release_review_round_limit(&worktree),
        Vec::<String>::new()
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
        carried
    );
}

/// Where a step of limiting the carried config in place can fail once the original was kept.
enum LateFault {
    /// Writing the limited copy into the worktree's git directory.
    LimitedCopy,
    /// Writing the limited config over the worktree's own.
    InPlace,
    /// Recording the round limit, after the config was limited in place.
    RoundLimit,
}

/// A limit that fails after orq kept the carried config's original, while or after it limited the config in
/// place, is undone: the run is told why, the config holds its original bytes and is still orq's copy for a later
/// carry to refresh, and no backup, limited copy, round limit or half-written file is left behind.
#[test]
fn a_limit_that_fails_after_the_config_was_kept_puts_the_original_back() {
    use std::os::unix::fs::PermissionsExt;
    for (name, fault) in [
        ("late-copy", LateFault::LimitedCopy),
        ("late-in-place", LateFault::InPlace),
        ("late-round-limit", LateFault::RoundLimit),
    ] {
        let repo = GitFixture::new();
        std::fs::write(repo.root().join(TDD_CONFIG), CARRIED).unwrap();
        let worktree = repo.add_linked_worktree(name);
        orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
        let carried = std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap();
        let git_dir = PathBuf::from(git(&worktree, &["rev-parse", "--absolute-git-dir"]));
        let mode = |mode| {
            std::fs::set_permissions(&worktree, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        // A directory where orq writes a file makes that write fail; a worktree directory that cannot be written
        // makes replacing the config in it fail.
        match fault {
            LateFault::LimitedCopy => {
                std::fs::create_dir(git_dir.join("orq-tdd-config.json")).unwrap()
            }
            LateFault::InPlace => mode(0o555),
            LateFault::RoundLimit => {
                std::fs::create_dir(git_dir.join("orq-review-round-limit")).unwrap()
            }
        }

        let result = limit_review_rounds(&worktree, 1);
        mode(0o755);

        assert!(result.is_err(), "{name}: {result:?}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
            carried,
            "{name}"
        );
        for kept in [
            "orq-tdd-config.json",
            "orq-tdd-config.before-limit.json",
            "orq-review-round-limit",
        ] {
            assert!(!git_dir.join(kept).is_file(), "{name}: {kept} left behind");
        }
        let names: Vec<_> = std::fs::read_dir(&worktree)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|file| file.starts_with(TDD_CONFIG) && file != TDD_CONFIG)
            .collect();
        assert_eq!(names, Vec::<String>::new(), "{name}: half-written files");
        let start = round_one_left_open(&worktree);
        assert_eq!(
            orq_orchestrator::escalated_review(&worktree, &start).unwrap(),
            None,
            "{name}: round 1 of 3 goes on"
        );
        // Still orq's copy: a later carry refreshes it from the main checkout.
        std::fs::write(repo.root().join(TDD_CONFIG), CARRIED.replace('3', "4")).unwrap();
        orq_orchestrator::carry_local_files(repo.root(), &worktree, None);
        assert_eq!(
            config(&worktree.join(TDD_CONFIG))["reviewers"]["maxRounds"],
            4,
            "{name}"
        );
    }
}

/// A private config stays private: limiting it in place and putting it back keep its permissions.
#[test]
fn a_private_config_keeps_its_permissions_when_limited_and_restored() {
    use std::os::unix::fs::PermissionsExt;
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("private");
    let path = worktree.join(TDD_CONFIG);
    std::fs::write(&path, CARRIED).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;

    limit_review_rounds(&worktree, 1).unwrap();
    assert_eq!(config(&path)["reviewers"]["maxRounds"], 1);
    assert_eq!(mode(), 0o600, "limited");

    orq_orchestrator::release_review_round_limit(&worktree);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CARRIED);
    assert_eq!(mode(), 0o600, "restored");
}

/// Files beside the config that orq did not make survive limiting it in place and putting it back, whatever their
/// names.
#[test]
fn limiting_and_restoring_a_config_leaves_the_files_beside_it_alone() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("neighbours");
    std::fs::write(worktree.join(TDD_CONFIG), CARRIED).unwrap();
    let neighbour = worktree.join(format!("{TDD_CONFIG}.orq-replace"));
    std::fs::write(&neighbour, "mine\n").unwrap();

    limit_review_rounds(&worktree, 1).unwrap();
    assert_eq!(std::fs::read_to_string(&neighbour).unwrap(), "mine\n");
    orq_orchestrator::release_review_round_limit(&worktree);

    assert_eq!(
        std::fs::read_to_string(worktree.join(TDD_CONFIG)).unwrap(),
        CARRIED
    );
    assert_eq!(std::fs::read_to_string(&neighbour).unwrap(), "mine\n");
}
