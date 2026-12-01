//! `POST /api/projects/{id}/design-packages?name=<name>[&replace=1]`: a design package zip, sent as the
//! raw body, is checked whole and installed as `designs/<name>/` in the project's main checkout. A zip
//! that fails a check is refused with its reason and nothing is written. Zips are built in the test.

use crate::web_deps;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_body, handle_with_confirm, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::Value;
use zip::write::SimpleFileOptions;

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    repo: PathBuf,
}

fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let scan = base.join("code");
    let repo = scan.join("alpha");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = std::fs::canonicalize(repo).unwrap();
    let out = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success());
    Setup { scan, roots, repo }
}

fn provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone())
}

fn request<'a>(path: &'a str) -> Request<'a> {
    Request {
        method: "POST",
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    }
}

/// Uploads `body` from a passkey session to the path ending in `query`.
fn upload(s: &Setup, query: &str, body: &[u8]) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let confirm = |_: &Value| true;
    let path = format!("/api/projects/alpha/design-packages?{query}");
    let r = handle_with_confirm(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request(&path),
        body,
        &provider(s),
        Some(&confirm),
    );
    (r.status, r.body)
}

/// A zip of `files` (name, contents), each a regular file stored with deflate.
fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, contents) in files {
        writer
            .start_file(*name, SimpleFileOptions::default().unix_permissions(0o644))
            .unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Every file under `dir`, relative to it, sorted.
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn a_valid_package_installs_to_designs_name_with_its_files_and_answers_their_count() {
    let s = setup("design-upload-valid");
    let zip = zip_of(&[
        ("DESIGN.md", b"# Design\n"),
        ("manifest.json", b"{\"name\":\"home\"}"),
        ("assets/hero.png", b"png-bytes"),
        ("tokens.css", b":root{}"),
    ]);
    let (status, body) = upload(&s, "name=home", &zip);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["package"], "home", "{body}");
    assert_eq!(body["files"], 4, "{body}");
    assert_eq!(body["bytes"], (9 + 15 + 9 + 7) as u64, "{body}");
    let installed = s.repo.join("designs/home");
    assert_eq!(
        files_under(&installed),
        [
            "DESIGN.md",
            "assets/hero.png",
            "manifest.json",
            "tokens.css"
        ]
    );
    assert_eq!(
        std::fs::read(installed.join("assets/hero.png")).unwrap(),
        b"png-bytes"
    );
    // Nothing but the package is left in designs/.
    assert_eq!(
        std::fs::read_dir(s.repo.join("designs")).unwrap().count(),
        1
    );
    let audit: Vec<Value> = orq_core::remote_audit::read(&s.roots, 100)
        .unwrap()
        .into_iter()
        .filter(|line| line["action"] == "design_package.upload")
        .collect();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["outcome"], "allowed", "{audit:?}");
}

#[test]
fn a_single_wrapping_folder_is_stripped_and_mac_junk_is_skipped() {
    let s = setup("design-upload-wrapped");
    let zip = zip_of(&[
        ("home-v2/DESIGN.md", b"# Design\n"),
        ("home-v2/assets/a.svg", b"<svg/>"),
        ("home-v2/.DS_Store", b"junk"),
        ("__MACOSX/home-v2/._DESIGN.md", b"junk"),
    ]);
    let (status, body) = upload(&s, "name=home", &zip);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["files"], 2, "{body}");
    assert_eq!(
        files_under(&s.repo.join("designs/home")),
        ["DESIGN.md", "assets/a.svg"]
    );
}

/// Asserts the upload of `zip` as `home` is refused with a reason holding `reason`, and nothing is written.
fn assert_refused(s: &Setup, query: &str, zip: &[u8], reason: &str) {
    let (status, body) = upload(s, query, zip);
    assert_eq!(status, 400, "{body}");
    let error = body["error"].as_str().unwrap_or_default();
    assert!(error.contains(reason), "expected {reason:?} in {error:?}");
    assert!(
        !s.repo.join("designs").exists(),
        "a refused upload wrote {:?}",
        files_under(&s.repo.join("designs"))
    );
}

