//! `[design] review = "session"`: an attended frontend run has its design reviewed by the person in its implement
//! session, so it runs no automated design rounds and needs no design reviewer. An unattended run keeps the rounds,
//! and `rounds` (the default) is as before.

use std::path::PathBuf;
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const PR_URL: &str = "https://github.example/o/r/pull/7";
/// Words of the session-review wording the implement session is given.
const WORDING: [&str; 3] = [
    ".orq-design/",
    "wait for their word before building the rest",
    "apply only what they choose",
];

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A repository with the frontend feature `home` and its package, `review` as its `[design] review` (none when
/// `None`), a passing gate, and a forge that takes the review request.
struct World {
    repo: GitFixture,
    home: PathBuf,
}

fn world(tag: &str, review: Option<&str>) -> World {
    world_in(tag, review, "prepared")
}

/// As [`world`], with `mode` as its `[design] mode`.
fn world_in(tag: &str, review: Option<&str>, mode: &str) -> World {
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    let home = orq_test_support::process_temp_dir().join(format!(
        "orq-design-in-session-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo.root())
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    };
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    let review = review
        .map(|r| format!("review = \"{r}\"\n"))
        .unwrap_or_default();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!("gate = [\"true\"]\nexplain_failures = false\n\n[design]\nstart_command = [\"false\"]\nmode = \"{mode}\"\n{review}\n[design.viewports]\ndesktop = \"400x300\"\ntablet = \"300x400\"\nmobile = \"200x400\"\n"),
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join("designs/home/references")).unwrap();
    std::fs::write(repo.root().join("designs/home/DESIGN.md"), "# Home\n").unwrap();
    std::fs::write(repo.root().join("designs/home/UX.md"), "# Home behaviour\n").unwrap();
    std::fs::write(
        repo.root().join("designs/home/RESPONSIVE.md"),
        "# Home at each width\n",
    )
    .unwrap();
    std::fs::write(
        repo.root().join("designs/home/tokens.css"),
        ":root { --ink: #111; }\n",
    )
    .unwrap();
    for (name, width, height) in [
        ("desktop", 400, 300),
        ("tablet", 300, 400),
        ("mobile", 200, 400),
    ] {
        std::fs::write(
            repo.root()
                .join(format!("designs/home/references/{name}.png")),
            png(width, height),
        )
        .unwrap();
    }
    std::fs::write(repo.root().join(".gitignore"), ".tdd-session.log\n").unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("home", "pending")]);
    git(&["add", "-A"]);
    git(&["commit", "--quiet", "-m", "design package"]);
    git(&["branch", "-M", "main"]);
    git(&["push", "--quiet", "origin", "main"]);
    git(&[
        "remote",
        "set-url",
        "origin",
        &format!("forge.example:{}", remote.display()),
    ]);
    let ssh = home.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let w = World { repo, home };
    let kind = w
        .command()
        .args(["feature", "kind", "--repo"])
        .arg(w.repo.root())
        .args(["--id", "home", "frontend"])
        .output()
        .unwrap();
    assert!(kind.status.success(), "{}", text(&kind.stderr));
    w
}

impl World {
    fn command(&self) -> Command {
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("ORQ_CHROMIUM", self.home.join("no-chromium"))
            .env("ORQ_FORGE", "gh")
            .env("GIT_SSH_COMMAND", self.home.join("ssh"))
            .env_remove("HERDR_ACTIVE_PANE_CWD")
            .env_remove("TDD_FEATURES_PATH");
        command
    }

    /// This machine's storage, as `orq` run by [`World::command`] finds it.
    fn roots(&self) -> orq_core::storage::StorageRoots {
        let roots = orq_core::storage::StorageRoots::resolve(&|name| match name {
            "XDG_DATA_HOME" => Some(self.home.join("data").display().to_string()),
            "XDG_CONFIG_HOME" => Some(self.home.join("config").display().to_string()),
            "XDG_STATE_HOME" => Some(self.home.join("state").display().to_string()),
            "XDG_CACHE_HOME" => Some(self.home.join("cache").display().to_string()),
            _ => None,
        })
        .unwrap();
        roots.create_all().unwrap();
        roots
    }

