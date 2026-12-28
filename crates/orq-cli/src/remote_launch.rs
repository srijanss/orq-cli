//! Starts runs for the web server: the same `orq run` the command line uses, checked first and then detached.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use orq_core::review_lifecycle::ProviderState;
use orq_remote::projects::{LaunchError, RunLauncher};

/// How long one `orq run` call may take before it is stopped.
const DEADLINE: Duration = Duration::from_secs(60);
/// How much of a call's output is kept; the rest is read and dropped.
const OUTPUT_CAP: usize = 64 * 1024;

/// Where to find an `orq` when the server's own program is gone.
type Fallback = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;

pub struct CliLauncher {
    exe: PathBuf,
    user_config: Option<PathBuf>,
    deadline: Duration,
    fallback: Fallback,
}

/// Reads `source` to its end, keeping only the first `OUTPUT_CAP` bytes.
fn read_capped(mut source: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, received) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut kept, mut chunk) = (Vec::new(), [0u8; 8192]);
        while let Ok(n) = source.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let room = OUTPUT_CAP.saturating_sub(kept.len()).min(n);
            kept.extend_from_slice(&chunk[..room]);
        }
        let _ = sender.send(kept);
    });
    received
}

/// `text` with every word that holds a path replaced, so a machine's layout never reaches the web.
fn without_paths(text: &str) -> String {
    text.split_whitespace()
        .map(|word| if word.contains('/') { "<path>" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first `orq` in the folders of `path`, a PATH value, that this process may run; looked up at each
/// launch, so an `orq` installed since the server started is the one found.
pub(crate) fn orq_on(path: Option<std::ffi::OsString>) -> Option<PathBuf> {
    std::env::split_paths(&path?)
        .map(|dir| dir.join("orq"))
        .find(|candidate| candidate.is_file() && may_execute(candidate))
}

/// Whether this process may execute `file`, as the kernel decides it for this user, not by its mode bits alone.
fn may_execute(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(file.as_os_str().as_bytes())
        .is_ok_and(|file| unsafe { libc::access(file.as_ptr(), libc::X_OK) } == 0)
}

/// Ends the call and everything it started: the call leads a process group of its own.
fn stop(child: &mut std::process::Child) {
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl CliLauncher {
    pub fn new(exe: PathBuf, user_config: Option<PathBuf>) -> Self {
        CliLauncher {
            exe,
            user_config,
            deadline: DEADLINE,
            fallback: Box::new(|| orq_on(std::env::var_os("PATH"))),
        }
    }

    /// The `orq` to run instead when `exe` no longer exists, as after `cargo clean` deleted the
    /// binary the server was started from. The server keeps the default: the `orq` on PATH.
    #[cfg(test)]
    pub fn with_fallback(
        mut self,
        fallback: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        self.fallback = Box::new(fallback);
        self
    }

    /// The program to run: the server's own while it is there, else the fallback.
    fn program(&self) -> PathBuf {
        if self.exe.is_file() {
            return self.exe.clone();
        }
        (self.fallback)().unwrap_or_else(|| self.exe.clone())
    }

    #[cfg(test)]
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// Runs the program for at most the deadline; one that is still going then is killed.
    fn run(&self, args: &[std::ffi::OsString]) -> Result<(bool, String, String), LaunchError> {
        let failed = |what: &str| LaunchError::Failed(format!("cannot start orq run: {what}"));
        let mut child = std::process::Command::new(self.program())
            .args(args)
            .stdin(std::process::Stdio::null())
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|err| failed(&err.to_string()))?;
        let stdout = read_capped(child.stdout.take().ok_or_else(|| failed("no output"))?);
        let stderr = read_capped(child.stderr.take().ok_or_else(|| failed("no output"))?);
        let end = Instant::now() + self.deadline;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    stop(&mut child);
                    return Err(failed("it took too long"));
                }
            }
        };
        let text = |received: mpsc::Receiver<Vec<u8>>| {
            received
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        };
        match (text(stdout), text(stderr)) {
            (Ok(out), Ok(err)) => Ok((status.success(), out, err)),
            _ => {
                stop(&mut child);
                Err(failed("it kept its output open"))
            }
        }
    }
}

