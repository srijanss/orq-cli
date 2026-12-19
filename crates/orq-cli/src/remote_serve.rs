//! `orq serve`: starts Orq's web server. `orq remote serve`, its older form, was removed and only
//! points here.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::{fail, usage_error};

/// Where a plain `orq serve` listens unless told otherwise: this machine only.
const DEFAULT_LISTEN: &str = "127.0.0.1:7878";

/// `orq serve [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] [--upgrade-now]`: the same server with nothing to set up. The
/// command itself is the opt-in, so the run settings need not enable remote control, a missing
/// token is created, and the repository defaults to the current directory.
/// `orq serve restart|install|status|uninstall` are its subcommands.
pub fn serve_plain(args: &[OsString]) -> ExitCode {
    match args.first().and_then(|word| word.to_str()) {
        Some("restart") => restart_command(&args[1..]),
        Some("install") => install_command(&args[1..]),
        Some("uninstall") if args.len() == 1 => uninstall_command(),
        Some("status") if args.len() == 1 => status_command(),
        _ => run(args),
    }
}

/// `orq serve restart (--when-idle | --now [--force])`: asks each running `orq serve` of this user to
/// restart into the installed orq, once no run is active or now. `--now` refuses over active runs,
/// naming them, unless `--force`; a server with no binary to restart into is refused with the reason.
fn restart_command(args: &[OsString]) -> ExitCode {
    let words: Vec<Option<&str>> = args.iter().map(|word| word.to_str()).collect();
    let (now, force) = match words.as_slice() {
        [Some("--when-idle")] => (false, false),
        [Some("--now")] => (true, false),
        [Some("--now"), Some("--force")] | [Some("--force"), Some("--now")] => (true, true),
        _ => return usage_error(),
    };
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq directories: {err}")),
    };
    let servers = live_servers(&roots);
    if servers.is_empty() {
        return fail("no orq serve is running");
    }
    let active = match active_run_ids(&roots.state) {
        Ok(active) => active,
        Err(why) if now && !force => {
            return fail(format!(
                "cannot tell which runs are active, so not restarting now: {why}"
            ))
        }
        Err(why) => vec![why],
    };
    if now && !force && !active.is_empty() {
        return fail(format!(
            "not restarting now: {} active ({}); use --when-idle to wait for them, or --force",
            runs(active.len()),
            active.join(", ")
        ));
    }
    let installed = installed_binary();
    for server in &servers {
        if let Err(why) = restart_target(&server.exe, &installed) {
            return fail(format!(
                "cannot restart orq serve (pid {}): {why}",
                server.pid
            ));
        }
    }
    let signal = restart_signal(now, force);
    for server in &servers {
        // SAFETY: kill only sends a signal; the pid is a live server's, held by its lock.
        if unsafe { libc::kill(server.pid as libc::pid_t, signal) } != 0 {
            return fail(format!(
                "cannot signal orq serve (pid {}): {}",
                server.pid,
                std::io::Error::last_os_error()
            ));
        }
        match (now, active.len()) {
            (true, _) | (false, 0) => println!(
                "orq serve (pid {}, {}): restarting now",
                server.pid, server.listen
            ),
            (false, waiting) => println!(
                "orq serve (pid {}, {}): restart pending, waiting for {}",
                server.pid,
                server.listen,
                runs(waiting)
            ),
        }
    }
    ExitCode::SUCCESS
}

/// The signal that asks a server to restart. Only a forced restart goes ahead at once (SIGUSR2); any other
/// asks it to restart when idle (SIGUSR1), so the server looks at the runs itself when it takes the signal
/// and waits for one that started after `--now` found none.
fn restart_signal(now: bool, force: bool) -> libc::c_int {
    if now && force {
        libc::SIGUSR2
    } else {
        libc::SIGUSR1
    }
}

/// `1 run`, `2 runs`.
fn runs(count: usize) -> String {
    format!("{count} run{}", if count == 1 { "" } else { "s" })
}

/// A running `orq serve`, as its server file names it.
pub(crate) struct LiveServer {
    pub(crate) pid: u32,
    exe: PathBuf,
    listen: String,
    /// The systemd unit it runs under, when `orq serve install`'s unit started it.
    pub(crate) unit: Option<String>,
    /// Its build, as `orq --version` prints it.
    version: Option<String>,
}

/// Where each running server keeps a file naming it, locked for as long as it runs.
fn serve_dir(roots: &orq_core::storage::StorageRoots) -> PathBuf {
    roots.state.join("serve")
}

/// The file that says the server of `pid` waits for idle to restart, there for as long as it waits.
fn pending_restart_file(roots: &orq_core::storage::StorageRoots, pid: u32) -> PathBuf {
    serve_dir(roots).join(format!("{pid}.restart-pending"))
}

/// The servers whose files are still locked; a file no server holds is left over and removed.
pub(crate) fn live_servers(roots: &orq_core::storage::StorageRoots) -> Vec<LiveServer> {
    servers(roots, true)
}

/// The servers whose files are still locked; a left-over file is removed when `remove_left_over`.
fn servers(roots: &orq_core::storage::StorageRoots, remove_left_over: bool) -> Vec<LiveServer> {
    use std::os::fd::AsRawFd;
    let Ok(entries) = std::fs::read_dir(serve_dir(roots)) else {
        return Vec::new();
    };
    let mut live = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // Only a real process id: 0 would signal the process group, and one past pid_t a group or every process.
        let Some(own_pid) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            if remove_left_over {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        // Held by its server only when the lock would block; any other failure says nothing about it.
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EWOULDBLOCK) {
            continue;
        }
        let Ok(info) = std::fs::read_to_string(&path)
            .map_err(|_| ())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).map_err(|_| ()))
        else {
            continue;
        };
        let (Some(pid), Some(exe)) = (info["pid"].as_u64(), info["exe"].as_str()) else {
            continue;
        };
        // The file a server writes is named by its own pid; one that says otherwise is not that server's.
        if pid != own_pid as u64 {
            continue;
        }
        live.push(LiveServer {
            pid: own_pid as u32,
            exe: PathBuf::from(exe),
            listen: info["listen"].as_str().unwrap_or_default().to_string(),
            unit: info["unit"].as_str().map(str::to_string),
            version: info["version"].as_str().map(str::to_string),
        });
    }
    live
}

/// Writes this server's file and locks it; the lock goes with the returned file, when it is dropped or
/// the process execs or ends. `None` when it could not be written, so `orq serve restart` will not see it.
fn announce_server(
    roots: &orq_core::storage::StorageRoots,
    listen: &str,
) -> Option<(PathBuf, std::fs::File)> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let dir = serve_dir(roots);
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.json", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .ok()?;
    // SAFETY: flock on a descriptor this function owns.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let info = serde_json::json!({ "pid": std::process::id(), "exe": exe, "listen": listen, "version": format!("orq {BUILD}"), "unit": own_unit() });
    file.set_len(0).ok()?;
    file.write_all(info.to_string().as_bytes()).ok()?;
    Some((path, file))
}

/// The file a restarting server leaves for the one after it, saying which build it was; per address, so
/// the server started in its place on the same address finds it.
fn restart_marker(roots: &orq_core::storage::StorageRoots, listen: &str) -> PathBuf {
    let key: String = listen
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    serve_dir(roots).join(format!("restarted-{key}.json"))
}

/// When this server was started by a restart, audits it with both builds and says so; whether it was.
fn note_restarted(roots: &orq_core::storage::StorageRoots, listen: &str) -> bool {
    let marker = restart_marker(roots, listen);
    let Ok(text) = std::fs::read_to_string(&marker) else {
        return false;
    };
    let _ = std::fs::remove_file(&marker);
    let from = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|info| info["from"].as_str().map(str::to_string))
        .unwrap_or_else(|| "an unknown build".into());
    let reason = format!("from {from} to orq {BUILD}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let attempt = orq_core::remote_audit::Attempt {
        identity: "orq serve",
        action: "server.restarted",
        project: "server",
        run: None,
        outcome: orq_core::remote_audit::Outcome::Allowed,
        reason: Some(&reason),
    };
    if let Err(why) = orq_core::remote_audit::record(roots, &attempt, now) {
        eprintln!("orq serve: cannot audit the restart: {why}");
    }
    println!("orq serve: restarted {reason}");
    true
}

/// This build: its version, git commit and build time, as `orq --version` prints it after `orq `.
pub(crate) const BUILD: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("ORQ_BUILD_COMMIT"),
    " ",
    env!("ORQ_BUILD_TIME"),
    ")"
);

/// What `orq remote serve`, which was removed, says instead of starting anything.
pub const REMOTE_SERVE_REMOVED: &str = "use `orq serve` (same flags)";

/// The flags `orq serve` and `orq serve install` share.
struct ServeFlags {
    repo: Option<PathBuf>,
    listen: String,
    passkey_host: Option<String>,
    loopback_token: bool,
    upgrade_now: bool,
}

impl ServeFlags {
    /// Reads the flags, or the exit code of a usage error; `--upgrade-now` only when `upgrade` allows it.
    fn parse(args: &[OsString], upgrade: bool) -> Result<ServeFlags, ExitCode> {
        let mut flags = ServeFlags {
            repo: None,
            listen: String::from(DEFAULT_LISTEN),
            passkey_host: None,
            loopback_token: true,
            upgrade_now: false,
        };
        let mut words = args.iter();
        while let Some(word) = words.next() {
            match word.to_str() {
                Some("--repo") => match words.next() {
                    Some(path) if flags.repo.is_none() => flags.repo = Some(PathBuf::from(path)),
                    _ => return Err(usage_error()),
                },
                Some("--listen") => match words.next().and_then(|a| a.to_str()) {
                    Some(address) => flags.listen = address.to_string(),
                    None => return Err(usage_error()),
                },
                Some("--passkey-host") => match words.next().and_then(|a| a.to_str()) {
                    Some(host) if flags.passkey_host.is_none() => {
                        flags.passkey_host = Some(host.to_string())
                    }
                    _ => return Err(usage_error()),
                },
                Some("--no-loopback-token") if flags.loopback_token => flags.loopback_token = false,
                Some("--upgrade-now") if upgrade && !flags.upgrade_now => flags.upgrade_now = true,
                _ => return Err(usage_error()),
            }
        }
        if !flags.loopback_token && flags.passkey_host.is_none() {
            return Err(fail(
                "--no-loopback-token only applies together with --passkey-host",
            ));
        }
        Ok(flags)
    }

    /// The repository: the one given, or the current directory.
    fn repo(&self) -> Result<PathBuf, ExitCode> {
        match &self.repo {
            Some(repo) => Ok(repo.clone()),
            None => std::env::current_dir().map_err(|err| {
                fail(format!(
                    "cannot read the current directory: {:?}",
                    err.kind()
                ))
            }),
        }
    }
}