#[test]
fn an_entry_that_would_land_outside_the_package_is_refused_and_nothing_is_written() {
    let s = setup("design-upload-slip");
    for name in [
        "../x.md",
        "/abs.md",
        "a\\..\\b.md",
        "C:/x.md",
        "assets/../../x.md",
    ] {
        let zip = zip_of(&[("DESIGN.md", b"# Design\n"), (name, b"x")]);
        assert_refused(&s, "name=home", &zip, "outside the package folder");
    }
}

#[test]
fn a_symlink_entry_is_refused() {
    let s = setup("design-upload-symlink");
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("DESIGN.md", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"# Design\n").unwrap();
    writer
        .add_symlink("notes.md", "/etc/passwd", SimpleFileOptions::default())
        .unwrap();
    let zip = writer.finish().unwrap().into_inner();
    assert_refused(&s, "name=home", &zip, "notes.md is a symlink");
}

#[test]
fn an_executable_or_html_file_is_refused() {
    let s = setup("design-upload-types");
    for name in ["tool.sh", "index.html", "run.exe", "Makefile"] {
        let zip = zip_of(&[("DESIGN.md", b"# Design\n"), (name, b"x")]);
        assert_refused(&s, "name=home", &zip, &format!("{name} is not a file type"));
    }
}

#[test]
fn more_than_five_hundred_entries_are_refused() {
    let s = setup("design-upload-many");
    let names: Vec<String> = (0..500).map(|n| format!("notes/{n}.txt")).collect();
    let mut files: Vec<(&str, &[u8])> = vec![("DESIGN.md", b"# Design\n")];
    files.extend(names.iter().map(|name| (name.as_str(), &b"x"[..])));
    assert_refused(&s, "name=home", &zip_of(&files), "more than 500 entries");
}

/// Sets the uncompressed size of the zip's first entry, in its local header and its central record, to `size`.
fn lie_about_first_size(zip: &mut [u8], size: u32) {
    assert_eq!(&zip[..4], b"PK\x03\x04");
    zip[22..26].copy_from_slice(&size.to_le_bytes());
    let central = zip
        .windows(4)
        .position(|window| window == b"PK\x01\x02")
        .unwrap();
    zip[central + 24..central + 28].copy_from_slice(&size.to_le_bytes());
}

#[test]
fn an_oversized_entry_is_refused_even_when_its_header_lies() {
    let s = setup("design-upload-lying");
    let big = vec![0u8; 51 * 1024 * 1024];
    let honest = zip_of(&[("big.png", &big), ("DESIGN.md", b"# Design\n")]);
    assert_refused(&s, "name=home", &honest, "big.png is over 50 MiB");
    let mut lying = honest.clone();
    lie_about_first_size(&mut lying, 10);
    let (status, body) = upload(&s, "name=home", &lying);
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("big.png"),
        "{body}"
    );
    assert!(!s.repo.join("designs").exists());
}

/// Sets every entry's uncompressed size, in its local header and its central record.
fn lie_about_every_size(zip: &mut [u8], size: u32) {
    let at = |zip: &[u8], signature: &[u8; 4]| -> Vec<usize> {
        zip.windows(4)
            .enumerate()
            .filter(|(_, window)| window == signature)
            .map(|(offset, _)| offset)
            .collect()
    };
    for local in at(zip, b"PK\x03\x04") {
        zip[local + 22..local + 26].copy_from_slice(&size.to_le_bytes());
    }
    for central in at(zip, b"PK\x01\x02") {
        zip[central + 24..central + 28].copy_from_slice(&size.to_le_bytes());
    }
}

#[test]
fn more_than_two_hundred_mib_in_total_is_refused_even_when_the_headers_lie() {
    let s = setup("design-upload-total");
    let part = vec![0u8; 41 * 1024 * 1024];
    let honest = zip_of(&[
        ("DESIGN.md", b"# Design\n"),
        ("a.png", &part),
        ("b.png", &part),
        ("c.png", &part),
        ("d.png", &part),
        ("e.png", &part),
    ]);
    assert_refused(
        &s,
        "name=home",
        &honest,
        "the zip is over 200 MiB uncompressed",
    );
    let mut lying = honest.clone();
    lie_about_every_size(&mut lying, 10);
    assert_refused(
        &s,
        "name=home",
        &lying,
        "the zip is over 200 MiB uncompressed",
    );
}