impl CliLauncher {
    /// Checks and then starts a detached `orq run` of `features`, one feature or a group run of several
    /// in the order given, with the chosen profiles or, without a choice, none named, so the run picks
    /// its agents as it does on the command line: the project's own, else the machine's.
    /// `target_pulled` when the queue pulled the target just before, so the run does not pull it again.
    fn launch(
        &self,
        repo: &Path,
        features: &[String],
        chosen: Option<&orq_core::remote_inbox::LaunchProfiles>,
        target_pulled: bool,
    ) -> Result<String, LaunchError> {
        let feature = features.first().map(String::as_str).unwrap_or_default();
        let refused = |reason: String| LaunchError::Refused(without_paths(&reason));
        let project = orq_git::resolve_project(repo)
            .map_err(|err| LaunchError::Failed(format!("cannot resolve project: {err:?}")))?;
        let request = orq_features::LaunchRequest {
            repo: project.root.clone(),
            feature: feature.to_string(),
            remote: "origin".to_string(),
            target: crate::configured_target_branch(&project.root).map_err(refused)?,
            implementer: chosen.map(|chosen| chosen.implementer.clone()),
            reviewer: chosen.map(|chosen| chosen.reviewer.clone()),
            context: None,
            issue: None,
        };
        if chosen.is_some() {
            let user_config = self.user_config.as_deref().unwrap_or(Path::new(""));
            let profiles =
                orq_features::load_model_profiles(user_config, &project.root.join(".orq.toml"))
                    .map_err(|err| LaunchError::Failed(err.to_string()))?;
            let reviewers =
                orq_features::load_reviewer_config(&project.root.join(".tdd-config.json"))
                    .map_err(|err| LaunchError::Failed(err.to_string()))?;
            request
                .validate(&profiles, &reviewers)
                .map_err(|err| refused(err.to_string()))?;
        }
        let mut args = crate::without_detach_flag(&request.args());
        if features.len() > 1 {
            // A group run names its members with `--group`, which the run refuses beside `--feature`.
            if let Some(at) = args.iter().position(|arg| arg == "--feature") {
                args[at] = "--group".into();
                args[at + 1] = features.join(",").into();
            }
        }
        if target_pulled {
            args.push("--target-pulled".into());
        }
        let mut check = args.clone();
        check.push("--check".into());
        let (checked, _, check_err) = self.run(&check)?;
        if !checked {
            let reason =
                crate::launch_outcome(false, "", &check_err).unwrap_or_else(|reason| reason);
            return Err(refused(reason));
        }
        let mut detached = args;
        detached.push("--detach".into());
        let (ok, out, err) = self.run(&detached)?;
        crate::launch_outcome(ok, &out, &err).map_err(LaunchError::Failed)
    }
}

impl RunLauncher for CliLauncher {
    fn start(&self, repo: &Path, feature: &str) -> Result<String, LaunchError> {
        self.launch(repo, &[feature.to_string()], None, false)
    }

    fn start_group(
        &self,
        repo: &Path,
        features: &[String],
        profiles: Option<&orq_core::remote_inbox::LaunchProfiles>,
    ) -> Result<String, LaunchError> {
        self.launch(repo, features, profiles, false)
    }

    fn start_with(
        &self,
        repo: &Path,
        feature: &str,
        profiles: &orq_core::remote_inbox::LaunchProfiles,
    ) -> Result<String, LaunchError> {
        self.launch(repo, &[feature.to_string()], Some(profiles), false)
    }

    fn start_queued(
        &self,
        repo: &Path,
        features: &[String],
        _group: bool,
        profiles: Option<&orq_core::remote_inbox::LaunchProfiles>,
    ) -> Result<String, LaunchError> {
        self.launch(repo, features, profiles, true)
    }

    fn start_warning(&self, repo: &Path) -> Option<String> {
        let project = orq_git::resolve_project(repo).ok()?;
        let target = crate::configured_target_branch(&project.root).ok()?;
        crate::target_ahead_warning(&project.root, "origin", &target)
    }

    fn resume(&self, repo: &Path, run: &str) -> Result<String, LaunchError> {
        self.carry_on(run, &["resume", run, "--yes"], repo)
    }

    fn resume_with(
        &self,
        repo: &Path,
        run: &str,
        request: &orq_remote::projects::ResumeRequest,
    ) -> Result<String, LaunchError> {
        let mut command = vec!["resume", run, "--yes"];
        if let Some(answer) = request.answer {
            command.extend(["--answer", answer]);
        }
        self.carry_on(run, &command, repo)
    }

    fn merge_set_aside(&self, repo: &Path, run: &str) -> Result<String, LaunchError> {
        // `orq run merge --set-aside` resumes the run, so it carries on as a resumed run does.
        self.carry_on(run, &["merge", run, "--set-aside"], repo)
    }

