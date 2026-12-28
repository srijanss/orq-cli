//! What several of these test files set up in the same way, written once.
//!
//! Each helper does one job. A file whose setup really differs keeps its own helper, and what matters
//! to a test's result (the ledger, the agent, the settings, the provider's answers) stays in the file.

use std::ffi::{OsStr, OsString};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_core::project_settings::{Delivery, ProjectSettings, SaveOutcome};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::RunStore;
use orq_test_support::{
    git, process_temp_dir, sandboxed_command, write_executable, FakeAgent, FakeProvider,
    FakeProviderBuilder, GitFixture,
};

pub const PR_URL: &str = "https://github.example/o/r/pull/7";
pub const MR_URL: &str = "https://gitlab.example/o/r/-/merge_requests/3";

/// For [`agent_script`]: the session that is asked to repair a failed gate does nothing.
pub const SKIP_GATE_FIX: &str = "case \"$*\" in *'local gate failed'*) exit 0;; esac";

/// For a project's `.orq.toml`: two profiles of claude and one of pi.
pub const PROFILES: &str = "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[models.slow-claude]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.team-pi]\nharness = \"pi\"\nmodel = \"team/model\"\n";

/// A `gh` with no pull request yet, that creates and then shows [`PR_URL`].
pub fn github() -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
}

/// A `glab` with no merge request yet, that creates and then shows [`MR_URL`].
pub fn gitlab() -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(&["mr", "list"], "[]\n")
        .reply(&["mr", "create"], &format!("{MR_URL}\n"))
        .reply(
            &["mr", "view"],
            &format!("{{\"iid\":3,\"web_url\":\"{MR_URL}\"}}\n"),
        )
}

/// An agent that commits `feature.txt` with the text `done`.
pub fn committing_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build()
}

/// Writes the program `path` (such as `<bin>/claude`), which runs the shell line `first` and then
/// becomes `agent`. Creates the folder it is in.
pub fn agent_script(path: &Path, first: &str, agent: &FakeAgent) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_executable(
        path,
        &format!(
            "#!/bin/sh\n{first}\nexec '{}' \"$@\"\n",
            agent.path().display()
        ),
    );
}

/// This process's PATH with `dirs` in front of it.
pub fn path_with(dirs: &[PathBuf]) -> OsString {
    let path = std::env::var_os("PATH").unwrap();
    std::env::join_paths(dirs.iter().cloned().chain(std::env::split_paths(&path))).unwrap()
}

/// The program `name` on this process's PATH.
pub fn real_program(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} is not on PATH"))
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn stderr(output: &Output) -> String {
    text(&output.stderr)
}

/// Everything the command printed: its stdout, then its stderr.
pub fn printed(output: &Output) -> String {
    text(&output.stdout) + &text(&output.stderr)
}

/// The commit `dir` is on.
pub fn head_of(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

/// Commits what is staged, also when that is nothing.
pub fn commit(dir: &Path, message: &str) {
    let name = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let commit = ["commit", "--quiet", "--allow-empty", "-m", message];
    git(dir, &[&name[..], &commit[..]].concat());
}

/// The id orq gives the project in `repo`.
pub fn project_id(repo: &Path) -> String {
    let inspected = sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["project", "inspect", "--cwd"])
        .arg(repo)
        .output()
        .unwrap();
    assert!(inspected.status.success(), "{}", stderr(&inspected));
    let project: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
    project["id"].as_str().unwrap().to_string()
}

pub fn ledger_text(repo: &Path) -> String {
    std::fs::read_to_string(repo.join(".tdd-features.json")).unwrap()
}

pub fn ledger(repo: &Path) -> serde_json::Value {
    serde_json::from_str(&ledger_text(repo)).unwrap()
}