    /// The project's design reviewer: a pi that fails whatever it is asked.
    fn design_reviewer(&self) {
        let roots = self.roots();
        let mut store = orq_core::store::Store::open(&roots.database()).unwrap();
        let root = std::fs::canonicalize(self.repo.root()).unwrap();
        let revision = store.project_settings(&root).unwrap().revision;
        let settings = orq_core::project_settings::ProjectSettings {
            design_reviewer: Some(orq_core::project_settings::ProjectAgent {
                harness: "pi".to_string(),
                model: "openai/gpt-6.1-sol".to_string(),
                effort: Some("medium".to_string()),
            }),
            ..Default::default()
        };
        store
            .save_project_settings(&root, revision, &settings)
            .unwrap();
    }

    /// `orq run` of `home` with `agent` as claude, `extra` arguments after the usual ones.
    fn run(&self, agent: &FakeAgent, extra: &[&str]) -> Output {
        let bin = self.home.join("bin");
        std::fs::write(
            bin.join("claude"),
            format!("#!/bin/sh\nexec '{}' \"$@\"\n", agent.path().display()),
        )
        .unwrap();
        std::fs::set_permissions(
            bin.join("claude"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        // As anything but the model listing, pi fails: a design round or preparer that runs it does not pass.
        let pi = "#!/bin/sh\nif [ \"$1\" = --list-models ]; then printf 'provider  model  context  max-out  thinking  images\\nopenai  gpt-6.1-sol  400K  128K  yes  yes\\n'; exit 0; fi\nexit 1\n";
        std::fs::write(bin.join("pi"), pi).unwrap();
        std::fs::set_permissions(
            bin.join("pi"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let provider = FakeProvider::builder()
            .reply(&["pr", "list"], "[]\n")
            .reply(&["pr", "create"], &format!("{PR_URL}\n"))
            .reply(
                &["pr", "view"],
                &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
            )
            .build();
        let mut dirs = vec![bin, provider.bin_dir()];
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        self.command()
            .args([
                "run",
                "--repo",
                self.repo.root().to_str().unwrap(),
                "--feature",
                "home",
                "--remote",
                "origin",
                "--target",
                "main",
                "--no-ci-check",
            ])
            .args(extra)
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .output()
            .unwrap()
    }

    /// Every event of every run, as JSON.
    fn events(&self) -> Vec<serde_json::Value> {
        let runs = self.home.join("state/orq/runs");
        let mut events = Vec::new();
        for dir in std::fs::read_dir(&runs).unwrap() {
            let text = std::fs::read_to_string(dir.unwrap().path().join("events.jsonl"))
                .unwrap_or_default();
            events.extend(
                text.lines()
                    .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()),
            );
        }
        events
    }

    fn run_id(&self) -> String {
        self.events()
            .iter()
            .find_map(|e| e["run_id"].as_str().map(str::to_string))
            .expect("a run")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("index.html", "<h1>Home</h1>\n")
        .commit("feat: the home page")
        .build()
}

fn ran_stage(events: &[serde_json::Value], stage: &str) -> bool {
    events
        .iter()
        .any(|e| e["type"] == "stage.started" && e["stage"] == stage)
}

/// A design review round started: its stage, or a round's verdict.
fn ran_design_round(events: &[serde_json::Value]) -> bool {
    ran_stage(events, "design_review") || events.iter().any(|e| e["type"] == "design_review")
}

#[test]
fn an_attended_frontend_run_with_session_review_freezes_the_package_tells_the_session_and_runs_no_design_round(
) {
    let w = world("session", Some("session"));
    w.design_reviewer();
    let agent = agent();

    let out = w.run(&agent, &[]);

    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(text(&out.stdout).contains("state: review_ready"), "{all}");
    assert!(
        all.contains("Design reviewed in the session"),
        "the report says so: {all}"
    );
    let manifest = w
        .home
        .join("state/orq/logs")
        .join(w.run_id())
        .join("design/manifest.json");
    assert!(manifest.is_file(), "the package is frozen: {all}");
    let implement = agent.first_run().expect("the implement session ran").args;
    let prompt = implement.last().unwrap();
    assert!(
        prompt.contains("implement-and-review home "),
        "the session runs the code review: {prompt}"
    );
    for words in WORDING {
        assert!(prompt.contains(words), "{words}: {prompt}");
    }
    let events = w.events();
    assert!(ran_stage(&events, "verify"), "the gate runs: {events:?}");
    assert!(!ran_design_round(&events), "no design round: {events:?}");
    assert!(
        !events.iter().any(|e| e["type"] == "design_correction"),
        "no correction round: {events:?}"
    );
}

#[test]
fn an_attended_session_run_starts_without_a_design_reviewer_and_freezes_the_package_as_supplied() {
    // Infer mode would run the preparer, which falls back to the design reviewer: with neither, none runs.
    let w = world_in("no-reviewer", Some("session"), "infer");
    let agent = agent();

    let out = w.run(&agent, &[]);

    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(text(&out.stdout).contains("state: review_ready"), "{all}");
    assert!(!all.contains("set a design reviewer in Settings"), "{all}");
    let logs = w.home.join("state/orq/logs").join(w.run_id());
    assert!(
        logs.join("design/manifest.json").is_file(),
        "the package is frozen: {all}"
    );
    assert!(
        !logs.join("design/preparer.log").exists(),
        "no preparer ran: {all}"
    );
    assert!(!ran_design_round(&w.events()), "{all}");
}

#[test]
fn the_same_session_run_unattended_keeps_the_design_rounds_and_its_report_says_so() {
    let w = world("unattended", Some("session"));
    w.design_reviewer();
    let agent = agent();

    let out = w.run(&agent, &["--unattended"]);

    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    let events = w.events();
    assert!(ran_design_round(&events), "the rounds run: {all}");
    assert!(
        all.contains("an unattended run keeps them"),
        "the report says so: {all}"
    );
    assert!(!all.contains("Design reviewed in the session"), "{all}");
    let prompt = agent
        .first_run()
        .expect("the implement session ran")
        .args
        .last()
        .unwrap()
        .clone();
    assert!(
        !WORDING[1..].iter().any(|words| prompt.contains(words)),
        "{prompt}"
    );
}

#[test]
fn with_rounds_or_no_setting_an_attended_run_runs_the_design_rounds_as_before() {
    for (tag, review) in [("rounds", Some("rounds")), ("default", None)] {
        let w = world(tag, review);
        w.design_reviewer();
        let agent = agent();

        let out = w.run(&agent, &[]);

        let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
        assert!(
            ran_design_round(&w.events()),
            "{tag}: the rounds run: {all}"
        );
        assert!(!all.contains("Design reviewed in"), "{tag}: no note: {all}");
        let prompt = agent
            .first_run()
            .expect("the implement session ran")
            .args
            .last()
            .unwrap()
            .clone();
        assert!(
            !WORDING[1..].iter().any(|words| prompt.contains(words)),
            "{tag}: {prompt}"
        );

        // Without a design reviewer, the run is refused as before.
        let bare = world(&format!("{tag}-bare"), review);
        let out = bare.run(&agent, &[]);
        let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
        assert!(
            all.contains("set a design reviewer in Settings"),
            "{tag}: {all}"
        );
    }
}

#[test]
fn the_design_review_saved_in_the_web_settings_is_what_an_attended_run_reviews_with() {
    let w = world("web", None);
    // The web finds the project in its scan folder, here as a linked worktree of it.
    let scan = w.home.join("code");
    std::fs::create_dir_all(&scan).unwrap();
    let add = Command::new("git")
        .arg("-C")
        .arg(w.repo.root())
        .args(["worktree", "add", "--quiet", "--detach"])
        .arg(scan.join("alpha"))
        .output()
        .unwrap();
    assert!(add.status.success(), "{}", text(&add.stderr));
    let roots = w.roots();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let provider = orq_remote::projects::StoreProjects::new(roots.clone(), scan);
    let request = orq_core::remote_inbox::Request {
        method: "POST",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let body = serde_json::json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "design_review": "session", "revision": 0});
    let config = orq_core::remote_inbox::RemoteConfig {
        token: "tok".into(),
    };
    let saved = orq_core::remote_inbox::handle_with_body(
        &roots,
        &config,
        "server-project",
        "server",
        &request,
        body.to_string().as_bytes(),
        &provider,
    );
    assert_eq!(saved.status, 200, "{}", saved.body);

    let agent = agent();
    let out = w.run(&agent, &[]);

    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(
        text(&out.stdout).contains("state: review_ready"),
        "without a design reviewer: {all}"
    );
    assert!(all.contains("Design reviewed in the session"), "{all}");
    assert!(!ran_design_round(&w.events()), "{all}");
}

/// A PNG of `width` by `height` black pixels.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for _ in 0..height {
        raw.push(0u8);
        raw.extend(std::iter::repeat_n(0u8, width as usize * 3));
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &stored_zlib(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend(data);
    out.extend(&body);
    out.extend(crc32(&body).to_be_bytes());
}

/// `raw` as a zlib stream of stored (uncompressed) blocks.
fn stored_zlib(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        out.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend(*block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