    fn review_state(&self, run: &str) -> Result<ProviderState, String> {
        let unknown = |why: String| format!("its merge request could not be looked up: {why}");
        let failed = |error: orq_orchestrator::StoreError| unknown(error.to_string());
        let root = crate::pipeline::state_root()
            .ok_or_else(|| unknown("no state location".to_string()))?;
        let store = orq_orchestrator::RunStore::new(&root);
        let record = store.load(run).map_err(failed)?;
        let cli = match record.provider.as_str() {
            "gitlab" => "glab",
            _ => "gh",
        };
        let program = crate::pipeline::find_program(cli)
            .ok_or_else(|| unknown(format!("{cli} is not on the server's PATH")))?;
        let seen = orq_orchestrator::observe_review(&store, run, &program, DEADLINE)
            .map_err(failed)?
            .map_err(|error| unknown(error.describe()))?;
        // The forge is asked for the branch's merge requests, so what it shows may be another one.
        let recorded = orq_orchestrator::recorded_review(&store, run).map_err(failed)?;
        if recorded.is_none_or(|recorded| recorded.id != seen.review.review_id) {
            return Err(
                "its branch now has another merge request than the one recorded".to_string(),
            );
        }
        let seen = seen.observation;
        let reviewed = orq_orchestrator::stored_delivery_review(&store, run).map_err(failed)?;
        let same_head = reviewed.is_some_and(|it| it["head_sha"] == seen.head_sha.as_str());
        if seen.state == ProviderState::Open && !same_head {
            return Err("its merge request changed since it was reviewed".to_string());
        }
        Ok(seen.state)
    }

    fn tell_owner(&self, repo: &Path, run: &str, why: &str) {
        let not_told =
            |err: String| eprintln!("orq: cannot tell the owner that {run} stopped: {err}");
        let Some(root) = crate::pipeline::state_root() else {
            return not_told("no state location".to_string());
        };
        let settings =
            match orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok()) {
                Ok(settings) => settings,
                Err(err) => return not_told(format!("run settings: {err}")),
            };
        let store = orq_orchestrator::RunStore::new(&root);
        let events = store.events(run).unwrap_or_default();
        let finished = orq_orchestrator::is_finished(&store, run).unwrap_or(false);
        let review = orq_orchestrator::review_url(&events).filter(|_| finished);
        if let (Some(url), Ok(record)) = (review, store.load(run)) {
            let mut latest = events.iter().rev();
            let ending = latest.find(|event| event.kind == "run.completed");
            // A CI that was not watched was skipped.
            let ci = latest.find(|event| event.stage.as_deref() == Some("ci"));
            let ci_green = ci.is_some_and(|event| event.kind == "stage.completed");
            let detail = ending.and_then(|event| event.payload["reason"].as_str());
            let recommended = crate::pipeline::recommendation(detail);
            let said = recommended.map_or(why.to_string(), |said| format!("{said}; {why}"));
            return crate::pipeline::announce_review(
                &settings,
                repo,
                &record,
                &url,
                ci_green,
                Some(&said),
            );
        }
        let ending = match orq_orchestrator::summarize_run(&events).phase {
            orq_orchestrator::RunPhase::Failed => "failed",
            _ => "blocked",
        };
        let features = orq_orchestrator::run_members(&store, run);
        let features = features.map_or_else(|_| run.to_string(), |features| features.join(","));
        crate::pipeline::announce(&settings, repo, &features, ending, Some(why), None);
    }
}

impl CliLauncher {
    /// Runs `orq run <command...> --detach --repo <repo>`, which continues `run`, and returns the run that
    /// carries on. Only the command's own "cannot resume|merge <run>: <why>" is a reason for the web; anything
    /// else is the operator's.
    fn carry_on(&self, run: &str, command: &[&str], repo: &Path) -> Result<String, LaunchError> {
        // The command validates the run itself; a run id is never allowed to read as an option.
        if run.is_empty() || run.starts_with('-') {
            return Err(LaunchError::Refused("not a run id".to_string()));
        }
        let mut args: Vec<std::ffi::OsString> = vec!["run".into()];
        args.extend(command.iter().map(Into::into));
        args.extend(["--detach".into(), "--repo".into(), repo.into()]);
        let (ok, out, err) = self.run(&args)?;
        if !ok {
            let reason = crate::launch_outcome(false, "", &err).unwrap_or_else(|reason| reason);
            let refused =
                reason.starts_with("cannot resume ") || reason.starts_with("cannot merge ");
            return Err(if refused {
                LaunchError::Refused(without_paths(&reason))
            } else {
                LaunchError::Failed(reason)
            });
        }
        crate::launch_outcome(true, &out, &err).map_err(LaunchError::Failed)
    }
}

#[cfg(test)]
mod tests;
