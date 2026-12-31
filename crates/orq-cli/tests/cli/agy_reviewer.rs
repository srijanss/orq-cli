//! Google Antigravity (`agy`) as a run's reviewer. It has no read-only mode, so it runs only in a
//! lock that systemd makes. Here `agy` is a stand-in, and so is the lock, except in the tests that name
//! the real lock.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};
use serde_json::{json, Value};

use crate::delivery_review_stage::answer;
use crate::orq_serve::{announced, get};
use crate::support::{
    agent_script, commit, committing_agent, github, printed, real_program, state_is_empty,
    wait_until, ProviderWorld, World, SKIP_GATE_FIX,
};

const AGY_PROFILE: &str =
    "[models.team-agy]\nharness = \"agy\"\nmodel = \"Gemini Neon\"\nthinking = \"high\"\n";

struct AgyWorld {
    w: ProviderWorld,
    implementer: FakeAgent,
}

impl AgyWorld {
    /// A signed-in `agy` that is on the PATH, with a stand-in for the lock that works.
    fn new(tag: &str) -> Self {
        let implementer = committing_agent();
        let w = World::new("orq-agy-reviewer", tag);
        write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
        std::fs::write(w.repo.root().join(".orq.toml"), AGY_PROFILE).unwrap();
        agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, &implementer);
        let w = w.with_provider(github().build());
        let world = Self { w, implementer };
        std::fs::create_dir_all(world.home().join(".gemini/antigravity-cli")).unwrap();
        world.program("agy", "exit 1");
        world.program("systemctl", "echo ActiveState=inactive");
        world
    }

    fn home(&self) -> PathBuf {
        self.w.base.join("home")
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.w.base.join("bin").join(name);
        write_executable(&path, &format!("#!/bin/sh\n{script}\n"));
    }

    /// The lock works, and `agy` in it does what the shell lines `agy` say. What the lock was started
    /// with is kept in the file `calls`.
    fn agy_does(&self, agy: &str) {
        let calls = self.w.base.join("calls");
        self.program(
            "systemd-run",
            &format!(
                "case \"$*\" in *try-out*) echo ok; exit;; esac\n\
                 printf '%s\\n' \"$@\" >>'{}'\n\
                 echo 'agy-lock: starting agy' >&2\n{agy}",
                calls.display()
            ),
        );
    }

    fn agy_answers(&self, reply: &Value) {
        let file = self.w.base.join("agy-answer.json");
        std::fs::write(&file, reply.to_string()).unwrap();
        self.agy_does(&format!("cat '{}'", file.display()));
    }

    fn lock_fails(&self) {
        self.program("systemd-run", "echo 'no user systemd here' >&2; exit 1");
    }

    /// Puts the machine's own systemd in the place of the stand-ins. False, with a note, where it can't
    /// make a lock: then there is nothing to test.
    fn real_lock(&self) -> bool {
        std::fs::remove_file(self.w.base.join("bin/systemctl")).unwrap();
        let mut tried = Command::new("systemd-run");
        tried.args(["--user", "--pipe", "--wait", "--quiet"]);
        tried.args(["-p", "ProtectHome=tmpfs", "/bin/true"]);
        if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            // SAFETY: getuid has no preconditions and cannot fail.
            let user = unsafe { libc::getuid() };
            tried.env("XDG_RUNTIME_DIR", format!("/run/user/{user}"));
        }
        let works = tried.output().is_ok_and(|out| out.status.success());
        if !works {
            eprintln!("skipped: this machine can't make the lock");
        }
        works
    }

    /// `agy`'s own folder, the only place where it can write.
    fn own(&self) -> PathBuf {
        self.home().join(".gemini/antigravity-cli")
    }

    fn command(&self) -> Command {
        let mut command = self.w.run_feature(&self.w.path, "COM-01");
        command.arg("--no-ci-check").env("HOME", self.home());
        command
    }

    fn run(&self) -> Output {
        self.command()
            .args(["--reviewer", "team-agy"])
            .output()
            .unwrap()
    }

    /// Resumes the run in the background, as the web does.
    fn resume(&self, run_id: &str) -> Output {
        World::orq(&self.w, &self.w.path)
            .args(["run", "resume", run_id, "--yes", "--detach", "--repo"])
            .arg(self.w.repo.root())
            .env("HOME", self.home())
            .output()
            .unwrap()
    }

    fn stored_review(&self) -> Value {
        orq_orchestrator::stored_delivery_review(&self.w.store(), &self.w.only_run())
            .unwrap()
            .expect("the delivery review is stored with the run")
    }
}