fn run(args: &[OsString]) -> ExitCode {
    let flags = match ServeFlags::parse(args, true) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let ServeFlags {
        listen,
        passkey_host,
        loopback_token,
        upgrade_now,
        ..
    } = &flags;
    let (listen, upgrade_now) = (listen.clone(), *upgrade_now);
    let auth = match passkey_host
        .as_deref()
        .map(orq_core::passkey_register::PasskeyHost::from_setting)
    {
        Some(Ok(host)) => Some(std::sync::Arc::new(
            orq_core::passkey_routes::PasskeyAuth::new(host).with_loopback_token(*loopback_token),
        )),
        Some(Err(reason)) => return fail(reason),
        None => None,
    };
    let repo = match flags.repo() {
        Ok(repo) => repo,
        Err(code) => return code,
    };
    // A project's broken run settings never stop the server: the error is logged here, and each run or
    // queue start of that project is refused with it while the file stays broken. `remote_control` is
    // Claude Remote Control for sessions and has no say over serving the web.
    if let Err(err) = orq_orchestrator::load_run_settings(&repo, &|name| std::env::var(name).ok()) {
        eprintln!("orq: cannot read the run settings: {err}");
    }
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq directories: {err}")),
    };
    // Before anything opens orq.db, which upgrades it.
    if let Err(reason) = orq_remote::projects::check_upgrade(&roots, upgrade_now) {
        return fail(reason);
    }
    let config = match orq_core::remote_inbox::RemoteConfig::load_or_create(&roots) {
        Ok(config) => config,
        Err(reason) => return fail(reason),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    install_interrupt_handlers();
    let listener = match std::net::TcpListener::bind(&listen) {
        Ok(listener) => listener,
        Err(err) => return fail(format!("cannot listen on {listen}: {:?}", err.kind())),
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    let override_root = std::env::var_os("ORQ_REMOTE_PROJECTS_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute());
    let scan_root = orq_remote::projects::default_root(home.as_deref(), override_root.as_deref());
    let launcher = std::env::current_exe().ok().map(|exe| {
        let user_config = orq_features::settings_path(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        );
        std::sync::Arc::new(crate::remote_launch::CliLauncher::new(exe, user_config))
    });
    let mut control = restart_control(&roots, scan_root.clone());
    if own_unit().is_some() {
        // Under the unit, this server's PATH is the one runs get: say which harness it cannot find.
        // Asked afresh each time Settings loads, so installing the harness or changing the models shows at once.
        let (repo, path) = (
            project.root.clone(),
            std::env::var("PATH").unwrap_or_default(),
        );
        control = control.harness_warnings(Box::new(move || harness_warnings(&repo, &path)));
    }
    let restart = std::sync::Arc::new(control);
    let listen_key = listen.clone();
    let mut projects = orq_remote::projects::StoreProjects::new(roots.clone(), scan_root)
        .with_server(restart.clone());
    if let Some(launcher) = launcher {
        projects = projects.with_launcher(launcher);
    }
    // The web chooses agents from the same list as the popup.
    projects = projects.with_agent_options(std::sync::Arc::new(|| {
        crate::agent_options(&crate::find_program)
    }));
    // The web cleans up storage as the popup does: the same preview, the same prune and its lock.
    projects = projects.with_storage(std::sync::Arc::new(crate::storage::WebCleanup::new()));
    // Reports runs could not build are built again from their events, as the runs would have.
    projects =
        projects.with_report_builder(std::sync::Arc::new(crate::pipeline::repair_review_report));
    let projects = std::sync::Arc::new(projects);
    let state_roots = roots.clone();
    let state = std::sync::Arc::new(orq_remote::ServerState {
        roots,
        config,
        project_id: crate::pipeline::project_id(&project),
        project_name: project.name.clone(),
    });
    let reviews = orq_remote::review_refresh::ReviewRefresher::new(
        state_roots.clone(),
        std::sync::Arc::new(ProviderLook {
            roots: state_roots.clone(),
            projects: projects.clone(),
        }),
    );
    let queued = projects.clone();
    let options = orq_remote::ServerOptions {
        projects: Some(projects),
        auth: auth.clone(),
        reviews: Some(reviews.clone()),
    };
    let started = orq_remote::Server::start_with(listener, state, options);
    let server = match started {
        Ok(server) => server,
        Err(err) => return fail(format!("cannot start the server: {:?}", err.kind())),
    };
    // Audited before the address is announced, so whoever waits for it finds the line.
    let restarted = note_restarted(&state_roots, &listen_key);
    // Its file is written before the address is printed, so `orq serve restart` run by whoever waited finds it.
    let announced = announce_server(&state_roots, &server.addr().to_string());
    println!("orq remote: listening on http://{}", server.addr());
    start_database_snapshots(state_roots.data.clone());
    if let Some(auth) = &auth {
        println!(
            "passkeys: sign in at {} (serve it over HTTPS, for example `tailscale serve --bg {}`)",
            auth.host().origin(),
            server.addr().port()
        );
    }
    let token = orq_core::remote_inbox::RemoteConfig::token_path(&state_roots);
    println!("sign in with the token stored in {}", token.display());
    println!(
        "read it with: cat -- {}",
        shell_quote(&token.display().to_string())
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // Open provider reviews are looked at again while the server runs.
    let rounds =
        orq_remote::review_refresh::start_rounds(reviews, orq_remote::review_refresh::ROUND_EVERY);
    // What runs could not record is repaired now and on each review round.
    let repair_rounds = orq_remote::projects::start_repair_rounds(
        queued.clone(),
        orq_remote::review_refresh::ROUND_EVERY,
    );
    // Subscribed devices hear of the restart and of what runs record, off the runs' path.
    let push_rounds = orq_remote::projects::start_push_rounds(
        queued.clone(),
        std::time::Duration::from_secs(5),
        restarted,
    );
    // Queued features start on their own, but not while a restart waits for the runs to end.
    let hold = restart.clone();
    let queue_rounds = orq_remote::projects::start_queue_rounds(
        queued,
        std::time::Duration::from_secs(5),
        move || orq_core::remote_inbox::ServerControl::restart_pending(&*hold),
    );
    let stop = wait_for_stop(&restart);
    // In-flight requests finish and event streams close as the server stops.
    drop(queue_rounds);
    drop(push_rounds);
    drop(repair_rounds);
    drop(server);
    drop(rounds);
    if let Some((path, file)) = announced {
        let _ = std::fs::remove_file(path);
        drop(file);
    }
    // Stopped or restarting, this server waits for nothing any more.
    restart.clear_pending_note();
    let Stop::Restart(target) = stop else {
        return ExitCode::SUCCESS;
    };
    let marker = restart_marker(&state_roots, &listen_key);
    if let Err(err) = std::fs::write(
        &marker,
        serde_json::json!({ "from": format!("orq {BUILD}") }).to_string(),
    ) {
        eprintln!(
            "orq serve: cannot note the restart for the next server: {:?}",
            err.kind()
        );
    }
    println!("orq serve: restarting into {}", target.display());
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let mut command = std::process::Command::new(&target);
    command.args(std::env::args_os().skip(1));
    let err = std::os::unix::process::CommandExt::exec(&mut command);
    let _ = std::fs::remove_file(&marker);
    fail(format!("cannot start {}: {err}", target.display()))
}

/// Snapshots orq.db now when the newest snapshot is over a day old, and checks again every hour for as
/// long as the server runs. A failure is reported and tried again at the next check.
fn start_database_snapshots(data: PathBuf) {
    std::thread::spawn(move || loop {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        // A database not created yet is looked for again soon; otherwise the next check is in an hour.
        let mut wait = 3600;
        if orq_core::storage::database_snapshot_due(&data, now) {
            if !data.join("orq.db").exists() {
                wait = 2;
            } else if let Err(why) = orq_core::storage::snapshot_database(&data, now) {
                eprintln!("orq serve: cannot snapshot the database: {why}");
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(wait));
    });
}

/// Why the server stopped: interrupted, or restarting into a binary.
enum Stop {
    Interrupted,
    Restart(PathBuf),
}

/// Blocks until a signal stops the server or a restart is due. A restart asked for by signal (SIGUSR1
/// when idle, SIGUSR2 now) or from the web goes ahead once [`RestartControl::due`]; the active runs are
/// looked at about once a second while one waits.
fn wait_for_stop(restart: &RestartControl) -> Stop {
    use std::sync::atomic::Ordering::SeqCst;
    let mut last_look: Option<std::time::Instant> = None;
    loop {
        if INTERRUPTED.load(SeqCst) {
            return Stop::Interrupted;
        }
        let mut asked = false;
        if RESTART_WHEN_IDLE.swap(false, SeqCst) {
            asked = true;
            match orq_core::remote_inbox::ServerControl::restart_when_idle(restart) {
                Ok(waiting) => {
                    println!("orq serve: restart pending, waiting for {}", runs(waiting))
                }
                Err(why) => eprintln!("orq serve: cannot restart: {why}"),
            }
        }
        if RESTART_NOW.swap(false, SeqCst) {
            asked = true;
            restart.restart_now();
        }
        let looked_lately =
            last_look.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(1));
        if asked || !looked_lately {
            last_look = Some(std::time::Instant::now());
            if let Some(said) = restart.look_at_installed() {
                println!("{said}");
            }
            if restart.due() {
                match restart.target() {
                    Ok(target) => return Stop::Restart(target),
                    Err(why) => {
                        eprintln!("orq serve: cannot restart: {why}");
                        orq_core::remote_inbox::ServerControl::cancel_restart(restart);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Looks at a run's review at its provider with `review::refresh_lifecycle`. A look that cannot be made is
/// kept on the review as its last error, so it shows unverified and waits for the next round.
/// A look that finds the MR merged pulls the project's target, through `projects`.
struct ProviderLook {
    roots: orq_core::storage::StorageRoots,
    projects: std::sync::Arc<orq_remote::projects::StoreProjects>,
}

impl orq_remote::review_refresh::ReviewObserver for ProviderLook {
    fn refresh(&self, run_id: &str) {
        let Err(err) = crate::review::refresh_lifecycle(&self.roots, run_id) else {
            self.projects.review_looked_at(run_id);
            return;
        };
        let Ok(store) = orq_core::store::Store::open(&self.roots.database()) else {
            return;
        };
        let latest = store.lifecycles_for_run(run_id).ok().and_then(|all| {
            all.into_iter()
                .filter(|l| l.provider != orq_core::review_lifecycle::LOCAL_PROVIDER)
                .last()
        });
        if let Some(latest) = latest {
            let failed = latest.apply(Err(
                orq_core::review_lifecycle::ObservationError::Unavailable(err),
            ));
            let _ = store.save_lifecycle(run_id, &failed);
        }
    }
}

/// Single-quotes `text` for a POSIX shell, so a path with spaces or metacharacters pastes safely.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RESTART_WHEN_IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RESTART_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn note_restart_when_idle(_: libc::c_int) {
    RESTART_WHEN_IDLE.store(true, std::sync::atomic::Ordering::SeqCst);
}

extern "C" fn note_restart_now(_: libc::c_int) {
    RESTART_NOW.store(true, std::sync::atomic::Ordering::SeqCst);
}

extern "C" fn note_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Makes Ctrl-C and a terminate signal set the flag instead of killing the
/// process; installed before the address is announced so no signal is missed.
fn install_interrupt_handlers() {
    // SAFETY: the handler only stores to an atomic flag.
    unsafe {
        libc::signal(
            libc::SIGINT,
            note_interrupt as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            note_interrupt as *const () as libc::sighandler_t,
        );
        // `orq serve restart` asks by signal: SIGUSR1 to restart when idle, SIGUSR2 now.
        libc::signal(
            libc::SIGUSR1,
            note_restart_when_idle as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGUSR2,
            note_restart_now as *const () as libc::sighandler_t,
        );
    }
}

/// Whether `path` lies under a `target` directory, where cargo puts its builds.
fn under_target(path: &std::path::Path) -> bool {
    path.components().any(|part| part.as_os_str() == "target")
}

/// The binary a restart starts: the running one, unless it is a build under `target/`, which is never
/// started again; then `installed`, if it is a file and not a build either. Otherwise why there is none.
fn restart_target(exe: &std::path::Path, installed: &std::path::Path) -> Result<PathBuf, String> {
    let exe = on_disk(exe);
    if !under_target(&exe) {
        runnable(&exe)?;
        return Ok(exe);
    }
    if installed.exists() && !under_target(installed) {
        runnable(installed)?;
        return Ok(installed.to_path_buf());
    }
    Err(format!(
        "orq runs from a build under target/ ({}) and no installed orq is at {}",
        exe.display(),
        installed.display()
    ))
}

/// Linux names a binary replaced on disk "<path> (deleted)"; the path is what is started again.
fn on_disk(exe: &std::path::Path) -> PathBuf {
    match exe
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
    {
        Some(stripped) => PathBuf::from(stripped),
        None => exe.to_path_buf(),
    }
}

/// Whether `path` can be started: an executable regular file. Checked before the server stops, so a
/// binary that is gone or cannot run refuses the restart instead of leaving no server.
fn runnable(path: &std::path::Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && executable_by_this_process(path) => Ok(()),
        Ok(meta) if meta.is_file() => {
            Err(format!("{} is not executable by this user", path.display()))
        }
        Ok(_) => Err(format!("{} is not a file", path.display())),
        Err(err) => Err(format!("cannot start {}: {:?}", path.display(), err.kind())),
    }
}

/// Whether this process may execute `path`, by its effective user and groups, as exec will decide: the
/// owner's bits apply to the owner even when the others' allow it.
fn executable_by_this_process(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a valid NUL-terminated path; faccessat only reads it.
    unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
}

/// The runs a restart waits for: the active runs as the Runs view counts them, less the paused ones,
/// which wait at a stage boundary and resume under any server. A run that cannot be read is an error,
/// so a restart never goes ahead over a run it could not look at.
fn active_run_ids(state: &std::path::Path) -> Result<Vec<String>, String> {
    Ok(waited_runs(state)?
        .into_iter()
        .map(|run| run.run_id)
        .collect())
}

/// The runs in a gate, a merge or a push, which hold even a restart past its `restart_max_wait`. A run
/// that cannot be read is one, so the restart never goes over a run it could not look at.
fn held_run_ids(state: &std::path::Path) -> Result<Vec<String>, String> {
    Ok(waited_runs(state)?
        .into_iter()
        .filter(|run| run.held)
        .map(|run| run.run_id)
        .collect())
}

/// Whether a run, by its events, is in a gate, a merge or a push: an accept (its tests, then its merge),
/// a gate, rebase or merge started, a gate or rebase passed whose merge follows, a merge done whose push
/// may follow (or whose moved target is rebased onto), or a push started. A refused merge waits for a person.
fn in_gate_merge_or_push(events: &[orq_orchestrator::Event]) -> bool {
    if orq_orchestrator::summarize_run(events).phase == orq_orchestrator::RunPhase::Accepting {
        return true;
    }
    let Some(last) = events
        .iter()
        .rev()
        .find(|event| event.kind.starts_with("stage.") || event.kind == "merge.completed")
    else {
        return false;
    };
    let stage = last.stage.as_deref().unwrap_or_default();
    match last.kind.as_str() {
        "stage.started" => matches!(stage, "verify" | "gate" | "rebase" | "merge_local" | "push"),
        "stage.completed" if stage == "merge_local" => last.payload["outcome"] != "refused",
        "stage.completed" => matches!(stage, "verify" | "gate" | "rebase"),
        "merge.completed" => true,
        _ => false,
    }
}

/// A run a restart waits for: which it is, its project and feature, the step it is in, and whether it is
/// in a gate, a merge or a push.
struct WaitedRun {
    project: String,
    run_id: String,
    feature: String,
    step: Option<String>,
    held: bool,
}

/// The runs a restart waits for, as [`active_run_ids`] counts them, with what each is doing.
fn waited_runs(state: &std::path::Path) -> Result<Vec<WaitedRun>, String> {
    use orq_orchestrator::{RunPhase, StoreError};
    let store = orq_orchestrator::RunStore::new(state);
    let mut all = Vec::new();
    for run_id in store
        .run_ids()
        .map_err(|error| format!("cannot list the runs: {error:?}"))?
    {
        let record = match store.load(&run_id) {
            Ok(record) => record,
            Err(StoreError::NotFound(_)) | Err(StoreError::InvalidRunId(_)) => continue,
            Err(error) => return Err(format!("run {run_id} is unreadable: {error:?}")),
        };
        let events = store
            .events(&run_id)
            .map_err(|error| format!("run {run_id} is unreadable: {error:?}"))?;
        all.push((run_id, record, events));
    }
    let paused: std::collections::HashSet<&str> = all
        .iter()
        .filter(|(_, _, events)| orq_orchestrator::summarize_run(events).phase == RunPhase::Paused)
        .map(|(run_id, _, _)| run_id.as_str())
        .collect();
    let active: std::collections::HashSet<String> = orq_orchestrator::active_runs(&all)
        .into_iter()
        .map(|(run_id, _)| run_id)
        .filter(|run_id| !paused.contains(run_id.as_str()))
        .collect();
    Ok(all
        .into_iter()
        .filter(|(run_id, _, _)| active.contains(run_id))
        .map(|(run_id, record, events)| WaitedRun {
            step: orq_orchestrator::summarize_run(&events).stage,
            held: in_gate_merge_or_push(&events),
            project: record.project_id,
            feature: record.feature_id,
            run_id,
        })
        .collect())
}

/// Where the installed orq is: `ORQ_INSTALLED_BINARY` when set (tests name a stand-in), else /usr/local/bin/orq.
pub(crate) fn installed_binary() -> PathBuf {
    installed_binary_in(|name| std::env::var_os(name))
}

/// [`installed_binary`] by the environment `var`. Under `ORQ_TEST_SANDBOX=1` with no stand-in named, a
/// path nothing can be installed at: a test's server looks at the installed orq from its start, and must
/// never take the machine's for news and restart into it.
fn installed_binary_in(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    if let Some(path) = var("ORQ_INSTALLED_BINARY").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    if var(orq_core::storage::TEST_SANDBOX).is_some_and(|flag| flag == "1") {
        return PathBuf::from("/dev/null/orq");
    }
    PathBuf::from("/usr/local/bin/orq")
}

/// This server's controls: it waits for the runs under `roots`, and restarts into [`restart_target`].
fn restart_control(roots: &orq_core::storage::StorageRoots, scan_root: PathBuf) -> RestartControl {
    let state = roots.state.clone();
    let held_state = roots.state.clone();
    // Its own view of the projects, only to count the merges whose release and go have not been recorded.
    let projects = orq_remote::projects::StoreProjects::new(roots.clone(), scan_root);
    let installed = installed_binary();
    let target_installed = installed.clone();
    // A server just started waits for no restart, whatever one before it under this pid left behind.
    let pending = pending_restart_file(roots, std::process::id());
    let _ = std::fs::remove_file(&pending);
    let config = roots.config_file();
    RestartControl::new(
        format!("orq {BUILD}"),
        installed,
        // A store that cannot be read holds the restart back: it may hide a run.
        Box::new(move || active_run_ids(&state).unwrap_or_else(|why| vec![why])),
        Box::new(move || {
            let exe = std::env::current_exe()
                .map_err(|err| format!("cannot find the running orq: {:?}", err.kind()))?;
            restart_target(&exe, &target_installed)
        }),
    )
    .managed_by_systemd(own_unit().is_some())
    .waits_for_merges(Box::new(move || projects.merges_unsettled()))
    .notes_pending_in(pending)
    .with_settings(Box::new(move || {
        RestartSettings::from_config(&std::fs::read_to_string(&config).unwrap_or_default())
    }))
    .holds_for(Box::new(move || {
        held_run_ids(&held_state).unwrap_or_else(|why| vec![why])
    }))
}

/// When `path` was last modified, or `None` when it cannot be read.
fn modified(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

/// What the dashboard says of an installed orq that fails its `--version`; it names no path.
const INSTALLED_UNANSWERING: &str = "the installed orq does not answer --version, so this server keeps running and looks again when the file changes";

/// The machine settings for restarts, from config.toml: `restart_on_new_binary` (on unless `false`) and
/// `restart_max_wait`, in minutes (60 unless set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestartSettings {
    /// Whether a new installed orq asks for a restart when idle by itself.
    pub(crate) on_new_binary: bool,
    /// How long a pending restart waits for every run to end before it also goes between gates,
    /// merges and pushes.
    pub(crate) max_wait: std::time::Duration,
}

impl Default for RestartSettings {
    fn default() -> Self {
        RestartSettings {
            on_new_binary: true,
            max_wait: std::time::Duration::from_secs(60 * 60),
        }
    }
}

impl RestartSettings {
    /// The settings in a config.toml's `text`; the defaults for any that is unset or unreadable.
    pub(crate) fn from_config(text: &str) -> Self {
        let defaults = RestartSettings::default();
        let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
            return defaults;
        };
        RestartSettings {
            on_new_binary: doc
                .get("restart_on_new_binary")
                .and_then(|item| item.as_bool())
                .unwrap_or(defaults.on_new_binary),
            max_wait: doc
                .get("restart_max_wait")
                .and_then(|item| item.as_integer())
                .and_then(|minutes| u64::try_from(minutes).ok())
                .map_or(defaults.max_wait, |minutes| {
                    std::time::Duration::from_secs(minutes.saturating_mul(60))
                }),
        }
    }
}

/// Reads the restart settings as they are now.
type ReadSettings = Box<dyn Fn() -> RestartSettings + Send + Sync>;

/// How long the installed orq has to answer `--version` before it is ignored.
const INSTALLED_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long another process's look at the installed orq ([`ServeFiles`]) waits for `--version`.
const SERVE_FILES_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The most version output that is read; anything longer is not a version.
const VERSION_PROBE_MAX_BYTES: u64 = 1024;

/// `<bin> --version` stdout, or `None` when it fails, cannot start or does not
/// finish within `timeout`. The child is killed and reaped on every path.
fn version_probe(bin: &OsString, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        // One byte past the limit is enough to know the output is too long.
        let _ = stdout
            .take(VERSION_PROBE_MAX_BYTES + 1)
            .read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });

    // One deadline covers both the output and the process exiting: a child
    // that closes stdout and keeps running is cut off the same way.
    let deadline = std::time::Instant::now() + timeout;
    let bytes = rx
        .recv_timeout(timeout)
        .ok()
        .filter(|bytes| bytes.len() as u64 <= VERSION_PROBE_MAX_BYTES);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if bytes.is_some() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let bytes = bytes?;
    status?
        .success()
        .then(|| String::from_utf8_lossy(&bytes).trim().to_string())
}

/// The runs a restart waits for, by id.
type ActiveRuns = Box<dyn Fn() -> Vec<String> + Send + Sync>;
/// The binary a restart would start, or why there is none.
type RestartTarget = Box<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;
/// What runs started by the server would fail on now.
type HarnessWarnings = Box<dyn Fn() -> Vec<String> + Send + Sync>;
/// How many merged runs still wait for their release and `[after_merge]` go to be recorded.
type UnsettledMerges = Box<dyn Fn() -> usize + Send + Sync>;

/// The server's own controls: its build and the installed one's, and a restart that waits until no
/// run is active (or one asked for now, which waits for nothing).
pub(crate) struct RestartControl {
    running: String,
    installed: PathBuf,
    /// The installed binary's `--version`, kept until its modification time changes.
    installed_version: std::sync::Mutex<Option<(std::time::SystemTime, Option<String>)>>,
    /// The installed binary's modification time when it was last looked at for a new orq; none before the
    /// first look, so the orq installed when the server started is looked at too.
    watched: std::sync::Mutex<Option<std::time::SystemTime>>,
    /// Why the installed orq is ignored, for the dashboard; none while it answers.
    installed_warning: std::sync::Mutex<Option<String>>,
    /// The machine's restart settings, read when they are needed.
    settings: ReadSettings,
    active: ActiveRuns,
    /// The runs in a gate, a merge or a push, which hold even a restart that has waited its longest.
    held: ActiveRuns,
    /// When the restart waiting for idle was asked for, to time its wait and to show; none while none waits.
    pending_since: std::sync::Mutex<Option<(std::time::Instant, std::time::SystemTime)>>,
    target: RestartTarget,
    pending: std::sync::atomic::AtomicBool,
    /// Whether the restart waiting for idle was asked for by a new installed orq alone, so an installed orq
    /// that turns out broken before it goes drops it; one someone asked for stays.
    asked_by_install: std::sync::atomic::AtomicBool,
    now: std::sync::atomic::AtomicBool,
    /// Whether systemd started this server, so it is started again after a crash or a reboot.
    managed: bool,
    /// What runs started by this server will fail on: a harness missing from its PATH.
    harness_warnings: HarnessWarnings,
    /// The merges an idle restart also waits for: a restart before their go is recorded would lose it.
    merges: UnsettledMerges,
    /// The file that says a restart waits for idle, for other processes to read; none when unset.
    pending_file: Option<PathBuf>,
}

impl RestartControl {
    pub(crate) fn new(
        running: String,
        installed: PathBuf,
        active: ActiveRuns,
        target: RestartTarget,
    ) -> Self {
        RestartControl {
            running,
            installed,
            installed_version: Default::default(),
            // Nothing looked at yet: the first look probes whatever orq is installed when the server starts.
            watched: Default::default(),
            installed_warning: Default::default(),
            settings: Box::new(RestartSettings::default),
            active,
            held: Box::new(Vec::new),
            pending_since: Default::default(),
            target,
            pending: Default::default(),
            asked_by_install: Default::default(),
            now: Default::default(),
            managed: false,
            harness_warnings: Box::new(Vec::new),
            merges: Box::new(|| 0),
            pending_file: None,
        }
    }

    /// Notes a restart waiting for idle in `file`, there from when it is asked until it is cancelled or goes.
    pub(crate) fn notes_pending_in(mut self, file: PathBuf) -> Self {
        self.pending_file = Some(file);
        self
    }

    /// Takes away the note that a restart waits, as it is cancelled or goes.
    pub(crate) fn clear_pending_note(&self) {
        if let Some(file) = &self.pending_file {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Says how to read the machine's restart settings.
    pub(crate) fn with_settings(mut self, settings: ReadSettings) -> Self {
        self.settings = settings;
        self
    }

    /// Says how to find the runs in a gate, a merge or a push.
    pub(crate) fn holds_for(mut self, held: ActiveRuns) -> Self {
        self.held = held;
        self
    }

    /// Says how to count the merges an idle restart also waits for.
    pub(crate) fn waits_for_merges(mut self, merges: UnsettledMerges) -> Self {
        self.merges = merges;
        self
    }

    /// Says how to find what runs started by this server will fail on.
    pub(crate) fn harness_warnings(mut self, warnings: HarnessWarnings) -> Self {
        self.harness_warnings = warnings;
        self
    }

    /// Says systemd started this server when `managed`.
    pub(crate) fn managed_by_systemd(mut self, managed: bool) -> Self {
        self.managed = managed;
        self
    }

    /// The installed orq's version, read again only when the file changed; `None` when there is none.
    fn installed_version(&self) -> Option<String> {
        let modified = std::fs::metadata(&self.installed)
            .and_then(|meta| meta.modified())
            .ok()?;
        let mut cached = self
            .installed_version
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, version)) = cached.as_ref() {
            if *at == modified {
                return version.clone();
            }
        }
        let version = version_probe(
            &self.installed.clone().into_os_string(),
            INSTALLED_VERSION_TIMEOUT,
        )
        .map(|out| out.trim().to_string())
        .filter(|out| !out.is_empty());
        *cached = Some((modified, version.clone()));
        version
    }

    /// Looks whether a new orq was installed since the last look, and if its version is not this build's,
    /// asks for a restart when idle as `orq serve restart --when-idle` does. Says what it did, or `None`
    /// when the file is unchanged, gone, or holds this build. Each change of the file is looked at once.
    pub(crate) fn look_at_installed(&self) -> Option<String> {
        use orq_core::remote_inbox::ServerControl;
        let now = modified(&self.installed);
        {
            let mut watched = self
                .watched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *watched == now {
                return None;
            }
            *watched = now;
        }
        now?;
        if !(self.settings)().on_new_binary {
            return None;
        }
        let Some(version) = self.installed_version() else {
            self.warn_of_installed(Some(INSTALLED_UNANSWERING));
            // The orq it would restart into is the broken one now; a restart someone asked for stays.
            self.drop_restart_asked_by_install();
            return Some(format!(
                "orq serve: {} is ignored: {INSTALLED_UNANSWERING}",
                self.installed.display()
            ));
        };
        self.warn_of_installed(None);
        if version == self.running || self.restart_pending() {
            return None;
        }
        let asked = self
            .starts_the_installed()
            .and_then(|()| self.ask_restart_when_idle(true));
        Some(match asked {
            Ok(waiting) => format!(
                "orq serve: {version} is installed: restart pending, waiting for {}",
                runs(waiting)
            ),
            Err(why) => format!("orq serve: {version} is installed but cannot restart: {why}"),
        })
    }

    /// Whether the restart would start the installed orq, the one a new version was found in; else why not.
    /// A server run from elsewhere would restart into its own, older binary.
    fn starts_the_installed(&self) -> Result<(), String> {
        let target = self.target()?;
        let starts = std::fs::canonicalize(&target).ok();
        if starts.is_some() && starts == std::fs::canonicalize(&self.installed).ok() {
            return Ok(());
        }
        Err(format!(
            "the restart starts {}, not the installed {}",
            target.display(),
            self.installed.display()
        ))
    }

    /// Sets, or with `None` clears, the warning the dashboard shows about the installed orq.
    fn warn_of_installed(&self, warning: Option<&str>) {
        *self
            .installed_warning
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = warning.map(String::from);
    }

    /// Asks for a restart that waits for nothing.
    pub(crate) fn restart_now(&self) {
        self.now.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether the server should restart now: asked to now, or asked to when idle, every merge's release
    /// and go is recorded, and either no run is active or, once the restart has waited longer than
    /// `restart_max_wait`, no run is in a gate, a merge or a push. Each look reads the runs once.
    pub(crate) fn due(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        if self.now.load(SeqCst) {
            return true;
        }
        if !self.pending.load(SeqCst) {
            return false;
        }
        let waited = self
            .pending_since
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .map(|(since, _)| since.elapsed());
        let past_max_wait = waited.is_some_and(|waited| waited >= (self.settings)().max_wait);
        // The held runs are among the active ones: none held is all a restart past its wait needs.
        let free = if past_max_wait {
            (self.held)().is_empty()
        } else {
            (self.active)().is_empty()
        };
        free && (self.merges)() == 0
    }

    /// The binary the restart starts.
    pub(crate) fn target(&self) -> Result<PathBuf, String> {
        (self.target)()
    }

    /// Asks for a restart when idle; `by_install` when a new installed orq asks for it, not someone. Who
    /// asked is set with the request, under its lock: a restart someone asked for stays theirs, so an
    /// installed orq found broken later never drops it. Says how many runs it waits for.
    fn ask_restart_when_idle(&self, by_install: bool) -> Result<usize, String> {
        use std::sync::atomic::Ordering::SeqCst;
        self.target()?;
        {
            let mut since = self.lock_pending_since();
            let was_pending = self.pending.swap(true, SeqCst);
            // The wait counts from the first ask: asking again does not start it over.
            if !was_pending || since.is_none() {
                *since = Some((std::time::Instant::now(), std::time::SystemTime::now()));
            }
            if !by_install {
                self.asked_by_install.store(false, SeqCst);
            } else if !was_pending {
                self.asked_by_install.store(true, SeqCst);
            }
        }
        if let Some(file) = &self.pending_file {
            // Only other processes read it; a restart that could not note it still waits.
            let _ = std::fs::create_dir_all(file.parent().unwrap_or(file));
            let _ = std::fs::write(file, "");
        }
        Ok((self.active)().len())
    }

    fn lock_pending_since(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<(std::time::Instant, std::time::SystemTime)>> {
        self.pending_since
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops the restart waiting for idle, if one waits; says whether one did.
    fn drop_waiting_restart(&self) -> bool {
        let mut since = self.lock_pending_since();
        self.drop_waiting_restart_locked(&mut since)
    }

    /// Drops the restart waiting for idle only when a new installed orq alone asked for it, checked under
    /// the same lock as an ask, so one someone asks for meanwhile stays.
    fn drop_restart_asked_by_install(&self) {
        let mut since = self.lock_pending_since();
        if self
            .asked_by_install
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.drop_waiting_restart_locked(&mut since);
        }
    }

    /// [`Self::drop_waiting_restart`], with the request's lock held as `since`.
    fn drop_waiting_restart_locked(
        &self,
        since: &mut Option<(std::time::Instant, std::time::SystemTime)>,
    ) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.clear_pending_note();
        self.asked_by_install.store(false, SeqCst);
        *since = None;
        self.pending.swap(false, SeqCst)
    }
}

impl orq_core::remote_inbox::ServerControl for RestartControl {
    fn status(&self) -> serde_json::Value {
        let installed = self.installed_version();
        let pending = self.restart_pending();
        let waiting_for = if pending { (self.active)().len() } else { 0 };
        serde_json::json!({
            "running": self.running,
            "newer_installed": installed.as_ref().is_some_and(|installed| *installed != self.running),
            "installed": installed,
            "restart_pending": pending,
            "waiting_for": waiting_for,
            "waiting_for_releases": if pending { (self.merges)() } else { 0 },
            "managed_by_systemd": self.managed,
            "supervision": if self.managed { "Managed by systemd (restarts automatically)" } else { "Not managed: stops on reboot" },
            "harness_warnings": (self.harness_warnings)(),
        })
    }

    fn restart_when_idle(&self) -> Result<usize, String> {
        self.ask_restart_when_idle(false)
    }

    fn cancel_restart(&self) -> bool {
        // Both go: a restart asked for now that cannot go ahead is dropped the same way.
        self.now.swap(false, std::sync::atomic::Ordering::SeqCst) | self.drop_waiting_restart()
    }

    fn restart_pending(&self) -> bool {
        self.pending.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn notice(&self) -> serde_json::Value {
        let mut notice = serde_json::Map::new();
        if let Some(warning) = self
            .installed_warning
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            notice.insert("installed_warning".into(), warning.into());
        }
        let since = *self
            .pending_since
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let (true, Some((_, at))) = (self.restart_pending(), since) {
            let secs = at
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            notice.insert(
                "pending_restart".into(),
                serde_json::json!({
                    "since": orq_core::storage::readable_utc(secs).replace(' ', "T"),
                    "runs": (self.active)(),
                    "releases": (self.merges)(),
                }),
            );
        }
        if notice.is_empty() {
            serde_json::Value::Null
        } else {
            notice.into()
        }
    }
}

/// The running servers as another process sees them, from the files they keep: their build, whether a
/// restart waits for idle, the installed orq's build, and the runs the restart waits for. It only reads, so
/// it never restarts anything and leaves a left-over file where it is.
pub(crate) struct ServeFiles {
    roots: orq_core::storage::StorageRoots,
    installed: PathBuf,
}

impl ServeFiles {
    /// Reads the servers under `roots`, with the installed orq at `installed`.
    pub(crate) fn new(roots: orq_core::storage::StorageRoots, installed: PathBuf) -> Self {
        ServeFiles { roots, installed }
    }
}

impl orq_core::remote_inbox::ServerControl for ServeFiles {
    fn status(&self) -> serde_json::Value {
        let running = servers(&self.roots, false)
            .into_iter()
            .find_map(|server| server.version);
        let installed = version_probe(
            &self.installed.clone().into_os_string(),
            SERVE_FILES_VERSION_TIMEOUT,
        )
        .map(|out| out.trim().to_string())
        .filter(|out| !out.is_empty());
        let (active_runs, unreadable) = match waited_runs(&self.roots.state) {
            Ok(runs) => (runs, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        let active_runs: Vec<serde_json::Value> = active_runs
            .into_iter()
            .map(|run| serde_json::json!({ "project": run.project, "run": run.run_id, "feature": run.feature, "step": run.step }))
            .collect();
        serde_json::json!({
            "newer_installed": matches!((&running, &installed), (Some(running), Some(installed)) if running != installed),
            "running": running,
            "installed": installed,
            "restart_pending": self.restart_pending(),
            "active_runs": active_runs,
            "active_runs_unreadable": unreadable,
        })
    }

    fn restart_when_idle(&self) -> Result<usize, String> {
        Err("only orq serve itself restarts; ask for it in Settings".to_string())
    }

    fn cancel_restart(&self) -> bool {
        false
    }

    fn restart_pending(&self) -> bool {
        servers(&self.roots, false)
            .iter()
            .any(|server| pending_restart_file(&self.roots, server.pid).exists())
    }
}

/// The systemd user unit `orq serve install` writes.
const UNIT: &str = "orq-serve.service";

/// `orq serve install [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]]`: writes
/// the systemd user unit that runs `orq serve` with these flags and restarts it after a crash or a reboot, then
/// enables and starts it. Linger, which keeps it running with no session open, is only named, never turned on.
fn install_command(args: &[OsString]) -> ExitCode {
    let flags = match ServeFlags::parse(args, false) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let repo = match flags.repo().and_then(|repo| {
        repo.canonicalize().map_err(|err| {
            fail(format!(
                "cannot find the repository {}: {:?}",
                repo.display(),
                err.kind()
            ))
        })
    }) {
        Ok(repo) => repo,
        Err(code) => return code,
    };
    // What `orq serve` itself would refuse is refused here, before a unit is written that could only fail.
    if let Some(Err(reason)) = flags
        .passkey_host
        .as_deref()
        .map(orq_core::passkey_register::PasskeyHost::from_setting)
    {
        return fail(reason);
    }
    if let Err(err) = orq_git::resolve_project(&repo) {
        return fail(format!("cannot resolve project: {err:?}"));
    }
    let binary = match std::env::current_exe() {
        Ok(exe) => match restart_target(&exe, &installed_binary()) {
            Ok(binary) => binary,
            Err(why) => return fail(format!("cannot install orq serve: {why}")),
        },
        Err(err) => return fail(format!("cannot find the running orq: {:?}", err.kind())),
    };
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq directories: {err}")),
    };
    // A server started by hand on the address would keep the unit's from starting; it is named, never stopped.
    if let Some(server) = live_servers(&roots).into_iter().find(|server| {
        server.unit.as_deref() != Some(UNIT) && same_address(&server.listen, &flags.listen)
    }) {
        return fail(format!("orq serve (pid {}) already listens on {}, not under systemd; stop it first (kill {}), then install again", server.pid, server.listen, server.pid));
    }
    let path = match unit_path() {
        Ok(path) => path,
        Err(code) => return code,
    };
    let mut words: Vec<String> = vec![
        binary.display().to_string(),
        "serve".into(),
        "--repo".into(),
        repo.display().to_string(),
        "--listen".into(),
        flags.listen.clone(),
    ];
    if let Some(host) = &flags.passkey_host {
        words.extend(["--passkey-host".into(), host.clone()]);
        if !flags.loopback_token {
            words.push("--no-loopback-token".into());
        }
    }
    let (service_path, dropped) = service_path(&std::env::var("PATH").unwrap_or_default());
    println!("orq serve: the service's PATH: {service_path}");
    for (why, entry) in &dropped {
        println!("orq serve: left out of the service's PATH ({why}): {entry}");
    }
    for warning in harness_warnings(&repo, &service_path) {
        println!("orq serve: {warning}");
    }
    let unit = unit_text(&words, &service_path);
    let before = match read_unit(&path) {
        Ok(before) => before,
        Err(code) => return code,
    };
    let unchanged = before.as_deref() == Some(unit.as_str());
    // An unchanged unit that is enabled and running is left alone; one an earlier install could not enable or
    // start, or that was stopped since, is enabled and started.
    if unchanged && unit_state().is_ok_and(|state| state.running()) {
        println!(
            "orq serve: already installed ({}), nothing changed",
            path.display()
        );
    } else if unchanged {
        if let Err(why) = systemctl_each(&[&["daemon-reload"], &["enable", "--now", UNIT]]) {
            return fail(why);
        }
        println!(
            "orq serve: {} was installed but not running; enabled and started it",
            path.display()
        );
    } else {
        if let Err(err) = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, &unit))
        {
            return fail(format!("cannot write {}: {:?}", path.display(), err.kind()));
        }
        // A new unit is enabled and started; a changed one is restarted, so the server runs with the new flags.
        let calls: &[&[&str]] = if before.is_none() {
            &[&["daemon-reload"], &["enable", "--now", UNIT]]
        } else {
            &[&["daemon-reload"], &["enable", UNIT], &["restart", UNIT]]
        };
        if let Err(why) = systemctl_each(calls) {
            // The server still runs from the unit that was there, so that unit is put back: installing again
            // then sees a change and applies it, instead of taking the running server for the new one.
            if let Some(old) = &before {
                if let Err(err) = std::fs::write(&path, old) {
                    return fail(format!(
                        "{why}; and cannot put back the previous {}: {:?}",
                        path.display(),
                        err.kind()
                    ));
                }
                let _ = systemctl(&["daemon-reload"]);
            }
            return fail(why);
        }
        let done = if before.is_none() {
            "installed"
        } else {
            "updated"
        };
        println!("orq serve: {done} {} and started it", path.display());
    }
    if !linger_on() {
        println!(
            "it stops when you log out; to keep it running, run: loginctl enable-linger {}",
            user_name()
        );
    }
    ExitCode::SUCCESS
}

/// `orq serve uninstall`: stops and disables the unit and removes its file. Logs, the token and the runs stay.
fn uninstall_command() -> ExitCode {
    let path = match unit_path() {
        Ok(path) => path,
        Err(code) => return code,
    };
    if !path.exists() {
        println!("orq serve: not installed (no {})", path.display());
        return ExitCode::SUCCESS;
    }
    // Stopped first, so a failure leaves the file for another try.
    if let Err(why) = systemctl(&["disable", "--now", UNIT]) {
        return fail(why);
    }
    if let Err(err) = std::fs::remove_file(&path) {
        return fail(format!(
            "cannot remove {}: {:?}",
            path.display(),
            err.kind()
        ));
    }
    if let Err(why) = systemctl(&["daemon-reload"]) {
        return fail(why);
    }
    println!("orq serve: stopped and removed {}", path.display());
    ExitCode::SUCCESS
}

/// `orq serve status`: whether the unit is installed, enabled and active, how often it restarted, linger, the
/// binary it runs and its last 5 journal lines. What cannot be asked is shown as unknown, with why.
fn status_command() -> ExitCode {
    let path = match unit_path() {
        Ok(path) => path,
        Err(code) => return code,
    };
    let unit = match read_unit(&path) {
        Ok(unit) => unit,
        Err(code) => return code,
    };
    let Some(unit) = unit else {
        println!(
            "unit: not installed ({} is missing; `orq serve install` writes it)",
            path.display()
        );
        println!("linger: {}", if linger_on() { "yes" } else { "no" });
        return ExitCode::SUCCESS;
    };
    println!("unit: {}", path.display());
    match unit_state() {
        Ok(state) => {
            println!(
                "enabled: {}",
                if state.enabled == "enabled" {
                    "yes".to_string()
                } else {
                    format!("no ({})", state.enabled)
                }
            );
            println!(
                "active: {}",
                if state.active == "active" {
                    "yes".to_string()
                } else {
                    format!("no ({})", state.active)
                }
            );
            println!("restarts: {}", state.restarts);
        }
        Err(why) => println!("enabled, active, restarts: unknown ({why})"),
    }
    println!("linger: {}", if linger_on() { "yes" } else { "no" });
    println!(
        "binary: {}",
        unit_binary(&unit).unwrap_or_else(|| "unknown (no ExecStart in the unit)".into())
    );
    match systemd_path().or_else(|| unit_file_path(&unit)) {
        Some(service_path) => {
            println!("path: {service_path}");
            if let Some(repo) = unit_repo(&unit) {
                for warning in harness_warnings(Path::new(&repo), &service_path) {
                    println!("warning: {warning}");
                }
            }
        }
        None => println!("path: unknown (systemd's default; the unit sets none)"),
    }
    match system_call(
        "journalctl",
        &["--user", "-u", UNIT, "-n", "5", "--no-pager"],
    ) {
        Ok(lines) => {
            println!("last journal lines:");
            for line in lines.lines() {
                println!("  {line}");
            }
        }
        Err(why) => println!("last journal lines: unknown ({why})"),
    }
    ExitCode::SUCCESS
}

/// What systemd says of the unit; a field it did not give is `unknown`.
struct UnitState {
    enabled: String,
    active: String,
    restarts: String,
}

impl UnitState {
    /// Enabled, so it starts at boot, and running now.
    fn running(&self) -> bool {
        self.enabled == "enabled" && self.active == "active"
    }
}

/// Asks systemd whether the unit is enabled and active and how often it restarted.
fn unit_state() -> Result<UnitState, String> {
    let shown = systemctl(&[
        "show",
        UNIT,
        "-p",
        "UnitFileState",
        "-p",
        "ActiveState",
        "-p",
        "NRestarts",
    ])?;
    let field = |name: &str| {
        shown
            .lines()
            .find_map(|line| {
                line.strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix('='))
            })
            .filter(|value| !value.is_empty())
            .unwrap_or("unknown")
            .to_string()
    };
    Ok(UnitState {
        enabled: field("UnitFileState"),
        active: field("ActiveState"),
        restarts: field("NRestarts"),
    })
}

/// The binary a unit written by [`unit_text`] runs: the first word of its `ExecStart`, unquoted.
fn unit_binary(unit: &str) -> Option<String> {
    unit_words(unit)?.into_iter().next()
}

/// The project a unit written by [`unit_text`] serves: the word after `--repo` in its `ExecStart`.
fn unit_repo(unit: &str) -> Option<String> {
    let words = unit_words(unit)?;
    words
        .iter()
        .position(|word| word == "--repo")
        .and_then(|at| words.get(at + 1))
        .cloned()
}

/// The words of the `ExecStart` of a unit written by [`unit_text`], each unquoted.
fn unit_words(unit: &str) -> Option<Vec<String>> {
    let exec = unit
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))?;
    let mut words = Vec::new();
    let mut rest = exec;
    while let Some(quoted) = rest.trim_start().strip_prefix('"') {
        let (word, after) = unquote(quoted, true)?;
        words.push(word);
        rest = after;
    }
    (!words.is_empty()).then_some(words)
}

/// A word [`unit_quote`] or [`env_quote`] quoted, from just after its opening quote; the word and what
/// follows its closing quote. `dollar` says whether `$` was doubled, as only `ExecStart` does.
fn unquote(quoted: &str, dollar: bool) -> Option<(String, &str)> {
    let mut chars = quoted.char_indices();
    let mut word = String::new();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((word, &quoted[at + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => word.push('\n'),
                escaped => word.push(escaped),
            },
            '%' => {
                chars.next();
                word.push(c);
            }
            '$' if dollar => {
                chars.next();
                word.push(c);
            }
            c => word.push(c),
        }
    }
    None
}

/// The PATH the unit file gives the service: its `Environment="PATH=..."` line, unquoted.
fn unit_file_path(unit: &str) -> Option<String> {
    unit.lines()
        .find_map(|line| line.strip_prefix("Environment=\"PATH="))
        .and_then(|quoted| unquote(quoted, false))
        .map(|(path, _)| path)
}

/// The PATH systemd gives the service, drop-ins and all: the `PATH=` in `systemctl show -p Environment`.
/// `None` when systemd does not say.
fn systemd_path() -> Option<String> {
    let shown = systemctl(&["show", UNIT, "-p", "Environment"]).ok()?;
    let assignments = shown
        .lines()
        .find_map(|line| line.strip_prefix("Environment="))?;
    environment_words(assignments)
        .into_iter()
        .rev()
        .find_map(|word| word.strip_prefix("PATH=").map(str::to_string))
}

/// The assignments in systemd's `Environment=` value: separated by spaces, a word in double quotes may hold
/// one, and C escapes (`\n`, `\t`, `\\`, `\"`, `\xNN`, `\NNN`, …) stand for the character or byte they name.
fn environment_words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Vec<u8> = Vec::new();
    let mut quoted = false;
    let bytes = value.as_bytes();
    let mut at = 0;
    let finish = |word: &mut Vec<u8>, words: &mut Vec<String>| {
        if !word.is_empty() {
            words.push(String::from_utf8_lossy(&std::mem::take(word)).into_owned());
        }
    };
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        match byte {
            b'"' => quoted = !quoted,
            b' ' if !quoted => finish(&mut word, &mut words),
            b'\\' if at < bytes.len() => {
                let escape = bytes[at];
                at += 1;
                let digits = |at: usize, count: usize, radix: u32| {
                    std::str::from_utf8(bytes.get(at..at + count)?)
                        .ok()
                        .and_then(|text| u8::from_str_radix(text, radix).ok())
                };
                match escape {
                    b'a' => word.push(0x07),
                    b'b' => word.push(0x08),
                    b'f' => word.push(0x0c),
                    b'n' => word.push(b'\n'),
                    b'r' => word.push(b'\r'),
                    b't' => word.push(b'\t'),
                    b'v' => word.push(0x0b),
                    b'x' => match digits(at, 2, 16) {
                        Some(decoded) => {
                            word.push(decoded);
                            at += 2;
                        }
                        None => word.push(b'x'),
                    },
                    b'0'..=b'7' => match digits(at - 1, 3, 8) {
                        Some(decoded) => {
                            word.push(decoded);
                            at += 2;
                        }
                        None => word.push(escape),
                    },
                    other => word.push(other),
                }
            }
            other => word.push(other),
        }
    }
    finish(&mut word, &mut words);
    words
}

