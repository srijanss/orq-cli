//! orq's `.config/nextest.toml` moves every test's scratch space (TMPDIR) to a private directory under
//! `/dev/shm` when that is a writable tmpfs with room, because disk syncs are the suite's largest cost
//! (docs/test-speed.md). Anywhere else the script writes no TMPDIR line and tests use `/tmp`.
//! The script's own command is run here with a fake `$NEXTEST_ENV` and a fake shm path (`ORQ_TEST_SHM`).

use std::path::{Path, PathBuf};
use std::process::Command;

fn nextest_toml() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.config/nextest.toml"),
    )
    .expect("the workspace has .config/nextest.toml")
}

/// The shell script of the setup script `name`: the `'''` block of its `command`.
fn script_of(toml: &str, name: &str) -> String {
    let header = format!("[scripts.setup.{name}]");
    let section = &toml[toml.find(&header).unwrap_or_else(|| panic!("no {header}"))..];
    let open = section.find("'''").expect("a multi-line command") + 3;
    let body = &section[open..];
    body[..body.find("'''").expect("the command closes")].to_owned()
}

fn is_tmpfs(path: &Path) -> bool {
    Command::new("stat")
        .args(["-f", "-c", "%T"])
        .arg(path)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim() == "tmpfs")
        .unwrap_or(false)
}

/// Runs the orq-sandbox script with `shm` as the shm path; returns the lines it wrote to `$NEXTEST_ENV`.
fn run_sandbox(shm: &Path, env_file: &Path) -> Vec<String> {
    let script = script_of(&nextest_toml(), "orq-sandbox");
    let _ = std::fs::remove_file(env_file);
    let out = Command::new("sh")
        .arg("-c")
        .arg(script)
        .env("NEXTEST_ENV", env_file)
        .env("ORQ_TEST_SHM", shm)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::read_to_string(env_file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn fake_shm(name: &str) -> Option<PathBuf> {
    if !is_tmpfs(Path::new("/dev/shm")) {
        return None;
    }
    let dir = Path::new("/dev/shm").join(format!("orq-fake-shm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Some(dir)
}

#[test]
fn a_writable_tmpfs_gets_a_private_tmpdir_line() {
    let Some(shm) = fake_shm("ok") else { return };
    let env_file = orq_test_support::process_temp_dir().join("tmpfs-ok.env");
    std::fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    let lines = run_sandbox(&shm, &env_file);
    assert!(
        lines.contains(&"ORQ_TEST_SANDBOX=1".to_owned()),
        "{lines:?}"
    );
    let tmpdir = lines
        .iter()
        .find_map(|l| l.strip_prefix("TMPDIR="))
        .unwrap_or_else(|| panic!("no TMPDIR line: {lines:?}"));
    assert!(Path::new(tmpdir).starts_with(&shm), "{tmpdir}");
    assert!(Path::new(tmpdir).is_dir(), "{tmpdir}");
    let _ = std::fs::remove_dir_all(&shm);
}

#[test]
fn a_missing_shm_path_writes_no_tmpdir_line() {
    let env_file = orq_test_support::process_temp_dir().join("tmpfs-missing.env");
    std::fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    let lines = run_sandbox(&env_file.with_extension("nope"), &env_file);
    assert_eq!(lines, ["ORQ_TEST_SANDBOX=1"]);
}

#[test]
fn a_shm_path_that_is_not_tmpfs_writes_no_tmpdir_line() {
    let dir = orq_test_support::process_temp_dir().join("not-tmpfs");
    std::fs::create_dir_all(&dir).unwrap();
    if is_tmpfs(&dir) {
        return;
    }
    let lines = run_sandbox(&dir, &dir.join("env"));
    assert_eq!(lines, ["ORQ_TEST_SANDBOX=1"]);
}

#[test]
fn a_shm_path_that_is_not_writable_writes_no_tmpdir_line() {
    use std::os::unix::fs::PermissionsExt;
    let Some(shm) = fake_shm("ro") else { return };
    std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable = std::fs::write(shm.join("probe"), "").is_ok();
    let env_file = orq_test_support::process_temp_dir().join("tmpfs-ro.env");
    std::fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    let lines = run_sandbox(&shm, &env_file);
    std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&shm);
    if writable {
        return; // running as root: permissions do not apply
    }
    assert_eq!(lines, ["ORQ_TEST_SANDBOX=1"]);
}

#[test]
fn old_directories_of_gone_runs_are_removed_and_a_live_ones_kept() {
    let Some(shm) = fake_shm("clean") else { return };
    let gone = shm.join("orq-test-gone");
    let live = shm.join("orq-test-live");
    let fresh = shm.join("orq-test-fresh");
    for d in [&gone, &live, &fresh] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(gone.join("owner.pid"), "999999999").unwrap();
    std::fs::write(live.join("owner.pid"), std::process::id().to_string()).unwrap();
    for d in [&gone, &live] {
        let status = Command::new("touch")
            .args(["-d", "3 hours ago"])
            .arg(d)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let env_file = orq_test_support::process_temp_dir().join("tmpfs-clean.env");
    std::fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    run_sandbox(&shm, &env_file);
    assert!(
        !gone.exists(),
        "an old directory whose run has gone is removed"
    );
    assert!(live.exists(), "an old directory whose run is alive stays");
    assert!(fresh.exists(), "a recent directory stays");
    let _ = std::fs::remove_dir_all(&shm);
}

#[test]
fn the_sandbox_script_runs_before_the_web_harness_script_and_the_harness_keeps_its_tmpdir_fallback()
{
    let toml = nextest_toml();
    let sandbox = toml.find("setup = \"orq-sandbox\"").unwrap();
    let harness = toml.find("setup = \"orq-web-harness\"").unwrap();
    assert!(
        sandbox < harness,
        "TMPDIR is set before the harness reads it"
    );
    assert!(script_of(&toml, "orq-web-harness").contains("${TMPDIR:-/tmp}"));
}
