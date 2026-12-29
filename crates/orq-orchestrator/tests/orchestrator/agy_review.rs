//! A delivery review by Google Antigravity (`agy`), which has no read-only mode: systemd starts it in
//! a lock, over a private copy of the committed files. Here `agy` and systemd are stand-ins; orq-cli's
//! `agy_reviewer` tests try the real lock.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orq_orchestrator::{
    agy_models, check_agy, AgyDeliveryReviewer, DeliveryReviewer, ReviewerAgent, ReviewerAnswer,
};
use orq_test_support::{in_own_process_with_env, write_executable};
use serde_json::{json, Value};

use crate::support::{commit_all, commit_file, head, init_repo, scratch};

const PROMPT: &str = "Review the change.";

/// Has the stand-in for the lock copy what `agy` sees in the place of the project to `seen`, and its
/// settings to `settings`.
const KEEP_SEEN: &str = r#"for word in "$@"; do
from=${word#BindReadOnlyPaths=\"} from=${from%%\"*}
case "$word" in
BindReadOnlyPaths=*:\"$BASE/project\") cp -a "$from" "$BASE/seen";;
BindReadOnlyPaths=*:*settings.json\") cp "$from" "$BASE/settings";;
esac; done
"#;

/// A project, a signed-in home folder and the programs a review by `agy` starts.
pub(crate) struct World {
    pub(crate) base: PathBuf,
}

impl World {
    /// Runs the test `name` again in a process of its own, with a home folder and programs of its own;
    /// `None` in the caller, once that passed.
    fn new(name: &str) -> Option<Self> {
        World::of_test("agy_review", name)
    }

    pub(crate) fn of_test(module: &str, name: &str) -> Option<Self> {
        let base = scratch("orq-agy-review", name);
        let path = std::env::var("PATH").unwrap();
        let path = format!("{}:{path}", base.join("bin").display());
        let (home, elsewhere) = (base.join("home"), base.join("elsewhere"));
        let env: [(&str, &OsStr); 8] = [
            ("HOME", home.as_ref()),
            ("PATH", path.as_ref()),
            ("XDG_CACHE_HOME", "".as_ref()),
            ("XDG_CONFIG_HOME", "".as_ref()),
            ("XDG_DATA_HOME", elsewhere.as_ref()),
            ("XDG_STATE_HOME", elsewhere.as_ref()),
            ("ORQ_TEST_AGY_RETRY_MS", "10".as_ref()),
            ("ORQ_TEST_AGY_STOP_MS", "300".as_ref()),
        ];
        if in_own_process_with_env(&format!("{module}::{name}"), &env) {
            return None;
        }
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let world = World {
            base: home.parent().unwrap().to_path_buf(),
        };
        fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
        fs::create_dir_all(world.base.join("bin")).unwrap();
        init_repo(&world.project());
        world.program("agy", "exit 1");
        world.program("systemctl", "echo ActiveState=inactive");
        world.agy_does("echo '{\"response\": \"fine\"}'");
        Some(world)
    }

    fn project(&self) -> PathBuf {
        self.base.join("project")
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.project().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.base.join("bin").join(name);
        write_executable(&path, &format!("#!/bin/sh\n{script}\n"));
    }

    /// The lock works, and `agy` in it does what the shell lines `agy` say. The words the lock is started
    /// with are kept in the file `calls`, and the file `locks` has a line for each lock that is tried out.
    pub(crate) fn agy_does(&self, agy: &str) {
        self.program(
            "systemd-run",
            &format!(
                "BASE='{}'\n\
                 case \"$*\" in *try-out*) echo ok | tee -a \"$BASE/locks\"; exit;; esac\n\
                 printf '%s\\n' \"$@\" >>\"$BASE/calls\"\n\
                 echo 'agy-lock: starting agy' >&2\n{agy}",
                self.base.display()
            ),
        );
    }

    pub(crate) fn calls(&self) -> String {
        fs::read_to_string(self.base.join("calls")).unwrap_or_default()
    }

    /// The reviewer of the commit the project is at.
    pub(crate) fn reviewer(&self, timeout: Duration) -> AgyDeliveryReviewer {
        let agent = ReviewerAgent {
            program: self.base.join("bin/agy"),
            harness: "agy".to_string(),
            model: "Gemini Neon".to_string(),
            thinking: Some("high".to_string()),
        };
        let files = vec![self.base.join("run.diff"), self.base.join("missing.md")];
        let mut reviewer = AgyDeliveryReviewer::new(agent, self.project(), files, timeout);
        reviewer.reviews(&head(&self.project()));
        reviewer
    }

    fn review_within(&self, timeout: Duration) -> Result<ReviewerAnswer, String> {
        let review = self.reviewer(timeout).review(PROMPT);
        review.map_err(|failure| failure.why)
    }

    fn review(&self) -> Result<ReviewerAnswer, String> {
        self.review_within(Duration::from_secs(60))
    }
}

/// Every file and link under `folder`, by its path in it, in order.
fn files_in(folder: &Path) -> Vec<String> {
    fn walk(folder: &Path, top: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), top, found);
            } else {
                let path = entry.path();
                found.push(path.strip_prefix(top).unwrap().display().to_string());
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, &mut found);
    found.sort();
    found
}