/// The unit this server runs under: `orq serve install`'s, when systemd started it from that unit. That unit
/// restarts it, so this is what makes it managed. `INVOCATION_ID` or `NOTIFY_SOCKET` alone is not enough: a
/// shell under some other unit (a terminal's) passes them on to whatever it starts.
pub(crate) fn own_unit() -> Option<String> {
    let unit = std::env::var("ORQ_SYSTEMD_UNIT")
        .ok()
        .filter(|unit| unit == UNIT)?;
    std::env::var_os("INVOCATION_ID")
        .filter(|id| !id.is_empty())
        .map(|_| unit)
}

/// Whether a server listening on `listening` holds `wanted`: the same port, on the same address or with
/// either one every address. An address that does not resolve holds nothing.
fn same_address(listening: &str, wanted: &str) -> bool {
    use std::net::ToSocketAddrs;
    let resolve = |address: &str| {
        address
            .to_socket_addrs()
            .map(|all| all.collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let (held, asked) = (resolve(listening), resolve(wanted));
    held.iter().any(|held| {
        asked.iter().any(|asked| {
            held.port() == asked.port()
                && (held.ip() == asked.ip()
                    || held.ip().is_unspecified()
                    || asked.ip().is_unspecified())
        })
    })
}

/// The unit file: `$XDG_CONFIG_HOME/systemd/user/orq-serve.service`, or under `~/.config`; a failure without either.
fn unit_path() -> Result<PathBuf, ExitCode> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let Some(config) =
        absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))
    else {
        return Err(fail("cannot locate the systemd user directory: neither XDG_CONFIG_HOME nor HOME is an absolute path"));
    };
    Ok(config.join("systemd/user").join(UNIT))
}