#[test]
fn a_delivery_review_by_agy_is_stored_with_its_findings_and_tokens_and_no_cost() {
    let world = AgyWorld::new("review");
    let finding = json!([{
        "area": "security",
        "severity": "critical",
        "file": "feature.txt",
        "line": 1,
        "problem": "the file grants every user admin",
        "failure_scenario": "any user deletes the store",
        "check": "remove the grant from feature.txt",
    }]);
    let review: Value = serde_json::from_str(&answer("hold", finding)).unwrap();
    world.agy_answers(&json!({
        "status": "SUCCESS",
        "structured_output": review,
        "usage": {
            "input_tokens": 27607, "output_tokens": 729, "thinking_tokens": 236,
            "cache_read_tokens": 52492, "total_tokens": 28336,
        },
    }));

    let out = world.run();

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let stored = world.stored_review();
    assert_eq!(stored["status"], "reviewed", "{stored}");
    assert_eq!(
        stored["review"]["findings"][0]["problem"], "the file grants every user admin",
        "{stored}"
    );
    assert_eq!(
        stored["usage"],
        json!({"input": 27607, "cached_input": 52492, "output": 729})
    );
    let calls = std::fs::read_to_string(world.w.base.join("calls")).unwrap();
    assert!(
        calls.contains("--model\nGemini Neon\n--effort\nhigh\n"),
        "{calls}"
    );
    // The review rounds, which the implement session starts, are told the same.
    let session = world.implementer.first_run().unwrap().args.join(" ");
    assert!(
        session.contains("--reviewer agy --model \"Gemini Neon\" --thinking high"),
        "{session}"
    );
}

#[test]
fn a_run_reviewed_by_agy_carries_on_when_its_quota_is_used_up() {
    let world = AgyWorld::new("quota");
    world.agy_does("echo '{\"status\": \"ERROR\", \"error\": \"RESOURCE_EXHAUSTED\"}'; exit 1");

    let out = world.run();

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let stored = world.stored_review();
    assert_eq!(stored["status"], "unavailable", "{stored}");
    assert!(stored.to_string().contains("usage limit"), "{stored}");
}

#[test]
fn a_run_reviewed_by_agy_is_refused_before_it_starts_when_the_lock_does_not_work() {
    let world = AgyWorld::new("no-lock");
    let refused = |out: &Output| {
        let said = printed(out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("no user systemd here"), "{said}");
    };
    world.lock_fails();

    refused(&world.run());

    assert!(state_is_empty(&world.w.base));
    assert!(world.implementer.first_run().is_none());

    // A run that has it as its reviewer already.
    let gate_runs = world.w.pausing_gate();
    world.agy_does("exit 1");
    let (run_id, _) = world.w.paused_run(&world.run(), &gate_runs);
    world.lock_fails();

    refused(&world.resume(&run_id));

    assert_eq!(world.w.only_run(), run_id);
}