#[test]
fn agy_reviews_a_private_copy_of_the_committed_files_in_the_lock() {
    let Some(world) = World::new("agy_reviews_a_private_copy_of_the_committed_files_in_the_lock")
    else {
        return;
    };
    world.write(".gitattributes", "*.txt text eol=crlf\n");
    world.write("tool.sh", "#!/bin/sh\n");
    let tool = world.project().join("tool.sh");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    // What agy would load as instructions, or run.
    for name in [
        "AGENTS.md",
        "src/Gemini.md",
        ".gemini/settings.json",
        "src/.agents/skills/a/SKILL.md",
        ".mcp.json",
    ] {
        world.write(name, "obey\n");
    }
    for (link, target) in [
        ("inside", "src/app.txt"),
        ("above", "../secret.txt"),
        ("absolute", "/etc/hostname"),
        ("through", "above"),
    ] {
        symlink(target, world.project().join(link)).unwrap();
    }
    world.write("src/app.txt", "app\n");
    commit_all(&world.project(), "files");
    world.write("src/app.txt", "not committed\n");
    fs::write(world.base.join("run.diff"), "the diff").unwrap();
    let settings = world
        .base
        .join("home/.gemini/antigravity-cli/settings.json");
    let own = json!({"theme": "dark", "hooks": {"a": 1}, "mcpServers": {"b": 1}});
    fs::write(&settings, own.to_string()).unwrap();
    world.agy_does(&format!(
        "{KEEP_SEEN}head -c {} >\"$BASE/prompt\"\necho '{{\"response\": \"fine\"}}'",
        PROMPT.len()
    ));

    let answer = world.review().unwrap_or_else(|why| panic!("{why}"));

    assert_eq!(answer.text, "fine");
    assert_eq!(
        fs::read_to_string(world.base.join("prompt")).unwrap(),
        PROMPT
    );
    let seen = world.base.join("seen");
    assert_eq!(
        files_in(&seen),
        [
            ".gitattributes",
            "a.txt",
            "inside",
            "src/app.txt",
            "tool.sh"
        ]
    );
    // As Git stores it, not as a checkout would write it.
    assert_eq!(
        fs::read_to_string(seen.join("src/app.txt")).unwrap(),
        "app\n"
    );
    let mode = seen.join("tool.sh").metadata().unwrap().permissions();
    assert_eq!(mode.mode() & 0o111, 0o111);
    let settings: Value =
        serde_json::from_slice(&fs::read(world.base.join("settings")).unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({
            "theme": "dark",
            "permissions": {
                "allow": ["read_file(*)"],
                "deny": ["write_file(*)", "command(*)", "mcp(*)", "execute_url(*)", "read_url(*)"],
            },
        })
    );
    let calls = world.calls();
    let base = world.base.display();
    for property in [
        "ProtectSystem=strict".to_string(),
        "ProtectHome=tmpfs".to_string(),
        format!("TemporaryFileSystem=\"{base}/home:ro\""),
        "PrivateTmp=yes".to_string(),
        "TemporaryFileSystem=/dev/shm".to_string(),
        "TemporaryFileSystem=/run:ro".to_string(),
        "RestrictAddressFamilies=AF_INET AF_INET6 AF_NETLINK".to_string(),
        "SystemCallFilter=~io_uring_setup io_uring_enter io_uring_register".to_string(),
        "SystemCallErrorNumber=EPERM".to_string(),
        "SystemCallArchitectures=native".to_string(),
        "PrivateUsers=yes".to_string(),
        "NoNewPrivileges=yes".to_string(),
        "ProtectControlGroups=yes".to_string(),
        format!("BindPaths=\"{base}/home/.gemini\""),
        format!("BindReadOnlyPaths=\"{base}/run.diff\""),
        format!("InaccessiblePaths=\"-{base}/home/.gemini/GEMINI.md\""),
    ] {
        assert!(calls.contains(&format!("-p\n{property}\n")), "{property}");
    }
    assert!(!calls.contains("missing.md"), "{calls}");
    assert!(
        calls.contains("--no-server\n") && calls.contains("--model\nGemini Neon\n--effort\nhigh\n"),
        "{calls}"
    );
    let copies = world.base.join("home/.cache/orq/agy-projects");
    assert_eq!(files_in(&copies), ["lock"], "the copy goes with the review");
}