/// The unit file's text, `None` when there is none.
fn read_unit(path: &std::path::Path) -> Result<Option<String>, ExitCode> {
    match std::fs::read_to_string(path) {
        Ok(unit) => Ok(Some(unit)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(fail(format!(
            "cannot read {}: {:?}",
            path.display(),
            err.kind()
        ))),
    }
}

/// The unit that runs `exec`, the binary and its arguments. It restarts after any exit, at most 10 times in 10
/// minutes; it stops with SIGTERM, which lets the server finish what is in flight. Only the server is stopped
/// (`KillMode=process`): the runs it started go on, as they do when a hand-started server stops.
fn unit_text(exec: &[String], path: &str) -> String {
    let exec_start = exec
        .iter()
        .map(|word| unit_quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    let path = env_quote(&format!("PATH={path}"));
    format!(
        "# Written by `orq serve install`; `orq serve uninstall` removes it.\n\
         [Unit]\n\
         Description=orq serve (the Orq web server)\n\
         StartLimitIntervalSec=600\n\
         StartLimitBurst=10\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec_start}\n\
         Environment=ORQ_SYSTEMD_UNIT={UNIT}\n\
         Environment={path}\n\
         Restart=always\n\
         RestartSec=5\n\
         KillSignal=SIGTERM\n\
         KillMode=process\n\
         TimeoutStopSec=30\n\
         StandardOutput=journal\n\
         StandardError=journal\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// One word of a unit's command line in double quotes, so spaces and quotes stay in it and `%` and `$` are
/// not expanded.
fn unit_quote(word: &str) -> String {
    let mut quoted = String::from("\"");
    for c in word.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '%' => quoted.push_str("%%"),
            '$' => quoted.push_str("$$"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The PATH the unit gives the service, made from the install shell's `shell_path`, and the entries left out.
/// Folders under `$XDG_RUNTIME_DIR` are gone after a reboot: the first fnm shell folder there becomes fnm's
/// default alias when that exists, and the rest are dropped. A relative folder is dropped too: in the service
/// it would name a folder under whatever directory a run is in, not the shell's. Each folder is kept once, at
/// its first place. Each entry left out comes with why.
fn service_path(shell_path: &str) -> (String, Vec<(&'static str, String)>) {
    let runtime = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    let fnm_default = std::env::var_os("FNM_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/fnm"))
        })
        .map(|dir| dir.join("aliases/default/bin"))
        // A relative one would be read from whatever directory a run is in, so it is no default at all.
        .filter(|bin| bin.is_absolute() && bin.is_dir());
    let mut swapped = false;
    let mut kept: Vec<String> = Vec::new();
    let mut dropped = Vec::new();
    for entry in shell_path.split(':').filter(|entry| !entry.is_empty()) {
        let mut entry = entry.to_string();
        if !Path::new(&entry).is_absolute() {
            dropped.push(("relative", entry));
            continue;
        }
        if let Some(runtime) = runtime
            .as_deref()
            .filter(|runtime| Path::new(&entry).starts_with(runtime))
        {
            let fnm_shell = Path::new(&entry)
                .strip_prefix(runtime)
                .is_ok_and(|rest| rest.starts_with("fnm_multishells"));
            match fnm_default.as_ref().filter(|_| fnm_shell && !swapped) {
                Some(default) => {
                    swapped = true;
                    entry = default.display().to_string();
                }
                None => {
                    dropped.push(("gone after a reboot", entry));
                    continue;
                }
            }
        }
        if !kept.contains(&entry) {
            kept.push(entry);
        }
    }
    (kept.join(":"), dropped)
}

/// The harnesses the project's runs start by default: its implementer's and its reviewer's. When its
/// models cannot be worked out, `claude`, the one every run's implementer needs.
fn project_harnesses(repo: &Path) -> Vec<String> {
    let resolved = orq_git::resolve_project(repo)
        .map_err(|err| format!("{err:?}"))
        .and_then(|project| {
            let (profiles, reviewers) = crate::load_model_config(&project.root)?;
            let agents = crate::project_agents(&project)?;
            orq_features::resolve_project_run_models(
                &profiles,
                &reviewers,
                &orq_features::RunSelection::default(),
                &agents,
            )
            .map_err(|err| err.to_string())
        });
    let mut harnesses = match resolved {
        Ok(models) => vec![models.implementer.harness, models.reviewer.harness],
        Err(_) => vec!["claude".to_string()],
    };
    harnesses.dedup();
    harnesses
}

/// A warning for each of the project's harnesses that is not on `path`.
pub(crate) fn harness_warnings(repo: &Path, path: &str) -> Vec<String> {
    project_harnesses(repo)
        .into_iter()
        .filter(|harness| !on_path(harness, path))
        .map(|harness| {
            format!("runs will fail: {harness} is not on the PATH the service gets ({path})")
        })
        .collect()
}

/// Whether an executable `name` is in one of `path`'s folders.
fn on_path(name: &str, path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.split(':').filter(|dir| !dir.is_empty()).any(|dir| {
        std::fs::metadata(Path::new(dir).join(name))
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

/// One `Environment=` assignment in double quotes. systemd expands `%` specifiers there but never `$`
/// variables, so only `%` is doubled; a `$` stays as it is.
fn env_quote(assignment: &str) -> String {
    let mut quoted = String::from("\"");
    for c in assignment.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// How long a call to `systemctl`, `loginctl` or `journalctl` may take before it is given up on.
const SYSTEM_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// `systemctl --user <args>`; its output, or why it failed.
fn systemctl(args: &[&str]) -> Result<String, String> {
    let mut all = vec!["--user"];
    all.extend_from_slice(args);
    system_call("systemctl", &all)
}

/// Each `systemctl --user` call in turn, stopping at the first that fails.
fn systemctl_each(calls: &[&[&str]]) -> Result<(), String> {
    calls
        .iter()
        .try_for_each(|call| systemctl(call).map(|_| ()))
}

/// Runs `program` with `args`, bounded by [`SYSTEM_CALL_TIMEOUT`]; its standard output when it succeeds, else
/// why not, with what it said on standard error.
fn system_call(program: &str, args: &[&str]) -> Result<String, String> {
    system_call_within(program, args, SYSTEM_CALL_TIMEOUT)
}

/// [`system_call`] bounded by `timeout`: a call still running then is killed.
fn system_call_within(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    let shown = format!("{program} {}", args.join(" "));
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("cannot run `{shown}`: {:?}", err.kind()))?;
    let read = |stream: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_string(&mut text);
            }
            let _ = tx.send(text);
        });
        rx
    };
    let out = read(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = read(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("`{shown}` did not finish within {timeout:?}"));
            }
        }
    };
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    let stdout = out.recv_timeout(left).unwrap_or_default();
    let stderr = err.recv_timeout(left).unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        Err(format!("`{shown}` failed ({status}): {}", stderr.trim()))
    }
}