#[test]
fn names_that_repeat_or_differ_only_by_case_are_refused() {
    let s = setup("design-upload-case");
    let zip = zip_of(&[
        ("DESIGN.md", b"# Design\n"),
        ("assets/Logo.png", b"a"),
        ("assets/logo.PNG", b"b"),
    ]);
    assert_refused(
        &s,
        "name=home",
        &zip,
        "differs from another name only by case",
    );
}

#[test]
fn a_zip_without_design_md_at_the_package_root_is_refused() {
    let s = setup("design-upload-no-design");
    let zip = zip_of(&[
        ("docs/DESIGN.md", b"# Design\n"),
        ("tokens.css", b":root{}"),
    ]);
    assert_refused(&s, "name=home", &zip, "no DESIGN.md at the package root");
    assert_refused(&s, "name=home", b"not a zip at all", "not a zip archive");
}

#[test]
fn a_name_that_is_not_plain_is_refused() {
    let s = setup("design-upload-bad-name");
    let zip = zip_of(&[("DESIGN.md", b"# Design\n")]);
    let long = format!("name={}", "a".repeat(65));
    for query in [
        "name=..%2Fx",
        "name=",
        "",
        "name=a%20b",
        "name=a.b",
        long.as_str(),
    ] {
        assert_refused(&s, query, &zip, "not a plain name");
    }
}

#[test]
fn an_existing_package_is_kept_without_replace_and_swapped_with_it() {
    let s = setup("design-upload-replace");
    let first = zip_of(&[("DESIGN.md", b"# One\n"), ("old.md", b"old")]);
    let second = zip_of(&[("DESIGN.md", b"# Two\n")]);
    assert_eq!(upload(&s, "name=home", &first).0, 200);

    let (status, body) = upload(&s, "name=home", &second);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], "designs/home/ already exists", "{body}");
    assert_eq!(
        std::fs::read_to_string(s.repo.join("designs/home/DESIGN.md")).unwrap(),
        "# One\n"
    );
    assert_eq!(
        files_under(&s.repo.join("designs")),
        ["home/DESIGN.md", "home/old.md"]
    );

    let (status, body) = upload(&s, "name=home&replace=1", &second);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        files_under(&s.repo.join("designs")),
        ["home/DESIGN.md"],
        "the old package and every temporary folder are gone"
    );
    assert_eq!(
        std::fs::read_to_string(s.repo.join("designs/home/DESIGN.md")).unwrap(),
        "# Two\n"
    );
}

#[test]
fn a_designs_folder_that_is_a_symlink_is_refused_and_nothing_is_written_through_it() {
    let s = setup("design-upload-symlinked-designs");
    let outside = s.repo.parent().unwrap().parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, s.repo.join("designs")).unwrap();
    let zip = zip_of(&[("DESIGN.md", b"# Design\n")]);
    let (status, body) = upload(&s, "name=home", &zip);
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("designs/ is not a folder"),
        "{body}"
    );
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing was written outside the checkout"
    );
}