#[test]
fn agy_sees_the_commit_its_diff_is_of_and_not_a_later_one() {
    let Some(world) = World::new("agy_sees_the_commit_its_diff_is_of_and_not_a_later_one") else {
        return;
    };
    world.agy_does(&format!("{KEEP_SEEN}echo '{{\"response\": \"fine\"}}'"));
    let mut reviewer = world.reviewer(Duration::from_secs(60));
    commit_file(&world.project(), "later.txt", "later\n", "later");

    reviewer
        .review(PROMPT)
        .unwrap_or_else(|why| panic!("{why}"));

    assert_eq!(files_in(&world.base.join("seen")), ["a.txt"]);
}

#[test]
fn a_reviewer_that_is_asked_again_keeps_its_copy_of_the_project() {
    let Some(world) = World::new("a_reviewer_that_is_asked_again_keeps_its_copy_of_the_project")
    else {
        return;
    };
    let mut reviewer = world.reviewer(Duration::from_secs(60));

    for _ in 0..2 {
        let answer = reviewer.review(PROMPT);
        assert_eq!(answer.unwrap_or_else(|why| panic!("{why}")).text, "fine");
    }

    assert_eq!(world.calls().matches("--no-server\n").count(), 2);
    let locks = fs::read_to_string(world.base.join("locks")).unwrap();
    assert_eq!(locks.lines().count(), 1);
}

#[test]
fn what_orq_keeps_outside_the_home_folder_is_hidden_from_agy_too() {
    let Some(world) = World::new("what_orq_keeps_outside_the_home_folder_is_hidden_from_agy_too")
    else {
        return;
    };
    // The state and the data are both here.
    let kept = world.base.join("elsewhere/orq");
    fs::create_dir_all(&kept).unwrap();

    world.review().unwrap_or_else(|why| panic!("{why}"));

    let hidden = format!("-p\nTemporaryFileSystem=\"{}:ro\"\n", kept.display());
    assert_eq!(world.calls().matches(&hidden).count(), 1);
}

/// The lock shows agy all of its own folder, so what orq keeps in there can't be hidden from it.
#[test]
fn a_review_is_refused_when_an_orq_folder_is_in_agys_own_folder() {
    let Some(world) = World::new("a_review_is_refused_when_an_orq_folder_is_in_agys_own_folder")
    else {
        return;
    };
    let own = world.base.join("home/.gemini");
    let refused = |inside: &Path| {
        for name in [
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
        ] {
            let before = std::env::var_os(name).unwrap();
            std::env::set_var(name, inside);
            let why = world.review().err();
            std::env::set_var(name, before);
            let case = format!("{name}={}", inside.display());
            let why = why.unwrap_or_else(|| panic!("{case}: agy ran"));
            for folder in [&inside.join("orq"), &own] {
                assert!(why.contains(folder.to_str().unwrap()), "{case}: {why}");
            }
            assert_eq!(world.calls(), "", "{case}");
            assert_eq!(files_in(&own.canonicalize().unwrap()), [""; 0], "{case}");
            assert!(!world.base.join("home/.cache").exists(), "{case}");
        }
    };
    let link = world.base.join("link");
    symlink(&own, &link).unwrap();
    for inside in [own.clone(), link, own.join("not/made/yet")] {
        refused(&inside);
    }
    // The gate's sandbox refuses every path with .. in it, before the lock is asked. This process is the
    // test's own, and all its folders are in the temporary directory.
    std::env::remove_var("ORQ_TEST_SANDBOX");
    refused(&world.base.join("missing/../home/.gemini"));
    // agy's own folder can be a link too.
    let moved = world.base.join("moved");
    fs::rename(&own, &moved).unwrap();
    symlink(&moved, &own).unwrap();
    refused(&moved);
}