/// This user's name for `loginctl`: `$USER`, else the user id.
fn user_name() -> String {
    // SAFETY: getuid cannot fail.
    std::env::var("USER")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| unsafe { libc::getuid() }.to_string())
}

/// Whether linger is on for this user, so the unit runs with no session open; unknown counts as off.
fn linger_on() -> bool {
    system_call("loginctl", &["show-user", &user_name(), "-p", "Linger"])
        .is_ok_and(|out| out.trim() == "Linger=yes")
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    #[test]
    fn a_system_tool_that_hangs_is_killed_at_the_deadline_and_one_that_is_missing_is_named() {
        let started = std::time::Instant::now();
        let hung = system_call_within("sleep", &["30"], std::time::Duration::from_millis(200))
            .unwrap_err();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "waited {:?}",
            started.elapsed()
        );
        assert_eq!(hung, "`sleep 30` did not finish within 200ms");
        let missing = system_call("orq-no-such-tool-anywhere", &["show"]).unwrap_err();
        assert_eq!(
            missing,
            "cannot run `orq-no-such-tool-anywhere show`: NotFound"
        );
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-unit-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn live_servers_only_names_a_pid_that_is_the_files_own_and_a_real_process_id() {
        use std::os::fd::AsRawFd;
        let base = temp("live");
        let roots = orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        let dir = serve_dir(&roots);
        std::fs::create_dir_all(&dir).unwrap();
        // Each file held as its server holds it, so all of them look live.
        let held: Vec<std::fs::File> = [("0", 0u64), ("4294967295", 4_294_967_295), ("7", 8), ("9", 9)]
            .into_iter()
            .map(|(stem, pid)| {
                let path = dir.join(format!("{stem}.json"));
                std::fs::write(&path, serde_json::json!({ "pid": pid, "exe": "/usr/local/bin/orq", "listen": "127.0.0.1:1" }).to_string()).unwrap();
                let file = std::fs::File::open(&path).unwrap();
                // SAFETY: flock on a descriptor the test owns.
                assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
                file
            })
            .collect();
        let pids: Vec<u32> = live_servers(&roots)
            .iter()
            .map(|server| server.pid)
            .collect();
        assert_eq!(pids, vec![9], "pid 0 signals a process group, a pid past pid_t wraps to one, and a pid that is not the file's own is not this server");
        drop(held);
    }

    #[test]
    fn only_a_forced_restart_skips_the_servers_own_idle_check() {
        // An unforced --now found no run active, but one may start before the server takes the signal: the
        // server looks again (as when idle), so the restart never goes ahead over it.
        assert_eq!(restart_signal(false, false), libc::SIGUSR1);
        assert_eq!(restart_signal(true, false), libc::SIGUSR1);
        assert_eq!(restart_signal(true, true), libc::SIGUSR2);
    }

    #[test]
    fn runnable_needs_execute_permission_for_this_user_not_just_any_execute_bit() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return; // root may run any file with an execute bit
        }
        let dir = temp("others-only");
        let path = dir.join("orq");
        executable(&path);
        // The owner's bits apply to the owner, so `r--` wins over the others' `x`.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o645)).unwrap();
        let refused = runnable(&path).unwrap_err();
        assert!(refused.contains("not executable"), "{refused}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o744)).unwrap();
        assert_eq!(runnable(&path), Ok(()));
    }

    fn executable(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn restart_target_is_refused_unless_it_is_an_executable_file_so_the_server_never_stops_for_nothing(
    ) {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("unrunnable");
        let built = dir.join("repo/target/release/orq");
        let plain = dir.join("bin/orq");
        std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
        std::fs::write(&plain, "").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused = restart_target(&built, &plain).unwrap_err();
        assert!(
            refused.contains("not executable") && refused.contains(&plain.display().to_string()),
            "{refused}"
        );
        let removed = dir.join("usr/local/bin/orq");
        let refused = restart_target(&removed, &plain).unwrap_err();
        assert!(
            refused.contains(&removed.display().to_string()),
            "an installed binary that is gone is refused: {refused}"
        );
        let folder = dir.join("folder/orq");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(
            restart_target(&folder, &plain).is_err(),
            "a directory is not a binary"
        );
        assert!(
            restart_target(&plain, &plain).is_err(),
            "nor is a file without the execute bit"
        );
    }

    #[test]
    fn restart_target_keeps_an_installed_binary_and_never_one_under_target() {
        let dir = temp("target");
        let installed = dir.join("bin/orq");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        executable(&installed);
        let usr = dir.join("usr/local/bin/orq");
        executable(&usr);
        assert_eq!(
            restart_target(&usr, &installed),
            Ok(usr.clone()),
            "an installed binary re-execs itself"
        );
        let built = dir.join("repo/target/release/orq");
        assert_eq!(
            restart_target(&built, &installed),
            Ok(installed.clone()),
            "a build under target/ restarts into the installed one"
        );
        let deleted = PathBuf::from(format!("{} (deleted)", built.display()));
        assert_eq!(restart_target(&deleted, &installed), Ok(installed.clone()));
        let missing = dir.join("nothing/orq");
        let refused = restart_target(&built, &missing).unwrap_err();
        assert!(
            refused.contains("target/") && refused.contains(&missing.display().to_string()),
            "{refused}"
        );
        let also_built = dir.join("other/target/debug/orq");
        executable(&also_built);
        assert!(
            restart_target(&built, &also_built).is_err(),
            "an installed path under target/ is no better"
        );
    }

    #[test]
    fn a_restart_a_new_orq_asked_for_is_dropped_when_a_broken_one_replaces_it_before_idle() {
        use super::restart_control_tests::{control, fresh_dir, install_shell, reinstall, script};
        use orq_core::remote_inbox::ServerControl;
        use std::sync::{Arc, Mutex};
        let dir = fresh_dir("broken-replacement");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let active = Arc::new(Mutex::new(vec!["run-1".to_string()]));
        let control = control(active.clone(), Ok(installed.clone()), installed.clone());
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 10);
        control.look_at_installed().expect("a new orq is news");
        assert!(control.restart_pending());
        install_shell(&dir, "exit 139", 20);
        let said = control.look_at_installed().expect("a broken orq is said");
        assert!(said.contains("--version"), "{said}");
        active.lock().unwrap().clear();
        assert!(
            !control.restart_pending() && !control.due(),
            "the server never restarts into an orq it ignores"
        );
        assert!(control.notice()["pending_restart"].is_null());
        reinstall(&dir, "orq 2.0.1 (eeeeeee 2026-03-02T00:00:00Z)", 30);
        control
            .look_at_installed()
            .expect("a good orq again is news");
        assert!(control.restart_pending() && control.due());
    }

    #[test]
    fn a_new_installed_orq_asks_for_no_restart_that_would_start_another_binary() {
        use super::restart_control_tests::{control, fresh_dir, reinstall, script};
        use orq_core::remote_inbox::ServerControl;
        let dir = fresh_dir("other-binary");
        let running = script(&fresh_dir("other-binary-running"), "orq 1.0.1");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let control = control(Default::default(), Ok(running.clone()), installed.clone());
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 10);
        let said = control.look_at_installed().expect("a new orq is news");
        assert!(
            said.contains("cannot restart")
                && said.contains(&running.display().to_string())
                && said.contains(&installed.display().to_string()),
            "{said}"
        );
        assert!(
            !control.restart_pending(),
            "a restart would start {}, not the new orq",
            running.display()
        );
    }

    #[test]
    fn past_its_max_wait_each_look_at_a_restart_reads_the_runs_once() {
        use orq_core::remote_inbox::ServerControl;
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        use std::sync::Arc;
        let reads = Arc::new(AtomicUsize::new(0));
        let control = RestartControl::new(
            "orq 1.0.0".into(),
            PathBuf::from("/nonexistent/orq"),
            Box::new({
                let reads = reads.clone();
                move || {
                    reads.fetch_add(1, SeqCst);
                    vec!["run-1".to_string()]
                }
            }),
            Box::new(|| Ok(PathBuf::from("/usr/local/bin/orq"))),
        )
        .with_settings(Box::new(|| RestartSettings {
            max_wait: std::time::Duration::ZERO,
            ..RestartSettings::default()
        }))
        .holds_for(Box::new({
            let reads = reads.clone();
            move || {
                reads.fetch_add(1, SeqCst);
                Vec::new()
            }
        }));
        control.restart_when_idle().unwrap();
        reads.store(0, SeqCst);
        assert!(control.due(), "the wait is over and no run is held");
        assert_eq!(reads.load(SeqCst), 1, "one read of the runs for one look");
    }
}