/// The status of the feature `name` in the ledger of `repo`.
pub fn status_of(repo: &Path, name: &str) -> String {
    let ledger = ledger(repo);
    let entry = ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["featureName"] == name)
        .unwrap();
    entry["status"].as_str().unwrap().to_string()
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !done() {
        assert!(
            started.elapsed().as_secs() < 60,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// `orq` with its config, data, state and cache folders under `home`.
pub fn orq_in(home: &Path) -> Command {
    let mut command = sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"));
    command
}

/// `orq run` of `repo` onto origin's main, with orq's folders under `home`.
pub fn run_in(repo: &Path, home: &Path, extra: &[&str]) -> Output {
    orq_in(home)
        .args(["run", "--repo"])
        .arg(repo)
        .args(["--remote", "origin", "--target", "main"])
        .args(extra)
        .output()
        .unwrap()
}

/// Whether orq recorded nothing in the state folder of `home`.
pub fn state_is_empty(home: &Path) -> bool {
    std::fs::read_dir(home.join("state"))
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(true)
}

/// `orq` with its folders beside `repo`, and the ledger the project itself names.
pub fn orq_beside(repo: &GitFixture) -> Command {
    let mut command = orq_in(&repo.root().with_extension("orq-home"));
    command.env_remove("TDD_FEATURES_PATH");
    command
}

/// `orq` with its state under `state_home`, run to its end.
pub fn orq_with_state(state_home: &Path, args: &[&str]) -> Output {
    sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(args)
        .env("XDG_STATE_HOME", state_home)
        .output()
        .unwrap()
}

/// A project whose `main` is pushed to a remote that is reached over a stand-in for ssh, and orq's own
/// folders for it, under `base`. The project has no ledger yet.
pub struct World {
    pub repo: GitFixture,
    pub remote: PathBuf,
    pub base: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub ssh: PathBuf,
}

impl World {
    /// `name` and `tag` name the world's folder, so no two tests may use the same pair.
    pub fn new(name: &str, tag: &str) -> Self {
        Self::of(GitFixture::new(), name, tag)
    }

    /// The world of a project that a test has already committed files to.
    pub fn of(repo: GitFixture, name: &str, tag: &str) -> Self {
        let remote = repo.add_bare_remote();
        git(repo.root(), &["branch", "-M", "main"]);
        git(repo.root(), &["push", "--quiet", "origin", "main"]);
        let url = format!("forge.example:{}", remote.display());
        git(repo.root(), &["remote", "set-url", "origin", &url]);
        let base = process_temp_dir().join(format!("{name}-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("config/orq")).unwrap();
        std::fs::create_dir_all(base.join("state")).unwrap();
        let ssh = base.join("ssh");
        write_executable(
            &ssh,
            "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
        );
        Self {
            repo,
            remote,
            config: base.join("config"),
            state: base.join("state"),
            ssh,
            base,
        }
    }

    /// Writes the project's `.orq/run.toml`.
    pub fn run_settings(&self, text: &str) {
        let dir = self.repo.root().join(".orq");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.toml"), text).unwrap();
    }

    /// `orq` in this world, on GitHub, with this PATH.
    pub fn orq(&self, path: &OsStr) -> Command {
        let mut command = orq_in(&self.base);
        command
            .env("ORQ_FORGE", "gh")
            .env("GIT_SSH_COMMAND", &self.ssh)
            .env("PATH", path);
        command
    }

    /// `orq run` of `feature` onto origin's main, with this PATH.
    pub fn run_feature(&self, path: &OsStr, feature: &str) -> Command {
        let mut command = self.orq(path);
        command
            .args(["run", "--repo"])
            .arg(self.repo.root())
            .args(["--feature", feature, "--remote", "origin"])
            .args(["--target", "main"]);
        command
    }

    /// Saves the project's delivery in this machine's orq.db, as the web saves it.
    pub fn save_delivery(&self, delivery: Delivery) {
        self.save_settings(&ProjectSettings {
            delivery,
            ..ProjectSettings::default()
        });
    }

    /// Saves the project's settings in this machine's orq.db, as the web saves them.
    pub fn save_settings(&self, settings: &ProjectSettings) {
        let mut store = Store::open(&self.roots().database()).unwrap();
        let root = std::fs::canonicalize(self.repo.root()).unwrap();
        let revision = store.project_settings(&root).unwrap().revision;
        assert!(matches!(
            store
                .save_project_settings(&root, revision, settings)
                .unwrap(),
            SaveOutcome::Saved { .. }
        ));
    }

    /// The world with `<base>/bin` and then `provider` in front of its PATH.
    pub fn with_provider(self, provider: FakeProvider) -> ProviderWorld {
        let path = path_with(&[self.base.join("bin"), provider.bin_dir()]);
        ProviderWorld {
            world: self,
            provider,
            path,
        }
    }

    pub fn store(&self) -> RunStore {
        RunStore::new(&self.state.join("orq"))
    }

    pub fn roots(&self) -> StorageRoots {
        let home = |name: &str| Some(self.base.join(name).display().to_string());
        let roots = StorageRoots::resolve(&|name| match name {
            "XDG_CONFIG_HOME" => home("config"),
            "XDG_DATA_HOME" => home("data"),
            "XDG_STATE_HOME" => home("state"),
            "XDG_CACHE_HOME" => home("cache"),
            _ => None,
        })
        .unwrap();
        roots.create_all().unwrap();
        roots
    }

    /// The id of the only run so far.
    pub fn only_run(&self) -> String {
        let mut runs = self.store().run_ids().unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
        runs.remove(0)
    }

    /// The id of the one run that carried `first` on.
    pub fn resumed_run(&self, first: &str) -> String {
        let mut runs = self.store().run_ids().unwrap();
        runs.retain(|run| run != first);
        assert_eq!(runs.len(), 1, "one run carried {first} on: {runs:?}");
        runs.remove(0)
    }

    /// The payload of every event of this kind, in all runs.
    pub fn payloads_of(&self, kind: &str) -> Vec<serde_json::Value> {
        let store = self.store();
        let runs = store.run_ids().unwrap();
        let events = runs.iter().flat_map(|run| store.events(run).unwrap());
        events
            .filter(|event| event.kind == kind)
            .map(|event| event.payload)
            .collect()
    }

    /// The run's events, each `stage:kind`.
    pub fn stage_events(&self, run_id: &str) -> Vec<String> {
        let events = self.store().events(run_id).unwrap();
        events
            .iter()
            .map(|e| format!("{}:{}", e.stage.as_deref().unwrap_or(""), e.kind))
            .collect()
    }

    /// Makes the gate pass, and ask each time for a pause at the run's next boundary. Returns the
    /// file that gets a line for each time the gate ran.
    pub fn pausing_gate(&self) -> PathBuf {
        self.gate_that_pauses("")
    }

    /// As [`World::pausing_gate`], but it asks for the pause only the first time it runs.
    pub fn gate_pausing_once(&self) -> PathBuf {
        self.gate_that_pauses("[ \"$(wc -l < \"$count\")\" -eq 1 ] && ")
    }

    /// Checks that `first`, the only run so far, paused after one run of the gate that
    /// [`World::pausing_gate`] made, which counted in `gate_runs`. Returns its id and the store.
    pub fn paused_run(&self, first: &Output, gate_runs: &Path) -> (String, RunStore) {
        assert_eq!(first.status.code(), Some(0), "{}", printed(first));
        let stdout = text(&first.stdout);
        let pause_log = std::fs::read_to_string(self.base.join("pause.log")).unwrap_or_default();
        assert!(
            stdout.contains("state: paused"),
            "{stdout}\npause: {pause_log}"
        );
        let gate_runs = std::fs::read_to_string(gate_runs).unwrap();
        assert_eq!(gate_runs.lines().count(), 1);
        (self.only_run(), self.store())
    }

    fn gate_that_pauses(&self, when: &str) -> PathBuf {
        let count = self.base.join("gate-runs");
        let script = self.base.join("gate.sh");
        write_executable(
            &script,
            &format!(
                "#!/bin/sh\ncount='{count}'\necho run >> \"$count\"\n{when}XDG_STATE_HOME='{state}' '{orq}' run pause \"$(ls '{state}/orq/runs')\" >'{log}' 2>&1\nexit 0\n",
                count = count.display(),
                orq = env!("CARGO_BIN_EXE_orq"),
                state = self.state.display(),
                log = self.base.join("pause.log").display()
            ),
        );
        self.run_settings(&format!(
            "gate = [\"{}\"]\nexplain_failures = false\n",
            script.display()
        ));
        count
    }
}

/// A [`World`] whose tests all start `orq` with the same PATH: the programs a test wrote to
/// `<base>/bin` (such as `claude`), then the provider's.
pub struct ProviderWorld {
    world: World,
    pub provider: FakeProvider,
    pub path: OsString,
}

impl Deref for ProviderWorld {
    type Target = World;

    fn deref(&self) -> &World {
        &self.world
    }
}

impl ProviderWorld {
    /// Runs `orq` in this world to its end.
    pub fn orq(&self, args: &[&str]) -> Output {
        self.world.orq(&self.path).args(args).output().unwrap()
    }

    /// Carries the run on to its end, without asking CI.
    pub fn resume(&self, run_id: &str) -> Output {
        let repo = self.repo.root().to_str().unwrap();
        self.orq(&[
            "run",
            "resume",
            run_id,
            "--yes",
            "--no-ci-check",
            "--repo",
            repo,
        ])
    }

    /// Asks the run to use `profile` for `role` from its next boundary on.
    pub fn switch(&self, run_id: &str, role: &str, profile: &str) {
        let repo = self.repo.root().to_str().unwrap();
        let out = self.orq(&[
            "run",
            "switch",
            run_id,
            "--role",
            role,
            "--profile",
            profile,
            "--repo",
            repo,
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
    }
}