#[test]
fn a_package_path_that_is_a_file_or_a_symlink_is_not_replaced() {
    let s = setup("design-upload-replace-file");
    let zip = zip_of(&[("DESIGN.md", b"# Design\n")]);
    std::fs::create_dir_all(s.repo.join("designs")).unwrap();
    std::fs::write(s.repo.join("designs/home"), "a file").unwrap();
    let elsewhere = s.repo.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, s.repo.join("designs/linked")).unwrap();
    for name in ["home", "linked"] {
        let (status, body) = upload(&s, &format!("name={name}&replace=1"), &zip);
        assert_eq!(status, 400, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap_or_default()
                .contains(&format!("designs/{name} is not a folder")),
            "{body}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(s.repo.join("designs/home")).unwrap(),
        "a file"
    );
    assert!(s
        .repo
        .join("designs/linked")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    let mut left: Vec<String> = std::fs::read_dir(s.repo.join("designs"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["home", "linked"],
        "nothing moved aside or left behind"
    );
}

#[test]
fn an_existing_package_answers_409_before_the_zip_is_inflated() {
    let s = setup("design-upload-conflict-first");
    std::fs::create_dir_all(s.repo.join("designs/home")).unwrap();
    let big = vec![0u8; 51 * 1024 * 1024];
    let mut lying = zip_of(&[("big.png", &big), ("DESIGN.md", b"# Design\n")]);
    lie_about_first_size(&mut lying, 10);
    let (status, body) = upload(&s, "name=home", &lying);
    assert_eq!(status, 409, "{body}");
}

#[test]
fn a_replaced_package_with_a_read_only_folder_is_still_removed() {
    use std::os::unix::fs::PermissionsExt;
    let s = setup("design-upload-replace-locked");
    let old = s.repo.join("designs/home");
    std::fs::create_dir_all(old.join("locked")).unwrap();
    std::fs::write(old.join("DESIGN.md"), "# Old\n").unwrap();
    std::fs::write(old.join("locked/notes.md"), "old notes").unwrap();
    std::fs::set_permissions(old.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let zip = zip_of(&[("DESIGN.md", b"# New\n")]);
    let (status, body) = upload(&s, "name=home&replace=1", &zip);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        std::fs::read_to_string(old.join("DESIGN.md")).unwrap(),
        "# New\n"
    );
    let left: Vec<String> = std::fs::read_dir(s.repo.join("designs"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, ["home"], "the old package is not left behind");
}

#[test]
fn the_upload_needs_a_passkey_session_and_remote_actions_on() {
    let s = setup("design-upload-auth");
    let zip = zip_of(&[("DESIGN.md", b"# Design\n")]);
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let path = "/api/projects/alpha/design-packages?name=home";
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request(path),
        &zip,
        &provider(&s),
    );
    assert_eq!(r.status, 403, "{}", r.body);
    assert!(!s.repo.join("designs").exists());

    std::fs::write(s.roots.config_file(), "remote_actions = false\n").unwrap();
    let (status, body) = upload(&s, "name=home", &zip);
    assert_eq!(status, 404, "{body}");
    assert!(!s.repo.join("designs").exists());
    let refused = orq_core::remote_audit::read(&s.roots, 100)
        .unwrap()
        .into_iter()
        .filter(|line| line["action"] == "design_package.upload" && line["outcome"] == "refused")
        .count();
    assert_eq!(refused, 2);
}

/// POSTs `body` over the socket to `path` with the bearer token, and gives the status line.
fn post_raw(addr: std::net::SocketAddr, path: &str, body: &[u8]) -> String {
    use std::io::Read;
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(60)))
        .unwrap();
    let head = format!("POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer tok-design-upload-0123456789\r\nContent-Type: application/zip\r\nContent-Length: {}\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).unwrap();
    let _ = stream.write_all(body);
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

#[test]
fn over_the_socket_a_zip_larger_than_a_json_action_reaches_the_handler_and_one_over_64_mib_is_413()
{
    let s = setup("design-upload-socket");
    let state = std::sync::Arc::new(orq_remote::ServerState {
        roots: s.roots.clone(),
        config: RemoteConfig {
            token: "tok-design-upload-0123456789".into(),
        },
        project_id: "p".into(),
        project_name: "p".into(),
    });
    let server = orq_remote::Server::start_with_projects(
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        state,
        std::sync::Arc::new(provider(&s)),
    )
    .unwrap();
    let path = "/api/projects/alpha/design-packages?name=home";

    // Past the JSON actions' cap, the zip still reaches the handler, which wants a passkey session.
    // Bytes that do not compress, so the zip itself is large.
    let mut seed: u32 = 0x9e37_79b9;
    let filler: Vec<u8> = (0..100 * 1024)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let zip = zip_of(&[("DESIGN.md", b"# Design\n"), ("hero.png", &filler)]);
    assert!(zip.len() > orq_core::remote_inbox::MAX_ACTION_BODY);
    let status = post_raw(server.addr(), path, &zip);
    assert!(status.contains(" 403 "), "{status}");

    let over = vec![0u8; orq_core::remote_inbox::MAX_DESIGN_PACKAGE_BODY + 1];
    let status = post_raw(server.addr(), path, &over);
    assert!(status.contains(" 413 "), "{status}");
    assert!(!s.repo.join("designs").exists());
}