#[cfg(test)]
mod version_probe_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Runs `version_probe` on a stub with `body` as its script, with a short
    /// `timeout`; a probe still running after 20s fails the test instead of
    /// hanging the suite. Returns (answer, elapsed).
    fn probe(tag: &str, body: &str, timeout: Duration) -> (Option<String>, Duration) {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-version-probe-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("orq-stub");
        orq_test_support::write_executable(&bin, &format!("#!/bin/sh\n{body}\n"));
        probe_bin(bin.into_os_string(), timeout)
    }

    fn probe_bin(bin: OsString, timeout: Duration) -> (Option<String>, Duration) {
        let started = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(version_probe(&bin, timeout));
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("version_probe did not return within 20s");
        (answer, started.elapsed())
    }

    #[test]
    fn a_binary_that_answers_gives_its_trimmed_version() {
        let (answer, _) = probe("answers", "echo '  orq 1.2.3  '", Duration::from_secs(5));
        assert_eq!(answer.as_deref(), Some("orq 1.2.3"));
    }

    #[test]
    fn a_binary_that_fails_or_is_missing_gives_no_version() {
        let (failed, _) = probe("fails", "echo 'orq 1.2.3'; exit 1", Duration::from_secs(5));
        assert_eq!(failed, None);
        let missing = orq_test_support::process_temp_dir().join("orq-version-probe-no-such-bin");
        let (missing, _) = probe_bin(missing.into_os_string(), Duration::from_secs(5));
        assert_eq!(missing, None);
    }

    #[test]
    fn a_binary_that_floods_stdout_is_cut_off_and_gives_no_version() {
        let (answer, elapsed) = probe("floods", "exec yes flood", Duration::from_secs(5));
        assert_eq!(answer, None);
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
    }

    #[test]
    fn a_stalled_binary_is_killed_at_the_timeout() {
        let (answer, elapsed) = probe("stalls", "exec sleep 60", Duration::from_millis(500));
        assert_eq!(answer, None);
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }

    #[test]
    fn a_binary_that_closes_stdout_and_keeps_running_is_killed_at_the_timeout() {
        let (answer, elapsed) = probe(
            "closes-stdout",
            "echo 'orq 1.2.3'\nexec 1>&-\nexec sleep 60",
            Duration::from_millis(500),
        );
        assert_eq!(answer, None);
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }
}

#[cfg(test)]
mod restart_control_tests {
    use super::*;
    use orq_core::remote_inbox::ServerControl;
    use std::sync::{Arc, Mutex};

    pub(super) fn control(
        active: Arc<Mutex<Vec<String>>>,
        target: Result<PathBuf, String>,
        installed: PathBuf,
    ) -> RestartControl {
        RestartControl::new(
            "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)".into(),
            installed,
            Box::new(move || active.lock().unwrap().clone()),
            Box::new(move || target.clone()),
        )
    }

    /// Installs at `dir/orq` a script printing `version`. It is written with
    /// `write_executable`, so a fork in another test thread cannot make running it
    /// fail as busy (ETXTBSY).
    pub(super) fn script(dir: &std::path::Path, version: &str) -> PathBuf {
        let path = dir.join("orq");
        let tmp = dir.join("orq.tmp");
        orq_test_support::write_executable(&tmp, &format!("#!/bin/sh\necho '{version}'\n"));
        std::fs::rename(&tmp, &path).unwrap();
        path
    }

    #[test]
    fn restart_waits_for_active_runs_and_cancel_stops_it() {
        let active = Arc::new(Mutex::new(vec!["run-1".to_string()]));
        let control = control(
            active.clone(),
            Ok(PathBuf::from("/usr/local/bin/orq")),
            PathBuf::from("/nonexistent/orq"),
        );
        assert!(!control.due(), "nothing was asked");
        assert_eq!(control.restart_when_idle(), Ok(1));
        assert!(control.restart_pending());
        assert_eq!(control.status()["waiting_for"], 1);
        assert!(!control.due(), "a run is active");
        active.lock().unwrap().clear();
        assert!(control.due(), "no run is active any more");
        assert!(control.cancel_restart());
        assert!(!control.due() && !control.restart_pending());
        assert!(!control.cancel_restart(), "nothing is pending now");
    }

    #[test]
    fn restart_is_refused_without_a_binary_to_start() {
        let control = control(
            Arc::default(),
            Err("no installed orq".into()),
            PathBuf::from("/nonexistent/orq"),
        );
        assert_eq!(control.restart_when_idle(), Err("no installed orq".into()));
        assert!(!control.restart_pending());
    }