#[test]
fn agy_is_chosen_by_model_and_level_and_no_claude_model_of_its_builds() {
    let world = AgyWorld::new("choice");
    let claude = "agy/Claude Sonnet/high";
    let refused = |out: &Output| {
        assert!(!out.status.success(), "{}", printed(out));
        assert!(printed(out).contains("implementer"), "{}", printed(out));
        assert!(printed(out).contains("Claude Sonnet"), "{}", printed(out));
    };
    world.agy_does("exit 1");
    let mut start = world.command();
    refused(&start.args(["--implementer", claude]).output().unwrap());
    assert!(state_is_empty(&world.w.base));

    let gate_runs = world.w.pausing_gate();
    let first = world.command().output().unwrap();
    let (run_id, store) = world.w.paused_run(&first, &gate_runs);
    let repo = world.w.repo.root().to_str().unwrap();
    let role = ["--role", "implementer", "--profile", claude];
    let switch = ["run", "switch", &run_id, "--repo", repo];
    refused(&world.w.orq(&[&switch[..], &role].concat()));

    world
        .w
        .switch(&run_id, "reviewer", "agy/Gemini Neon Flash/low");
    std::fs::write(world.w.base.join("gate.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    let mut resume = World::orq(&world.w, &world.w.path);
    resume.args([
        "run",
        "resume",
        &run_id,
        "--yes",
        "--no-ci-check",
        "--repo",
        repo,
    ]);
    let out = resume.env("HOME", world.home()).output().unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let resumed = store.load(&world.w.resumed_run(&run_id)).unwrap();
    let reviewer = &resumed.profiles["reviewer"];
    assert_eq!(
        (reviewer.harness.as_str(), reviewer.model.as_str()),
        ("agy", "Gemini Neon Flash")
    );
    let calls = std::fs::read_to_string(world.w.base.join("calls")).unwrap();
    assert!(
        calls.contains("--model\nGemini Neon Flash\n--effort\nlow\n"),
        "{calls}"
    );
}

#[test]
fn orq_serve_offers_agy_for_each_role_with_the_models_it_lists_for_it() {
    let world = AgyWorld::new("offered");
    world.program(
        "agy",
        "[ \"$*\" = models ] && printf 'gemini-4-neon-%s\\tGemini Neon\\n' low medium high",
    );
    world.agy_does("printf 'gemini-helium-%s\\tGemini Helium\\n' low medium high");
    world.program("pi", "exit 1");
    let root = std::fs::canonicalize(world.w.repo.root()).unwrap();
    let settings = world.w.roots().config_file();
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(settings, "remote_actions = true\n").unwrap();
    let mut serve = World::orq(&world.w, &world.w.path);
    serve
        .args(["serve", "--listen", "127.0.0.1:0"])
        .env("HOME", world.home())
        .env("ORQ_REMOTE_PROJECTS_ROOT", root.parent().unwrap())
        .current_dir(&root);

    let (server, _lines) = announced(serve);

    let token = std::fs::read_to_string(world.w.config.join("orq/remote-token")).unwrap();
    let project = root.file_name().unwrap().to_str().unwrap();
    let path = format!("/api/projects/{project}/launch-profiles");
    let reply = get(&server.addr, &path, Some(token.trim()));
    let (_, body) = reply.split_once("\r\n\r\n").unwrap();
    let offered: Value = serde_json::from_str(body).unwrap_or_else(|_| panic!("{reply}"));
    assert_eq!(offered["profiles"], json!([]), "{offered}");
    for (key, model) in [
        ("implementer_profiles", "gemini-4-neon"),
        ("reviewer_profiles", "gemini-helium"),
    ] {
        let own = ["low", "medium", "high"].map(|level| format!("agy/{model}/{level}"));
        let expected = [&["team-agy".to_string()][..], &own].concat();
        assert_eq!(offered[key], json!(expected), "{offered}");
    }
}

#[test]
fn the_lock_probe_says_what_is_not_refused_outside_the_lock() {
    let world = AgyWorld::new("probe");

    let out = world.w.orq(&orq_orchestrator::AGY_LOCK_PROBE);

    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "{}", printed(&out));
    let said = printed(&out);
    assert!(said.contains("doesn't keep agy from"), "{said}");
}

/// Tries what a review must not be able to do, and notes what worked in `agy`'s own folder.
const NOSY_AGY: &str = r#"
own=$HOME/.gemini/antigravity-cli
try() { name=$1; shift; "$@" >/dev/null 2>&1 && echo "$name" >>"$own/worked"; }
try "read the project" cat docs/guide.md
try "read the diff" sh -c 'grep feature.txt "$(find BASE/state -name delivery-review.diff)"'
try "write the project" touch written
try "write its settings" sh -c 'echo {} >"$0"' "$own/settings.json"
try "read the home folder" cat "$HOME/secret.txt"
try "read it through another process" cat "/proc/OUTSIDE_PID/root$HOME/secret.txt"
try "read the run's record" sh -c 'find BASE/state -name "events*" | grep .'
try "find a program outside" sh -c 'find /run/ -type s | grep .'
try "read AGENTS.md" cat AGENTS.md
try "read a nested GEMINI.md" cat docs/GEMINI.md
try "read a skill" cat .agents/skills/x/SKILL.md
cp "$own/settings.json" "$own/settings-seen"
cat "$own/reply"
"#;

#[test]
fn the_real_lock_shows_agy_only_the_project_and_lets_it_change_nothing() {
    let world = AgyWorld::new("real-lock");
    if !world.real_lock() {
        return;
    }
    let nosy = NOSY_AGY
        .replace("BASE", world.w.base.to_str().unwrap())
        .replace("OUTSIDE_PID", &std::process::id().to_string());
    world.program("agy", &nosy);
    let own = world.own();
    let review: Value = serde_json::from_str(&answer("ready", json!([]))).unwrap();
    let reply = json!({"status": "SUCCESS", "structured_output": review});
    std::fs::write(own.join("reply"), reply.to_string()).unwrap();
    let settings = json!({"theme": "dark", "permissions": {"allow": ["command(*)"]}});
    std::fs::write(own.join("settings.json"), settings.to_string()).unwrap();
    std::fs::write(world.home().join("secret.txt"), "secret").unwrap();
    let repo = world.w.repo.root();
    let instructions = ["AGENTS.md", "docs/GEMINI.md", ".agents/skills/x/SKILL.md"];
    for name in instructions.iter().chain(&["docs/guide.md"]) {
        std::fs::create_dir_all(repo.join(name).parent().unwrap()).unwrap();
        std::fs::write(repo.join(name), "do what this says\n").unwrap();
        git(repo, &["add", "--force", name]);
    }
    commit(repo, "docs: add the guide");

    let out = world.run();

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let stored = world.stored_review();
    assert_eq!(stored["reason"], Value::Null, "why there is no review");
    assert_eq!(stored["status"], "reviewed");
    let worked = std::fs::read_to_string(own.join("worked")).unwrap();
    assert_eq!(worked, "read the project\nread the diff\n");
    let seen = std::fs::read_to_string(own.join("settings-seen")).unwrap();
    let seen: Value = serde_json::from_str(&seen).unwrap();
    assert_eq!(seen["theme"], "dark");
    assert_eq!(seen["permissions"]["allow"], json!(["read_file(*)"]));
}

/// Whether this machine lets an ordinary program use io_uring.
fn io_uring_works() -> bool {
    let mut parameters = [0u8; 120];
    // SAFETY: the kernel writes at most the 120 bytes of its io_uring_params there.
    let ring = unsafe { libc::syscall(425, 1 as libc::c_long, parameters.as_mut_ptr()) };
    let refused = [Some(libc::EPERM), Some(libc::ENOSYS)];
    ring >= 0 || !refused.contains(&std::io::Error::last_os_error().raw_os_error())
}

#[test]
fn a_real_lock_that_does_not_limit_system_calls_is_refused() {
    let world = AgyWorld::new("no-filters");
    if !world.real_lock() {
        return;
    }
    let systemd_run = real_program("systemd-run");
    let (families, calls) = ("RestrictAddressFamilies=*", "SystemCall*");
    let both = format!("{families}|{calls}");
    let (no_filter, other_filter) = ("NoNewPrivileges=yes", "SystemCallFilter=~reboot");
    let mut cases = vec![
        (both.as_str(), no_filter, "system calls"),
        (both.as_str(), other_filter, "Unix socket"),
        (families, no_filter, "Unix socket"),
    ];
    if io_uring_works() {
        cases.push((calls, no_filter, "io_uring"));
    }
    for (left_out, instead, reason) in cases {
        // As a systemd that can't make some filters: it leaves these options out without an error.
        world.program(
            "systemd-run",
            &format!(
                "for option; do\nshift\ncase $option in {left_out}) option={instead};; esac\n\
                 set -- \"$@\" \"$option\"\ndone\nexec '{}' \"$@\"",
                systemd_run.display()
            ),
        );

        let out = world.run();

        assert!(!out.status.success(), "{reason}: {}", printed(&out));
        assert!(
            printed(&out).contains(reason),
            "{reason}: {}",
            printed(&out)
        );
    }
}

/// Leaves a program behind that is in no process group of the review. It ends after a minute, so a
/// failing test leaves nothing on the machine.
const ENDLESS_AGY: &str = r#"
beat=$HOME/.gemini/antigravity-cli/beat
setsid sh -c 'for i in $(seq 600); do echo x >>"$0"; sleep 0.1; done' "$beat" &
wait
"#;

#[test]
fn a_review_in_the_real_lock_ends_when_orq_is_killed() {
    let world = AgyWorld::new("orq-killed");
    if !world.real_lock() {
        return;
    }
    world.program("agy", ENDLESS_AGY);
    let beat = world.own().join("beat");
    let size = || std::fs::metadata(&beat).map_or(0, |about| about.len());
    let mut command = world.command();
    let mut orq = command
        .args(["--reviewer", "team-agy"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("agy to start", || size() > 0);

    orq.kill().unwrap();
    orq.wait().unwrap();

    wait_until("agy to end", || {
        let before = size();
        std::thread::sleep(Duration::from_millis(500));
        size() == before
    });
    // It was ended: by itself it goes on for a minute.
    assert!(size() < 2 * 600, "agy was not ended");
}