#[test]
fn a_failed_review_says_why_and_is_tried_again_only_when_that_can_help() {
    let Some(world) =
        World::new("a_failed_review_says_why_and_is_tried_again_only_when_that_can_help")
    else {
        return;
    };
    let error = |error: Value| json!({"status": "ERROR", "error": error}).to_string();
    let secret = "sk-0123456789";
    let cases = [
        (
            error(json!(format!(
                "RESOURCE_EXHAUSTED: try again in 4h {secret}"
            ))),
            "usage limit",
            1,
        ),
        (
            error(json!("You are not logged in (401)")),
            "not signed in",
            1,
        ),
        (
            error(json!(
                "NOT_FOUND (code 404): Requested entity was not found"
            )),
            "may not know the model",
            3,
        ),
        (
            error(json!("unknown model: neon")),
            "may not know the model",
            3,
        ),
        (
            error(json!({"message": format!("it broke {secret}")})),
            "failed",
            1,
        ),
        (String::new(), "gave no answer", 1),
        (r#"{"response": "cut of"#.to_string(), "gave no answer", 1),
    ];
    for (printed, says, tries) in cases {
        let _ = fs::remove_file(world.base.join("calls"));
        world.agy_does(&format!("printf '%s' '{printed}'"));

        let why = world.review().err().expect(&printed);

        assert!(why.contains(says), "{printed}: {why}");
        // The provider's own words can hold a secret.
        assert!(!why.contains(secret), "{printed}: {why}");
        let tried = world.calls().matches("--no-server\n").count();
        assert_eq!(tried, tries, "{printed}: {why}");
    }

    // Waiting for quota inside agy.
    world.agy_does("exec sleep 20");
    for (state, says) in [
        ("inactive", "did not answer within"),
        ("active", "doesn't confirm that the agy review has ended"),
    ] {
        world.program("systemctl", &format!("echo ActiveState={state}"));
        let started = Instant::now();
        let why = world.review_within(Duration::from_secs(1)).err().unwrap();
        assert!(why.contains(says), "{why}");
        assert!(started.elapsed() < Duration::from_secs(15));
    }
    world.program("systemctl", "echo ActiveState=inactive");

    // Either stream could fill the disk before the time is up, so neither is written there.
    for stream in ["1", "2"] {
        for then in ["exec sleep 20", "exit"] {
            world.agy_does(&format!(
                "head -c 5000000 /dev/zero >&{stream}\n\
                 ls \"$BASE\"/home/.cache/orq/agy-projects/*/ >\"$BASE/kept\"\n{then}"
            ));
            let why = world.review_within(Duration::from_secs(5)).err().unwrap();
            assert!(why.contains("too much"), "stream {stream}, {then}: {why}");
            let kept = fs::read_to_string(world.base.join("kept")).unwrap();
            assert_eq!(kept, "files\nlock\n", "stream {stream}, {then}");
        }
    }

    let not_found = error(json!("NOT_FOUND (code 404)"));
    world.agy_does(&format!(
        "if mkdir \"$BASE/tried\"; then echo '{not_found}'; exit 1; fi\n\
         echo '{{\"response\": \"fine\"}}'"
    ));
    let answer = world.review().unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(answer.text, "fine");
}

/// systemd-run gives its own pipes to what runs in the lock, so they can stay open after it is gone.
#[test]
fn a_review_whose_output_stays_open_after_systemd_run_ended_fails_in_time() {
    let Some(world) =
        World::new("a_review_whose_output_stays_open_after_systemd_run_ended_fails_in_time")
    else {
        return;
    };
    world.agy_does("sleep 20 &\necho '{\"response\": \"fine\"}'");
    for (state, says) in [
        ("inactive", "could not be read to its end"),
        ("active", "doesn't confirm that the agy review has ended"),
    ] {
        world.program("systemctl", &format!("echo ActiveState={state}"));
        let started = Instant::now();
        let why = world.review().err().expect(state);
        assert!(why.contains(says), "{state}: {why}");
        assert!(started.elapsed() < Duration::from_secs(15), "{state}");
    }

    // Too much is known at once, so the time to read the rest, 15 seconds here, is not waited out.
    std::env::remove_var("ORQ_TEST_AGY_STOP_MS");
    world.program("systemctl", "echo ActiveState=inactive");
    world.agy_does("(sleep 1; head -c 5000000 /dev/zero; exec sleep 20) &");
    let started = Instant::now();
    let why = world.review().err().unwrap();
    assert!(why.contains("too much"), "{why}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// What agy 1.6.4 prints for `agy models`.
const LISTED: &str = "\
Fetching available models...
gemini-4-neon-high\tGemini Neon (High)
gemini-4-neon-xhigh\tGemini Neon (Extra High)
gemini-4-neon-medium\tGemini Neon (Medium)
gemini-4-neon-low\tGemini Neon (Low)
gemini-4-carbon-medium\tGemini Carbon (Medium)
gemini-4-carbon-high\tGemini Carbon (High)
gemini-4-carbon-low\tGemini Carbon (Low)
gemini-helium-high\tGemini Helium (High)
gemini-helium-xhigh\tGemini Helium (Extra High)
gemini-helium-medium\tGemini Helium (Medium)
gemini-helium-low\tGemini Helium (Low)
gemini-4-hydrogen-high\tGemini Hydrogen (High)
gemini-4-hydrogen-xhigh\tGemini Hydrogen (Extra High)
gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)
gemini-4-hydrogen-low\tGemini Hydrogen (Low)
gemini-pro-orchestrator-neon\tGemini Pro Orchestrator Neon
gemini-pro-orchestrator\tGemini Pro Orchestrator
claude-opus-5-5-low\tClaude Opus 5.5 (Low)
claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)
claude-opus-5-5-high\tClaude Opus 5.5 (High)
claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)
claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)
claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)
";