    #[test]
    fn restart_status_reads_the_installed_version_again_only_when_the_file_changes() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let installed = script(&dir, "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)");
        let control = control(Arc::default(), Ok(installed.clone()), installed.clone());
        let status = control.status();
        assert_eq!(
            status["running"],
            "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)"
        );
        assert_eq!(
            status["installed"],
            "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)"
        );
        assert_eq!(status["newer_installed"], false);
        assert_eq!(status["restart_pending"], false);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        script(&dir, "orq 1.1.0 (bbbbbbb 2026-02-01T00:00:00Z)");
        let status = control.status();
        assert_eq!(
            status["installed"],
            "orq 1.1.0 (bbbbbbb 2026-02-01T00:00:00Z)"
        );
        assert_eq!(status["newer_installed"], true);
        std::fs::remove_file(&installed).unwrap();
        assert_eq!(
            control.status()["installed"],
            serde_json::Value::Null,
            "no installed orq"
        );
        assert_eq!(control.status()["newer_installed"], false);
    }

    #[test]
    fn a_waiting_restart_is_noted_in_a_file_until_it_is_cancelled() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("serve").join("1.restart-pending");
        let control = control(
            Arc::default(),
            Ok(PathBuf::from("/usr/local/bin/orq")),
            PathBuf::from("/nonexistent/orq"),
        )
        .notes_pending_in(file.clone());
        assert!(!file.exists(), "nothing was asked");
        control.restart_when_idle().unwrap();
        assert!(file.exists(), "the restart waits");
        assert!(control.cancel_restart());
        assert!(!file.exists(), "the restart was cancelled");
    }

    /// A fresh directory for one test.
    pub(super) fn fresh_dir(tag: &str) -> PathBuf {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Installs `version` at `dir/orq` with a modification time later than any before it.
    pub(super) fn reinstall(dir: &std::path::Path, version: &str, seconds_later: u64) -> PathBuf {
        let path = script(dir, version);
        // Read-only: a writable handle a fork could inherit would make the script busy again.
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(
                std::time::SystemTime::now() + std::time::Duration::from_secs(seconds_later),
            )
            .unwrap();
        path
    }

    #[test]
    fn a_new_installed_orq_asks_for_a_restart_when_idle_once_for_each_change_of_the_file() {
        let dir = fresh_dir("new-binary");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let control = control(
            Arc::new(Mutex::new(vec!["run-1".to_string()])),
            Ok(installed.clone()),
            installed.clone(),
        );
        // The first look probes the orq installed when the server started: it differs from the running one.
        let said = control
            .look_at_installed()
            .expect("another orq installed at start is news");
        assert!(
            said.contains("orq 1.0.1") && said.contains("waiting for 1 run"),
            "{said}"
        );
        assert!(control.restart_pending());
        assert!(control.cancel_restart());
        assert_eq!(
            control.look_at_installed(),
            None,
            "the same file is not asked again"
        );
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 10);
        let said = control.look_at_installed().expect("a new orq is news");
        assert!(
            said.contains("orq 2.0.0") && said.contains("waiting for 1 run"),
            "{said}"
        );
        assert!(control.restart_pending());
        assert!(control.cancel_restart());
        assert_eq!(
            control.look_at_installed(),
            None,
            "a cancelled restart is not asked again for the same file"
        );
        assert!(!control.restart_pending());
    }

    /// Installs at `dir/orq` a script running `body` (shell), with a modification time `seconds_later`.
    pub(super) fn install_shell(dir: &std::path::Path, body: &str, seconds_later: u64) -> PathBuf {
        let path = dir.join("orq");
        let tmp = dir.join("orq.tmp");
        orq_test_support::write_executable(&tmp, &format!("#!/bin/sh\n{body}\n"));
        std::fs::rename(&tmp, &path).unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(
                std::time::SystemTime::now() + std::time::Duration::from_secs(seconds_later),
            )
            .unwrap();
        path
    }

    #[test]
    fn an_installed_orq_that_fails_its_version_is_ignored_with_a_warning_until_the_file_changes() {
        let dir = fresh_dir("broken-binary");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let control = control(
            Arc::new(Mutex::new(vec!["run-1".to_string()])),
            Ok(installed.clone()),
            installed.clone(),
        );
        assert_eq!(control.notice(), serde_json::Value::Null, "nothing to show");
        install_shell(&dir, "exit 139", 10);
        let said = control.look_at_installed().expect("a broken orq is said");
        assert!(said.contains("--version"), "{said}");
        assert!(!control.restart_pending());
        let warning = control.notice()["installed_warning"]
            .as_str()
            .expect("a warning")
            .to_string();
        assert!(warning.contains("--version"), "{warning}");
        assert!(!warning.contains(&dir.display().to_string()), "{warning}");
        assert_eq!(
            control.look_at_installed(),
            None,
            "the same file is not asked again"
        );
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 20);
        assert!(control.look_at_installed().is_some());
        assert!(control.restart_pending());
        assert!(
            control.notice()["installed_warning"].is_null(),
            "{}",
            control.notice()
        );
    }

    #[test]
    fn a_manual_ask_made_during_an_automatic_one_keeps_the_restart_when_a_broken_orq_replaces_the_new_one(
    ) {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::{OnceLock, Weak};
        let dir = fresh_dir("manual-during-automatic");
        let installed = script(&dir, "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)");
        let me: Arc<OnceLock<Weak<RestartControl>>> = Arc::default();
        let asked = Arc::new(AtomicBool::new(false));
        let control = Arc::new(RestartControl::new(
            "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)".into(),
            installed.clone(),
            Box::new({
                let (me, asked) = (me.clone(), asked.clone());
                move || {
                    // Someone asks from the web while the automatic ask is under way.
                    if !asked.swap(true, SeqCst) {
                        if let Some(control) = me.get().and_then(Weak::upgrade) {
                            control.restart_when_idle().unwrap();
                        }
                    }
                    vec!["run-1".to_string()]
                }
            }),
            Box::new({
                let installed = installed.clone();
                move || Ok(installed.clone())
            }),
        ));
        me.set(Arc::downgrade(&control)).unwrap();
        assert_eq!(control.look_at_installed(), None, "the running build");
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 10);
        assert!(control.look_at_installed().is_some(), "a new orq is news");
        assert!(
            asked.load(SeqCst),
            "the manual ask came during the automatic one"
        );
        install_shell(&dir, "exit 139", 20);
        assert!(
            control.look_at_installed().is_some(),
            "the broken orq is said"
        );
        assert!(
            control.restart_pending(),
            "a restart someone asked for is never dropped with a broken orq"
        );
    }

    #[test]
    fn a_sandboxed_test_server_never_looks_at_the_machines_installed_orq() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                vars.iter()
                    .find(|(var, _)| *var == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        assert_eq!(
            installed_binary_in(env(&[])),
            PathBuf::from("/usr/local/bin/orq")
        );
        assert_eq!(
            installed_binary_in(env(&[("ORQ_INSTALLED_BINARY", "/opt/orq")])),
            PathBuf::from("/opt/orq")
        );
        assert_eq!(
            installed_binary_in(env(&[
                ("ORQ_TEST_SANDBOX", "1"),
                ("ORQ_INSTALLED_BINARY", "/opt/orq")
            ])),
            PathBuf::from("/opt/orq"),
            "a test names its stand-in"
        );
        let sandboxed = installed_binary_in(env(&[("ORQ_TEST_SANDBOX", "1")]));
        assert_ne!(sandboxed, PathBuf::from("/usr/local/bin/orq"));
        assert!(
            std::fs::metadata(&sandboxed).is_err(),
            "nothing can be installed at {}",
            sandboxed.display()
        );
    }

    #[test]
    fn an_installed_orq_slow_to_answer_its_version_is_given_ten_seconds() {
        let dir = fresh_dir("slow-binary");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let control = control(Arc::default(), Ok(installed.clone()), installed.clone());
        install_shell(
            &dir,
            "sleep 4; echo 'orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)'",
            10,
        );
        let said = control.look_at_installed().expect("a new orq is news");
        assert!(said.contains("orq 2.0.0"), "{said}");
        assert!(control.notice()["installed_warning"].is_null());
    }

    #[test]
    fn the_restart_settings_are_read_from_the_machine_config_with_their_defaults() {
        let defaults = RestartSettings::from_config("remote_actions = true\n");
        assert!(defaults.on_new_binary);
        assert_eq!(defaults.max_wait, std::time::Duration::from_secs(60 * 60));
        let set =
            RestartSettings::from_config("restart_on_new_binary = false\nrestart_max_wait = 15\n");
        assert!(!set.on_new_binary);
        assert_eq!(set.max_wait, std::time::Duration::from_secs(15 * 60));
        assert_eq!(
            RestartSettings::from_config("not toml ["),
            RestartSettings::default()
        );
    }

    #[test]
    fn with_restart_on_new_binary_off_a_new_installed_orq_asks_for_nothing() {
        let dir = fresh_dir("setting-off");
        let installed = script(&dir, "orq 1.0.1 (ccccccc 2026-01-02T00:00:00Z)");
        let control = control(Arc::default(), Ok(installed.clone()), installed.clone())
            .with_settings(Box::new(|| RestartSettings {
                on_new_binary: false,
                ..RestartSettings::default()
            }));
        reinstall(&dir, "orq 2.0.0 (ddddddd 2026-03-01T00:00:00Z)", 10);
        assert_eq!(control.look_at_installed(), None);
        assert!(!control.restart_pending());
    }

    #[test]
    fn past_its_max_wait_a_restart_goes_when_no_run_is_held_and_no_release_is_owed() {
        let held = Arc::new(Mutex::new(vec!["run-1".to_string()]));
        let owed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_wait = Arc::new(Mutex::new(std::time::Duration::from_secs(3600)));
        let read_wait = max_wait.clone();
        let read_owed = owed.clone();
        let control = control(
            Arc::new(Mutex::new(vec!["run-1".to_string(), "run-2".to_string()])),
            Ok(PathBuf::from("/usr/local/bin/orq")),
            PathBuf::from("/nonexistent/orq"),
        )
        .with_settings(Box::new(move || RestartSettings {
            max_wait: *read_wait.lock().unwrap(),
            ..RestartSettings::default()
        }))
        .holds_for(Box::new({
            let held = held.clone();
            move || held.lock().unwrap().clone()
        }))
        .waits_for_merges(Box::new(move || {
            read_owed.load(std::sync::atomic::Ordering::SeqCst)
        }));
        control.restart_when_idle().unwrap();
        held.lock().unwrap().clear();
        assert!(!control.due(), "runs are active and the wait is not over");
        *max_wait.lock().unwrap() = std::time::Duration::ZERO;
        held.lock().unwrap().push("run-1".into());
        assert!(!control.due(), "a run is in a gate, a merge or a push");
        held.lock().unwrap().clear();
        owed.store(1, std::sync::atomic::Ordering::SeqCst);
        assert!(!control.due(), "a release is owed");
        owed.store(0, std::sync::atomic::Ordering::SeqCst);
        assert!(control.due(), "the wait is over and nothing holds it");
    }

    #[test]
    fn a_pending_restart_is_noticed_with_since_when_and_the_runs_and_releases_it_waits_for() {
        let control = control(
            Arc::new(Mutex::new(vec!["run-1".to_string()])),
            Ok(PathBuf::from("/usr/local/bin/orq")),
            PathBuf::from("/nonexistent/orq"),
        )
        .waits_for_merges(Box::new(|| 2));
        assert_eq!(control.notice(), serde_json::Value::Null);
        let before = std::time::SystemTime::now();
        control.restart_when_idle().unwrap();
        let notice = control.notice();
        let pending = &notice["pending_restart"];
        assert_eq!(pending["runs"], serde_json::json!(["run-1"]), "{notice}");
        assert_eq!(pending["releases"], 2, "{notice}");
        let since = pending["since"].as_str().expect("since when");
        let at = |secs: u64| orq_core::storage::readable_utc(secs).replace(' ', "T");
        let secs = before
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(
            since == at(secs) || since == at(secs + 1),
            "{since} is about {}",
            at(secs)
        );
        control.restart_when_idle().unwrap();
        assert_eq!(
            control.notice()["pending_restart"]["since"],
            since,
            "asking again keeps the first time"
        );
        control.cancel_restart();
        assert_eq!(control.notice(), serde_json::Value::Null);
    }

    fn staged(kind: &str, stage: &str) -> orq_orchestrator::Event {
        orq_orchestrator::Event {
            schema_version: 1,
            event_id: format!("{kind}-{stage}"),
            run_id: "run-1".into(),
            project_id: "p".into(),
            feature_id: "F-1".into(),
            kind: kind.into(),
            stage: Some(stage.into()),
            attempt: 1,
            occurred_at: "2026-01-01T00:00:00Z".into(),
            payload: serde_json::json!({}),
        }
    }

    #[test]
    fn a_run_holds_a_bounded_restart_only_in_a_gate_a_merge_or_a_push() {
        let holds = |events: &[(&str, &str)]| {
            in_gate_merge_or_push(
                &events
                    .iter()
                    .map(|(kind, stage)| staged(kind, stage))
                    .collect::<Vec<_>>(),
            )
        };
        let implementing = [("stage.started", "implement_and_review")];
        assert!(!holds(&implementing));
        assert!(holds(&[implementing[0], ("stage.started", "verify")]));
        assert!(
            holds(&[("stage.started", "verify"), ("stage.completed", "verify")]),
            "a passed gate is followed by its merge"
        );
        assert!(!holds(&[
            ("stage.started", "verify"),
            ("stage.failed", "verify")
        ]));
        assert!(!holds(&[
            ("stage.failed", "verify"),
            ("stage.started", "gate_fix")
        ]));
        assert!(holds(&[
            ("stage.completed", "verify"),
            ("merge.completed", "merge_local")
        ]));
        assert!(holds(&[
            ("merge.completed", "merge_local"),
            ("stage.started", "push")
        ]));
        assert!(!holds(&[
            ("stage.started", "push"),
            ("stage.completed", "push")
        ]));
        assert!(!holds(&[
            ("stage.completed", "push"),
            ("stage.started", "ci")
        ]));
        assert!(
            holds(&[("stage.failed", "verify"), ("run.accept_started", "accept")]),
            "an accept runs the tests and merges"
        );
    }

    #[test]
    fn a_finished_merge_holds_a_bounded_restart_unless_it_was_refused() {
        let ended = |outcome: &str| orq_orchestrator::Event {
            payload: serde_json::json!({ "outcome": outcome }),
            ..staged("stage.completed", "merge_local")
        };
        let merging = |last: &str, outcome: &str| {
            in_gate_merge_or_push(&[
                staged("stage.started", "merge_local"),
                staged(last, "merge_local"),
                ended(outcome),
            ])
        };
        assert!(
            merging("merge.completed", "merged"),
            "a merge done is followed by its push or its ending"
        );
        assert!(
            merging("stage.started", "base_moved"),
            "a target that moved is rebased onto and merged again"
        );
        assert!(
            !merging("merge.refused", "refused"),
            "a refused merge waits for a person"
        );
    }
}

#[cfg(test)]
mod serve_files_tests {
    use super::*;
    use orq_core::remote_inbox::ServerControl;
    use orq_orchestrator::{Event, RunRecord, RunStore};

    const RUNNING: &str = "orq 1.0.0 (aaaaaaa 2026-01-01T00:00:00Z)";
    const INSTALLED: &str = "orq 1.1.0 (bbbbbbb 2026-02-01T00:00:00Z)";

    fn roots(tag: &str) -> orq_core::storage::StorageRoots {
        let base = orq_test_support::process_temp_dir()
            .join(format!("orq-serve-files-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        }
    }

    /// A server file of `pid` naming `version`, held as its server holds it when `held`.
    fn server_file(
        roots: &orq_core::storage::StorageRoots,
        pid: u32,
        version: &str,
        held: bool,
    ) -> std::fs::File {
        use std::os::fd::AsRawFd;
        let dir = serve_dir(roots);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{pid}.json"));
        std::fs::write(&path, serde_json::json!({ "pid": pid, "exe": "/usr/local/bin/orq", "listen": "127.0.0.1:1", "version": version }).to_string()).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        if held {
            // SAFETY: flock on a descriptor the test owns.
            assert_eq!(
                unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0
            );
        }
        file
    }

    fn installed(roots: &orq_core::storage::StorageRoots) -> PathBuf {
        let path = roots.data.join("orq");
        std::fs::create_dir_all(&roots.data).unwrap();
        orq_test_support::write_executable(&path, &format!("#!/bin/sh\necho '{INSTALLED}'\n"));
        path
    }

    fn run(roots: &orq_core::storage::StorageRoots, run_id: &str, events: &[(&str, &str)]) {
        let store = RunStore::new(&roots.state);
        store
            .start_run(&RunRecord {
                delivery: Default::default(),
                run_id: run_id.into(),
                project_id: "proj".into(),
                feature_id: format!("F-{run_id}"),
                remote: "origin".into(),
                provider: "github".into(),
                target_branch: "main".into(),
                base_sha: "a".repeat(40),
                branch: format!("orq/{run_id}"),
                worktree: PathBuf::from(format!("/nowhere/{run_id}")),
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
        for (n, (kind, stage)) in events.iter().enumerate() {
            let payload = if *kind == "run.completed" {
                serde_json::json!({"ending": "review_ready"})
            } else {
                serde_json::json!({"pid": std::process::id()})
            };
            store
                .append_event(&Event {
                    schema_version: 1,
                    event_id: format!("{run_id}-e{n}"),
                    run_id: run_id.into(),
                    project_id: "proj".into(),
                    feature_id: format!("F-{run_id}"),
                    kind: kind.to_string(),
                    stage: Some(stage.to_string()),
                    attempt: 1,
                    occurred_at: format!("2026-01-01T00:00:0{n}Z"),
                    payload,
                })
                .unwrap();
        }
    }

    #[test]
    fn serve_files_give_the_live_servers_build_its_waiting_restart_and_the_active_runs() {
        let roots = roots("waiting");
        let pid = std::process::id();
        let _held = server_file(&roots, pid, RUNNING, true);
        std::fs::write(pending_restart_file(&roots, pid), "").unwrap();
        run(
            &roots,
            "run-1",
            &[
                ("run.launched", "implement_and_review"),
                ("stage.started", "implement_and_review"),
            ],
        );
        run(
            &roots,
            "run-2",
            &[("stage.started", "gate"), ("run.completed", "gate")],
        );
        let files = ServeFiles::new(roots.clone(), installed(&roots));

        let status = files.status();

        assert_eq!(status["running"], RUNNING, "{status}");
        assert_eq!(status["installed"], INSTALLED, "{status}");
        assert_eq!(status["newer_installed"], true, "{status}");
        assert_eq!(status["restart_pending"], true, "{status}");
        assert!(files.restart_pending());
        assert_eq!(
            status["active_runs"],
            serde_json::json!([{"project": "proj", "run": "run-1", "feature": "F-run-1", "step": "implement_and_review"}]),
            "{status}"
        );
    }

    #[test]
    fn serve_files_only_read_and_a_left_over_servers_restart_is_not_waiting() {
        let roots = roots("left-over");
        // A server that ended without removing its files: nobody holds them.
        let _file = server_file(&roots, 4_000_000, RUNNING, false);
        let pending = pending_restart_file(&roots, 4_000_000);
        std::fs::write(&pending, "").unwrap();
        let files = ServeFiles::new(roots.clone(), roots.data.join("no-orq"));

        let status = files.status();

        assert_eq!(status["running"], serde_json::Value::Null, "{status}");
        assert_eq!(status["installed"], serde_json::Value::Null, "{status}");
        assert_eq!(status["restart_pending"], false, "{status}");
        assert_eq!(status["active_runs"], serde_json::json!([]), "{status}");
        assert!(files.restart_when_idle().is_err(), "a read never restarts");
        assert!(!files.cancel_restart());
        assert!(
            serve_dir(&roots).join("4000000.json").exists() && pending.exists(),
            "reading removes nothing"
        );
    }
}

#[cfg(test)]
mod restart_active_tests {
    use super::*;
    use orq_orchestrator::{Event, RunRecord, RunStore};

    fn run(store: &RunStore, run_id: &str, kinds: &[&str]) {
        store
            .start_run(&RunRecord {
                delivery: Default::default(),
                run_id: run_id.into(),
                project_id: "p".into(),
                feature_id: format!("F-{run_id}"),
                remote: "origin".into(),
                provider: "github".into(),
                target_branch: "main".into(),
                base_sha: "a".repeat(40),
                branch: format!("orq/{run_id}"),
                worktree: PathBuf::from(format!("/nowhere/{run_id}")),
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
        for (n, kind) in kinds.iter().enumerate() {
            let payload = if *kind == "run.completed" {
                serde_json::json!({"ending": "review_ready"})
            } else {
                serde_json::json!({})
            };
            store
                .append_event(&Event {
                    schema_version: 1,
                    event_id: format!("{run_id}-e{n}"),
                    run_id: run_id.into(),
                    project_id: "p".into(),
                    feature_id: format!("F-{run_id}"),
                    kind: kind.to_string(),
                    stage: Some("gate".into()),
                    attempt: 1,
                    occurred_at: format!("2026-01-01T00:00:0{n}Z"),
                    payload,
                })
                .unwrap();
        }
    }

    #[test]
    fn restart_waits_for_running_and_pausing_runs_but_not_paused_or_ended_ones() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-active-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = RunStore::new(&dir);
        run(&store, "run-gate", &["stage.started"]);
        run(
            &store,
            "run-pausing",
            &["stage.started", "run.pause_requested"],
        );
        run(
            &store,
            "run-paused",
            &["stage.started", "run.pause_requested", "run.paused"],
        );
        run(&store, "run-done", &["stage.started", "run.completed"]);
        let mut active = active_run_ids(&dir).unwrap();
        active.sort();
        assert_eq!(
            active,
            vec!["run-gate".to_string(), "run-pausing".to_string()]
        );
    }

    fn fresh(tag: &str) -> PathBuf {
        let dir = orq_test_support::process_temp_dir().join(format!(
            "orq-restart-unreadable-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn unreadable_restart_state_is_an_error_naming_the_run_never_an_idle_server() {
        let dir = fresh("record");
        run(&RunStore::new(&dir), "run-ok", &["run.completed"]);
        std::fs::create_dir_all(dir.join("runs/run-bad")).unwrap();
        std::fs::write(dir.join("runs/run-bad/run.json"), "{ not json").unwrap();
        let why = active_run_ids(&dir).unwrap_err();
        assert!(
            why.contains("run-bad") && why.contains("unreadable"),
            "{why}"
        );

        let dir = fresh("events");
        let store = RunStore::new(&dir);
        run(&store, "run-torn", &["stage.started"]);
        let events = dir.join("runs/run-torn/events.jsonl");
        let mut text = std::fs::read_to_string(&events).unwrap();
        text.push_str("{ torn\n");
        std::fs::write(&events, text).unwrap();
        let why = active_run_ids(&dir).unwrap_err();
        assert!(
            why.contains("run-torn") && why.contains("unreadable"),
            "{why}"
        );
    }

    #[test]
    fn a_pending_restart_over_unreadable_runs_waits_and_counts_the_error_as_a_run() {
        use orq_core::remote_inbox::ServerControl;
        let base = fresh("control");
        let roots = orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        std::fs::create_dir_all(roots.state.join("runs/run-bad")).unwrap();
        std::fs::write(roots.state.join("runs/run-bad/run.json"), "{ not json").unwrap();
        let control = restart_control(&roots, base.join("code"));
        control
            .pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!control.due(), "a run it cannot read may be active");
        assert!(control.restart_pending());
        assert_eq!(control.status()["waiting_for"], 1, "{}", control.status());
    }
}

#[cfg(test)]
mod restart_merge_tests {
    use super::*;
    use orq_core::project_settings::Delivery;
    use orq_orchestrator::{Event, RunRecord, RunStore};
    use std::time::{Duration, Instant};

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Storage roots and a scan root holding project `alpha` on `main`, whose `.orq/run.toml` is `run_toml`.
    fn project(
        tag: &str,
        run_toml: Option<&str>,
    ) -> (orq_core::storage::StorageRoots, PathBuf, PathBuf) {
        let base = orq_test_support::process_temp_dir()
            .join(format!("orq-restart-merge-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let roots = orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        roots.create_all().unwrap();
        orq_core::store::Store::open(&roots.database()).unwrap();
        let scan = base.join("code");
        let repo = scan.join("alpha");
        std::fs::create_dir_all(&repo).unwrap();
        let repo = std::fs::canonicalize(repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), ".orq/\n").unwrap();
        git(&repo, &["add", ".gitignore"]);
        git(&repo, &["commit", "-q", "-m", "start"]);
        if let Some(text) = run_toml {
            std::fs::create_dir_all(repo.join(".orq")).unwrap();
            std::fs::write(repo.join(".orq/run.toml"), text).unwrap();
        }
        (roots, scan, repo)
    }

    fn event(store: &RunStore, run: &str, kind: &str, payload: serde_json::Value) {
        let record = store.load(run).unwrap();
        let n = store.events(run).unwrap().len();
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: record.project_id,
            feature_id: record.feature_id,
            kind: kind.into(),
            stage: Some("merge_local".into()),
            attempt: 1,
            occurred_at: format!("2026-11-25T15:42:0{n}Z"),
            payload,
        };
        store.append_event(&event).unwrap();
    }

    /// A merge-local run of the project at `repo`, still going.
    fn going(state: &std::path::Path, repo: &std::path::Path, run: &str) {
        let store = RunStore::new(state);
        let record = RunRecord {
            delivery: Delivery::MergeLocal,
            run_id: run.into(),
            project_id: orq_git::project_id(&orq_git::resolve_project(repo).unwrap()),
            feature_id: "F-1".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: git(repo, &["rev-parse", "HEAD"]),
            branch: format!("orq/{run}"),
            worktree: repo.join(".claude/worktrees").join(run),
            repository: String::new(),
            profiles: Default::default(),
        };
        store.start_run(&record).unwrap();
        event(&store, run, "stage.started", serde_json::json!({}));
    }

    /// The run's merge lands at the checkout's HEAD and the run ends merged.
    fn merged(state: &std::path::Path, repo: &std::path::Path, run: &str) {
        let store = RunStore::new(state);
        event(
            &store,
            run,
            "merge.completed",
            serde_json::json!({"head_sha": git(repo, &["rev-parse", "HEAD"]), "target_branch": "main"}),
        );
        event(
            &store,
            run,
            "run.completed",
            serde_json::json!({"ending": "merged"}),
        );
    }

    #[test]
    fn an_idle_restart_waits_for_the_last_runs_merge_to_get_its_after_merge_go() {
        use orq_core::remote_inbox::ServerControl;
        let (roots, scan, repo) = project("go", Some("[after_merge]\ncommands = [[\"true\"]]\n"));
        let control = restart_control(&roots, scan.clone());
        going(&roots.state, &repo, "run-1");
        control
            .pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!control.due(), "a run is active");
        merged(&roots.state, &repo, "run-1");
        assert!(!control.due(), "the merge has not had its go");
        assert_eq!(control.status()["waiting_for"], 0, "{}", control.status());
        assert_eq!(
            control.status()["waiting_for_releases"],
            1,
            "{}",
            control.status()
        );
        orq_remote::projects::StoreProjects::new(roots.clone(), scan).queue_round(
            &orq_remote::projects::QueueRound {
                minute_of_day: 720,
                restart_pending: true,
            },
        );
        let until = Instant::now() + Duration::from_secs(10);
        while !control.due() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(control.due(), "the go recorded its commands");
        let events = RunStore::new(&roots.state).events("run-1").unwrap();
        assert!(events
            .iter()
            .any(|event| event.kind == "after_merge.commands"));
    }

    #[test]
    fn an_idle_restart_in_a_project_with_no_after_merge_is_due_when_the_run_ends() {
        let (roots, scan, repo) = project("none", None);
        let control = restart_control(&roots, scan);
        going(&roots.state, &repo, "run-1");
        control
            .pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!control.due(), "a run is active");
        merged(&roots.state, &repo, "run-1");
        assert!(control.due());
    }
}

#[cfg(test)]
mod restart_build_tests {
    #[test]
    fn restart_build_names_the_version_commit_and_build_time() {
        let build = super::BUILD;
        let rest = build
            .strip_prefix(concat!(env!("CARGO_PKG_VERSION"), " ("))
            .unwrap_or_else(|| panic!("{build}"));
        let (commit, time) = rest
            .strip_suffix(')')
            .and_then(|rest| rest.split_once(' '))
            .unwrap_or_else(|| panic!("{build}"));
        assert!(
            commit == "unknown"
                || (commit.len() >= 7 && commit.chars().all(|c| c.is_ascii_hexdigit())),
            "{build}"
        );
        assert!(
            time.len() == 20 && time.ends_with('Z') && time.as_bytes()[10] == b'T',
            "{build}"
        );
    }
}