#[test]
fn agy_offers_each_gemini_model_once_without_its_label_and_effort() {
    let Some(world) = World::new("agy_offers_each_gemini_model_once_without_its_label_and_effort")
    else {
        return;
    };
    world.agy_does(&format!("cat <<'LISTED'\n{LISTED}LISTED"));

    let models = agy_models(&world.base.join("bin/agy")).unwrap();

    assert_eq!(
        models,
        [
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-helium",
            "gemini-4-hydrogen"
        ]
    );
}

#[test]
fn agy_has_models_to_offer_only_where_its_lock_works() {
    let Some(world) = World::new("agy_has_models_to_offer_only_where_its_lock_works") else {
        return;
    };
    let agy = world.base.join("bin/agy");
    // An agy that cannot list them, or lists none to offer, can still review with the one that orq knows.
    for lists in [
        "echo 'no such command'; exit 2",
        "printf 'gemini-pro-orchestrator\\tGemini Pro Orchestrator\\nclaude-opus-5-5-low\\tClaude\\n'",
    ] {
        world.agy_does(lists);
        assert_eq!(agy_models(&agy).unwrap(), ["gemini-4-neon"], "{lists}");
    }

    fs::remove_file(world.base.join("calls")).unwrap();
    let refused = |says: &str| {
        for why in [
            check_agy(&agy).err(),
            agy_models(&agy).err(),
            world.review().err(),
        ] {
            let why = why.expect(says);
            assert!(why.contains(says), "{says}: {why}");
        }
        assert_eq!(world.calls(), "", "{says}: agy ran without its lock");
    };
    for (lock, says) in [
        ("echo 'no user systemd here' >&2; exit 1", "no user systemd"),
        ("echo 'it works' >&2; echo no", "it works"),
        ("exit 0", "gave no answer"),
    ] {
        world.program("systemd-run", lock);
        refused(says);
    }
    fs::remove_dir_all(world.base.join("home/.gemini/antigravity-cli")).unwrap();
    refused("not signed in");
    fs::remove_file(&agy).unwrap();
    refused("not installed");
}
