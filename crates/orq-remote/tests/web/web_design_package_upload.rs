//! The web's design package upload, in a real headless Chromium. Adding a feature offers a Frontend switch; with
//! it on, a "Design package" field takes one `.zip` (64 MiB at most, said up front and refused in the browser
//! above that) and a package name prefilled from the zip's `manifest.json`. Saving then runs its steps in order,
//! each showing its state: the feature saved, its kind set, the zip uploaded (with progress), and a
//! `Design package: <name>` line added to the description unless it has one. A failed step stops the rest and
//! offers Retry for that step alone; a name already taken asks to replace it. An existing frontend feature's
//! page offers the same field through Upload package.
//!
//! The page's API answers come from an in-page fake (installed before the page's own script) that records
//! every request, so the order, the bodies and the headers sent can be checked; anything it was not given
//! falls through to the test server's fixtures.

use crate::web_chromium;

use serde_json::{json, Value};
use std::io::Write;
use web_chromium::{get, measure_with, Reply};

const TOKEN: &str = "layout-test-token-0123456789abcdef";
const PHONE: u32 = 390;

/// The fake: `__plan` is the scripted answers, each `{method, url, status, json, hold?}` used once, the first
/// whose method matches and whose url equals the request's (or prefixes it, with a trailing `*`). fetch and
/// XMLHttpRequest are both answered; `__sent` records each request answered from the plan and each non-GET,
/// a Blob body as its size and type. A held XHR reports half its body sent and never finishes. `__file`
/// is put into the package picker when it appears.
const FAKE: &str = r#"
(function () {
  window.__plan = PLAN;
  window.__sent = [];
  var spec = FILE;
  // As a passkey session: no token kept, and a stand-in passkey that always answers.
  if (AS_SESSION) {
    try { sessionStorage.removeItem("orq.token"); } catch (e) {}
    var bytes = function () { return new Uint8Array([1, 2, 3]).buffer; };
    Object.defineProperty(navigator, "credentials", {configurable: true, value: {get: function () { return Promise.resolve({rawId: bytes(), response: {clientDataJSON: bytes(), authenticatorData: bytes(), signature: bytes()}}); }}});
  }
  function take(method, url) {
    for (var i = 0; i < window.__plan.length; i++) {
      var p = window.__plan[i];
      var hit = p.url.slice(-1) === "*" ? url.indexOf(p.url.slice(0, -1)) === 0 : url === p.url;
      // An answer with `after: {url, times}` is used only once that url has been sent to `times` times.
      if (p.after && window.__sent.filter(function (s) { return s.url === p.after.url; }).length < p.after.times) continue;
      if (p.method === method && hit) return p.keep ? p : window.__plan.splice(i, 1)[0];
    }
    return null;
  }
  function described(body) {
    if (body === undefined || body === null) return null;
    if (typeof body === "string") return body;
    return {blob: body.size, type: body.type || null};
  }
  function header(headers, name) {
    if (!headers) return null;
    if (typeof headers.get === "function") return headers.get(name);
    return headers[name] === undefined ? null : headers[name];
  }
  var realFetch = window.fetch.bind(window);
  window.fetch = function (url, options) {
    options = options || {};
    var method = options.method || "GET";
    if (String(url).indexOf("blob:") === 0) window.__blobReads = (window.__blobReads || 0) + 1;
    var hit = take(method, String(url));
    if ((hit !== null && !hit.keep) || method !== "GET") window.__sent.push({via: "fetch", method: method, url: String(url), body: described(options.body), auth: header(options.headers, "Authorization"), csrf: header(options.headers, "X-CSRF-Token")});
    if (hit === null) return realFetch(url, options);
    return Promise.resolve(new Response(JSON.stringify(hit.json), {status: hit.status, headers: {"Content-Type": "application/json"}}));
  };
  function FakeXHR() {
    this.events = new EventTarget();
    this.upload = new EventTarget();
    this.headers = {};
    this.status = 0;
    this.responseText = "";
    this.readyState = 0;
  }
  FakeXHR.prototype.addEventListener = function (type, run) { this.events.addEventListener(type, run); };
  FakeXHR.prototype.removeEventListener = function (type, run) { this.events.removeEventListener(type, run); };
  FakeXHR.prototype.open = function (method, url) { this.method = method; this.url = String(url); this.readyState = 1; };
  FakeXHR.prototype.setRequestHeader = function (name, value) { this.headers[name] = value; };
  FakeXHR.prototype.abort = function () {};
  FakeXHR.prototype.send = function (body) {
    var self = this;
    window.__sent.push({via: "xhr", method: self.method, url: self.url, body: described(body), auth: self.headers.Authorization || null, csrf: self.headers["X-CSRF-Token"] || null, contentType: self.headers["Content-Type"] || null});
    var hit = take(self.method, self.url);
    var size = body && body.size ? body.size : 0;
    setTimeout(function () {
      if (hit === null) { self.events.dispatchEvent(new Event("error")); return; }
      self.upload.dispatchEvent(new ProgressEvent("progress", {lengthComputable: true, loaded: Math.floor(size / 2), total: size}));
      if (hit.hold) return;
      setTimeout(function () {
        self.status = hit.status;
        self.responseText = JSON.stringify(hit.json);
        self.readyState = 4;
        self.events.dispatchEvent(new Event("load"));
      }, 30);
    }, 30);
  };
  window.XMLHttpRequest = FakeXHR;
  function chosen() {
    if (spec === null) return null;
    var bytes = spec.bytes ? new Uint8Array(spec.bytes) : new Uint8Array(spec.size);
    return new File([bytes], spec.name, {type: "application/zip"});
  }
  // Each change in how many Upload package buttons there are, in order, and the count now on the body.
  window.__uploads = [];
  new MutationObserver(function () {
    var uploads = document.querySelectorAll("[data-package-upload]").length;
    if (window.__uploads[window.__uploads.length - 1] !== uploads) window.__uploads.push(uploads);
    if (document.body !== null && document.body.dataset.uploads !== String(uploads)) document.body.dataset.uploads = String(uploads);
  }).observe(document, {childList: true, subtree: true});
  new MutationObserver(function () {
    var input = document.querySelector("input[type=file][data-package-file]");
    if (input === null || input.dataset.filled === "yes") return;
    // With `toggle`, the zip is picked once only, and Frontend is turned off and on again at once, while
    // its manifest is still being read.
    if (spec !== null && spec.toggle && window.__picked) return;
    var file = chosen();
    if (file === null) return;
    input.dataset.filled = "yes";
    window.__picked = true;
    var picked = new DataTransfer();
    picked.items.add(file);
    input.files = picked.files;
    input.dispatchEvent(new Event("change", {bubbles: true}));
    if (spec.toggle) {
      document.querySelector("[data-editor-frontend]").click();
      document.querySelector("[data-editor-frontend]").click();
    }
    // Whether saving was open the moment the zip was picked, before its manifest could be read.
    setTimeout(function () {
      var save = document.querySelector("[data-feature-save], [data-package-send]");
      window.__whilePicked = {disabled: save === null ? null : save.disabled, reading: document.querySelector("[data-package-reading]") !== null};
    }, 0);
  }).observe(document, {childList: true, subtree: true});
})();
"#;

/// A design package zip: a manifest naming it `name` (none when `None`) and a design file.
fn package(name: Option<&str>) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    if let Some(name) = name {
        writer.start_file("manifest.json", deflated).unwrap();
        writer
            .write_all(
                json!({"name": name, "files": [{"path": "DESIGN.md"}]})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap();
    }
    writer.start_file("DESIGN.md", deflated).unwrap();
    writer
        .write_all(b"# The home page\n\nA wide hero, then three cards.\n")
        .unwrap();
    writer.finish().unwrap().into_inner()
}

/// A zip whose manifest names `name` but unpacks to over 1 MiB: valid JSON padded with spaces.
fn padded_package(name: &str) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    writer.start_file("manifest.json", deflated).unwrap();
    writer
        .write_all(json!({"name": name, "files": []}).to_string().as_bytes())
        .unwrap();
    writer.write_all(&vec![b' '; 2 * 1024 * 1024]).unwrap();
    writer.finish().unwrap().into_inner()
}

/// `padded_package`, but its local header and its directory both claim the manifest unpacks to 100 bytes.
fn lying_package(name: &str) -> Vec<u8> {
    let mut zip = padded_package(name);
    let mut patched = 0;
    for at in 0..zip.len().saturating_sub(46) {
        let signature = u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
        let (size_at, name_at) = match signature {
            0x04034b50 => (at + 22, at + 30),
            0x02014b50 => (at + 24, at + 46),
            _ => continue,
        };
        if zip[name_at..].starts_with(b"manifest.json") {
            zip[size_at..size_at + 4].copy_from_slice(&100u32.to_le_bytes());
            patched += 1;
        }
    }
    assert_eq!(
        patched, 2,
        "both the local header and the directory name the manifest"
    );
    zip
}

fn zip_file(bytes: &[u8]) -> Value {
    json!({"name": "home-package.zip", "bytes": bytes})
}

fn answer(method: &str, url: &str, status: u16, body: Value) -> Value {
    json!({"method": method, "url": url, "status": status, "json": body})
}

fn feature(name: &str, kind: &str, package: Option<&str>) -> Value {
    json!({"name": name, "description": null, "status": "pending", "depends_on": [], "recorded_at": null, "kind": kind, "design_package": package})
}

fn replies(features: Vec<Value>) -> Vec<Reply> {
    vec![
        get(
            "/api/projects",
            json!({"projects": [{"id": "demo", "name": "demo", "available": true, "features": features.len(), "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}),
        ),
        get(
            "/api/projects/demo/features",
            json!({"features": features, "remote_actions": true}),
        ),
        get(
            "/api/projects/demo/runs*",
            json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}),
        ),
    ]
}

struct Page {
    result: Value,
    unanswered: Vec<String>,
}

impl Page {
    fn sent(&self) -> Vec<Value> {
        self.result["evals"]["sent"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| panic!("nothing recorded: {}", self.result))
    }

    /// `METHOD url` of each request recorded, in order.
    fn calls(&self) -> Vec<String> {
        self.sent()
            .iter()
            .map(|s| {
                format!(
                    "{} {}",
                    s["method"].as_str().unwrap(),
                    s["url"].as_str().unwrap()
                )
            })
            .collect()
    }

    fn text(&self) -> String {
        self.result["text"].as_str().unwrap_or("").to_string()
    }

    fn evals(&self, name: &str) -> &Value {
        &self.result["evals"][name]
    }
}

fn open(
    width: u32,
    path: &str,
    features: Vec<Value>,
    plan: Vec<Value>,
    file: Option<Value>,
    steps: Vec<Value>,
) -> Option<Page> {
    open_as(false, width, path, features, plan, file, steps)
}

/// As `open`, signed in with a passkey session (its CSRF token `c-1`) rather than a token.
fn open_session(
    path: &str,
    features: Vec<Value>,
    mut plan: Vec<Value>,
    file: Option<Value>,
    steps: Vec<Value>,
) -> Option<Page> {
    plan.insert(0, json!({"method": "GET", "url": "/auth/status", "status": 200, "json": {"passkeys": true, "signed_in": true, "csrf": "c-1"}, "keep": true}));
    open_as(true, 1280, path, features, plan, file, steps)
}

fn open_as(
    session: bool,
    width: u32,
    path: &str,
    features: Vec<Value>,
    plan: Vec<Value>,
    file: Option<Value>,
    mut steps: Vec<Value>,
) -> Option<Page> {
    let chromium = web_chromium::binary()?;
    let init = FAKE
        .replace("PLAN", &Value::Array(plan).to_string())
        .replace("FILE", &file.unwrap_or(Value::Null).to_string())
        .replace("AS_SESSION", if session { "true" } else { "false" });
    steps.push(json!({"eval": "sent", "js": "return window.__sent;"}));
    steps.push(json!({"eval": "name", "js": "var el = document.querySelector('[data-package-name]'); return el === null ? null : el.value;"}));
    let out = measure_with(
        &chromium,
        width,
        path,
        &replies(features),
        Value::Array(steps),
        &init,
    );
    assert!(
        out.result.get("error").is_none(),
        "{}\nunanswered: {:?}",
        out.result,
        out.unanswered
    );
    Some(Page {
        result: out.result,
        unanswered: out.unanswered,
    })
}

/// Opens Add feature on the Features page, names it `home`, writes `description`, turns Frontend on when
/// asked (waiting for the manifest's name when the zip has one), then adds it.
fn adding(frontend: bool, description: &str, manifest: bool) -> Vec<Value> {
    let mut steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"type": "[data-field-description]", "value": description}),
    ];
    if frontend {
        steps.push(json!({"click": "[data-editor-frontend]"}));
        steps.push(json!({"wait": if manifest { "[data-package-name-from=manifest]" } else { "[data-package-name-from=feature]" }}));
    }
    steps.push(json!({"click": "[data-feature-save]"}));
    steps.push(json!({"click": "[data-confirm]"}));
    steps
}

const ADD: &str = "/api/projects/demo/features";
const KIND: &str = "/api/projects/demo/features/home/kind";
const FIELDS: &str = "/api/projects/demo/features/home/fields";
const EDIT: &str = "/api/projects/demo/features/home";
const UPLOAD: &str = "/api/projects/demo/design-packages?name=egiftit-home";

fn saved() -> Vec<Value> {
    vec![
        answer("POST", ADD, 200, json!({"feature": "home"})),
        answer(
            "POST",
            KIND,
            200,
            json!({"feature": "home", "kind": "frontend"}),
        ),
    ]
}

fn installed(url: &str) -> Value {
    answer(
        "POST",
        url,
        200,
        json!({"package": "egiftit-home", "files": 2, "bytes": 120}),
    )
}

fn fields(description: &str) -> Value {
    answer(
        "GET",
        FIELDS,
        200,
        json!({"fields": {"name": "home", "description": description, "depends_on": [], "test_file": null, "target_files": [], "parallelizable": null}, "version": "v7"}),
    )
}

fn done(step: &str) -> Value {
    json!({"wait": format!("[data-step={step}][data-step-state=done]")})
}

#[test]
fn adding_a_frontend_feature_with_a_zip_saves_it_sets_its_kind_uploads_the_package_and_names_it_in_the_description(
) {
    let zip = package(Some("egiftit-home"));
    let mut plan = saved();
    plan.extend([
        installed(UPLOAD),
        fields("Build it."),
        answer("POST", EDIT, 200, json!({"feature": "home"})),
    ]);
    let mut steps = adding(true, "Build it.", true);
    steps.push(done("line"));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![feature("other", "standard", None)],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    let calls = page.calls();
    assert_eq!(
        calls,
        [
            format!("POST {ADD}"),
            format!("POST {KIND}"),
            format!("POST {UPLOAD}"),
            format!("GET {FIELDS}"),
            format!("POST {EDIT}")
        ],
        "{}",
        page.result
    );
    let sent = page.sent();
    let added: Value = serde_json::from_str(sent[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(added["fields"]["name"], "home", "{added}");
    assert_eq!(sent[1]["body"], json!({"kind": "frontend"}).to_string());
    assert_eq!(
        sent[2]["body"]["blob"],
        json!(zip.len()),
        "the zip itself is the body: {}",
        sent[2]
    );
    assert_eq!(sent[2]["auth"], format!("Bearer {TOKEN}"));
    assert_eq!(sent[2]["contentType"], "application/zip");
    let edit: Value = serde_json::from_str(sent[4]["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        edit,
        json!({"fields": {"description": "Build it.\n\nDesign package: egiftit-home"}, "version": "v7"}),
        "the edit uses the current version"
    );
    let text = page.text();
    for said in [
        "Saved home.",
        "Kind set to frontend.",
        "Installed designs/egiftit-home/ (2 files).",
        "Added “Design package: egiftit-home” to the description.",
    ] {
        assert!(text.contains(said), "{said:?} in {text}");
    }
    assert!(
        page.unanswered.iter().all(|u| u.starts_with("GET")),
        "{:?}",
        page.unanswered
    );
}

#[test]
fn without_a_readable_manifest_the_package_is_named_after_the_feature_and_the_name_can_be_changed()
{
    let zip = package(None);
    let mut steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-package-name-from=feature]"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(zip_file(&zip)),
        steps.clone(),
    ) else {
        return;
    };
    assert_eq!(page.evals("name"), "home", "{}", page.result);
    assert!(
        page.text().contains("64 MiB"),
        "the limit is said before upload: {}",
        page.text()
    );

    steps.push(json!({"type": "[data-package-name]", "value": "egiftit-home"}));
    steps.push(json!({"click": "[data-feature-save]"}));
    steps.push(json!({"click": "[data-confirm]"}));
    steps.push(done("upload"));
    let mut plan = saved();
    plan.extend([
        installed(UPLOAD),
        fields(""),
        answer("POST", EDIT, 200, json!({})),
    ]);
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert!(
        page.calls().contains(&format!("POST {UPLOAD}")),
        "the typed name is used: {:?}",
        page.calls()
    );
}

#[test]
fn a_description_that_already_names_a_package_is_not_given_a_second_line() {
    let zip = package(Some("egiftit-home"));
    let mut plan = saved();
    plan.extend([
        installed(UPLOAD),
        fields("Build it.\nDesign package: shared"),
    ]);
    let mut steps = adding(true, "Build it.\nDesign package: shared", true);
    steps.push(done("line"));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert!(
        !page.calls().contains(&format!("POST {EDIT}")),
        "{:?}",
        page.calls()
    );
    assert!(
        page.text()
            .contains("The description already names a design package."),
        "{}",
        page.text()
    );
}

#[test]
fn a_name_already_taken_asks_to_replace_and_replace_sends_it_again_with_replace() {
    let zip = package(Some("egiftit-home"));
    let taken = answer(
        "POST",
        UPLOAD,
        409,
        json!({"error": "designs/egiftit-home/ already exists"}),
    );
    let replaced = format!("{UPLOAD}&replace=1");
    let mut plan = saved();
    plan.extend([
        taken.clone(),
        installed(&replaced),
        fields(""),
        answer("POST", EDIT, 200, json!({})),
    ]);
    let mut steps = adding(true, "", true);
    steps.push(json!({"wait": "[data-replace-package]"}));
    steps.push(json!({"click": "[data-replace-package] [data-confirm]"}));
    steps.push(done("line"));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    let uploads: Vec<String> = page
        .calls()
        .into_iter()
        .filter(|c| c.contains("design-packages"))
        .collect();
    assert_eq!(
        uploads,
        [format!("POST {UPLOAD}"), format!("POST {replaced}")],
        "{}",
        page.result
    );

    // The question names the folder taken.
    let mut plan = saved();
    plan.push(taken.clone());
    let mut steps = adding(true, "", true);
    steps.push(json!({"wait": "[data-replace-package]"}));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert!(
        page.text()
            .contains("designs/egiftit-home/ already exists. Replace it?"),
        "the question was asked: {}",
        page.text()
    );

    // Cancel leaves the feature saved without the package.
    let mut plan = saved();
    plan.push(taken);
    let mut steps = adding(true, "", true);
    steps.push(json!({"wait": "[data-replace-package]"}));
    steps.push(json!({"click": "[data-replace-package] [data-cancel]"}));
    steps.push(json!({"wait": "[data-step=upload][data-step-state=stopped]"}));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(
        page.calls(),
        [
            format!("POST {ADD}"),
            format!("POST {KIND}"),
            format!("POST {UPLOAD}")
        ],
        "{}",
        page.result
    );
    assert!(page.text().contains("Saved home."), "{}", page.text());
}

#[test]
fn a_failed_upload_says_why_and_retry_sends_only_the_upload_again() {
    let zip = package(Some("egiftit-home"));
    let refused = answer(
        "POST",
        UPLOAD,
        400,
        json!({"error": "notes.exe is not a file type a design package holds"}),
    );
    let mut plan = saved();
    plan.push(refused.clone());
    let mut steps = adding(true, "", true);
    steps.push(json!({"wait": "[data-step=upload][data-step-state=failed]"}));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps.clone(),
    ) else {
        return;
    };
    assert!(
        page.text()
            .contains("notes.exe is not a file type a design package holds"),
        "{}",
        page.text()
    );
    assert_eq!(
        page.calls().len(),
        3,
        "the description is left alone: {:?}",
        page.calls()
    );

    let mut plan = saved();
    plan.extend([
        refused,
        installed(UPLOAD),
        fields(""),
        answer("POST", EDIT, 200, json!({})),
    ]);
    steps.push(json!({"click": "[data-step-retry=upload]"}));
    steps.push(done("line"));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(
        page.calls(),
        [
            format!("POST {ADD}"),
            format!("POST {KIND}"),
            format!("POST {UPLOAD}"),
            format!("POST {UPLOAD}"),
            format!("GET {FIELDS}"),
            format!("POST {EDIT}")
        ],
        "{}",
        page.result
    );
}

#[test]
fn a_kind_that_is_not_set_leaves_the_feature_saved_says_why_and_sends_no_upload() {
    let zip = package(Some("egiftit-home"));
    let plan = vec![
        answer("POST", ADD, 200, json!({})),
        answer(
            "POST",
            KIND,
            409,
            json!({"error": "home is not in this project's ledger"}),
        ),
    ];
    let mut steps = adding(true, "", true);
    steps.push(json!({"wait": "[data-step=kind][data-step-state=failed]"}));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(
        page.calls(),
        [format!("POST {ADD}"), format!("POST {KIND}")],
        "{}",
        page.result
    );
    let text = page.text();
    assert!(
        text.contains("Saved home.")
            && text.contains("The kind wasn't set: home is not in this project's ledger"),
        "{text}"
    );
}

#[test]
fn a_file_over_64_mib_is_refused_in_the_browser_without_a_request() {
    let big = json!({"name": "huge.zip", "size": 64 * 1024 * 1024 + 1});
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-package-problem]"}),
        json!({"click": "[data-feature-save]"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(big),
        steps,
    ) else {
        return;
    };
    assert!(
        page.text().contains("huge.zip is over the 64 MiB limit"),
        "{}",
        page.text()
    );
    assert_eq!(
        page.calls(),
        Vec::<String>::new(),
        "nothing is sent: {}",
        page.result
    );
}

#[test]
fn a_manifest_that_unpacks_to_over_1_mib_is_not_read_and_the_feature_names_the_package() {
    let zip = padded_package("egiftit-home");
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-package-name-from=feature]"}),
        json!({"eval": "reads", "js": "return window.__blobReads || 0;"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(page.evals("name"), "home", "{}", page.result);
    // The zip's end and its directory only: the manifest's own bytes are never unpacked.
    assert_eq!(page.evals("reads"), 2, "{}", page.result);
}

#[test]
fn a_manifest_that_claims_to_be_small_but_unpacks_to_over_1_mib_is_stopped_as_it_inflates() {
    let zip = lying_package("egiftit-home");
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-package-name-from=feature]"}),
        json!({"eval": "reads", "js": "return window.__blobReads || 0;"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(page.evals("name"), "home", "{}", page.result);
    // The size claimed lets the entry be read (end, directory, local header, entry), and its inflating stops it.
    assert_eq!(page.evals("reads"), 4, "{}", page.result);
}

#[test]
fn saving_waits_while_the_zips_manifest_is_read() {
    let zip = package(Some("egiftit-home"));
    for path in ["/projects/demo/features", "/projects/demo/features/home"] {
        let mut steps = if path.ends_with("/home") {
            vec![json!({"click": "[data-package-upload]"})]
        } else {
            vec![
                json!({"click": "[data-feature-add]"}),
                json!({"type": "[data-field-name]", "value": "home"}),
                json!({"click": "[data-editor-frontend]"}),
            ]
        };
        steps.push(json!({"wait": "[data-package-name-from=manifest]"}));
        steps.push(json!({"eval": "picked", "js": "return window.__whilePicked || null;"}));
        steps.push(json!({"eval": "after", "js": "var s = document.querySelector('[data-feature-save], [data-package-send]'); return [s.disabled, document.querySelector('[data-package-reading]') !== null];"}));
        let features = if path.ends_with("/home") {
            vec![feature("home", "frontend", None)]
        } else {
            vec![]
        };
        let Some(page) = open(1280, path, features, vec![], Some(zip_file(&zip)), steps) else {
            return;
        };
        assert_eq!(
            page.evals("picked"),
            &json!({"disabled": true, "reading": true}),
            "{path}: {}",
            page.result
        );
        assert_eq!(
            page.evals("after"),
            &json!([false, false]),
            "{path}: {}",
            page.result
        );
        assert_eq!(page.evals("name"), "egiftit-home", "{path}");
    }
}

#[test]
fn turning_frontend_off_while_the_manifest_is_read_drops_the_zip_and_leaves_saving_open() {
    let mut zip = zip_file(&package(Some("egiftit-home")));
    zip["toggle"] = json!(true);
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-feature-save]:not([disabled])"}),
        json!({"eval": "after", "js": "var input = document.querySelector('[data-package-file]'); return [document.querySelector('[data-package-reading]') !== null, input === null ? null : input.files.length];"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(zip),
        steps,
    ) else {
        return;
    };
    assert_eq!(
        page.evals("after"),
        &json!([false, 0]),
        "the zip picked before Frontend went off is gone: {}",
        page.result
    );
}

#[test]
fn a_passkey_sessions_upload_carries_its_csrf_token_and_a_step_up_is_done_once_before_it_is_sent_again(
) {
    let zip = package(Some("egiftit-home"));
    let home = || vec![feature("home", "frontend", None)];
    let upload = |last: Value| {
        vec![
            json!({"click": "[data-package-upload]"}),
            json!({"wait": "[data-package-name-from=manifest]"}),
            json!({"click": "[data-package-send]"}),
            last,
        ]
    };
    let step_up = || answer("POST", UPLOAD, 401, json!({"error": "step_up_required"}));
    let begin = answer(
        "POST",
        "/auth/confirm/begin",
        200,
        json!({"challenge": "AAAA", "rpId": "127.0.0.1", "userVerification": "preferred", "timeout": 1000, "allowCredentials": []}),
    );
    let uploads = |page: &Page| {
        page.sent()
            .into_iter()
            .filter(|s| s["url"].as_str().unwrap().contains("design-packages"))
            .collect::<Vec<_>>()
    };
    let calls_to =
        |page: &Page, path: &str| page.calls().iter().filter(|c| c.ends_with(path)).count();

    // A step-up asked for: the passkey is checked once, then the upload is sent once more.
    let plan = vec![
        step_up(),
        begin.clone(),
        answer("POST", "/auth/step-up", 200, json!({})),
        installed(UPLOAD),
        fields("Build it."),
        answer("POST", EDIT, 200, json!({})),
    ];
    let Some(page) = open_session(
        "/projects/demo/features/home",
        home(),
        plan,
        Some(zip_file(&zip)),
        upload(done("line")),
    ) else {
        return;
    };
    let sent = uploads(&page);
    assert_eq!(sent.len(), 2, "{}", page.result);
    for each in &sent {
        assert_eq!(
            each["csrf"], "c-1",
            "the session's CSRF token goes with each upload: {each}"
        );
        assert_eq!(each["auth"], Value::Null, "no bearer token: {each}");
    }
    assert_eq!(calls_to(&page, "/auth/step-up"), 1, "{:?}", page.calls());

    // A step-up that does not go through: nothing is sent again, and the step says why.
    let plan = vec![
        step_up(),
        answer("POST", "/auth/confirm/begin", 500, json!({})),
    ];
    let Some(page) = open_session(
        "/projects/demo/features/home",
        home(),
        plan,
        Some(zip_file(&zip)),
        upload(json!({"wait": "[data-step=upload][data-step-state=failed]"})),
    ) else {
        return;
    };
    assert_eq!(uploads(&page).len(), 1, "{}", page.result);
    assert_eq!(calls_to(&page, "/auth/step-up"), 0, "{:?}", page.calls());
    assert!(
        page.text()
            .contains("The package wasn't uploaded: The passkey check could not start."),
        "{}",
        page.text()
    );

    // A 401 that is not a step-up (the session has ended: the status says so from then on) signs out rather
    // than retrying.
    let status = |signed_in: bool, keep: bool| json!({"method": "GET", "url": "/auth/status", "status": 200, "json": {"passkeys": true, "signed_in": signed_in, "csrf": "c-1"}, "keep": keep});
    let plan = vec![
        status(true, false),
        status(true, false),
        answer("POST", UPLOAD, 401, json!({"error": "unauthorized"})),
        status(false, true),
    ];
    let Some(page) = open_as(
        true,
        1280,
        "/projects/demo/features/home",
        home(),
        plan,
        Some(zip_file(&zip)),
        upload(json!({"wait": ".signin-page"})),
    ) else {
        return;
    };
    assert_eq!(uploads(&page).len(), 1, "{}", page.result);
    assert_eq!(
        calls_to(&page, "/auth/confirm/begin"),
        0,
        "{:?}",
        page.calls()
    );
    assert!(
        !page.text().contains("Installed designs/"),
        "{}",
        page.text()
    );
}

#[test]
fn an_upload_refused_for_the_sign_in_after_its_step_up_signs_out() {
    let zip = package(Some("egiftit-home"));
    let upload = vec![
        json!({"click": "[data-package-upload]"}),
        json!({"wait": "[data-package-name-from=manifest]"}),
        json!({"click": "[data-package-send]"}),
        json!({"wait": ".signin-page"}),
    ];
    let status = |signed_in: bool, keep: bool| json!({"method": "GET", "url": "/auth/status", "status": 200, "json": {"passkeys": true, "signed_in": signed_in, "csrf": "c-1"}, "keep": keep});
    let begin = answer(
        "POST",
        "/auth/confirm/begin",
        200,
        json!({"challenge": "AAAA", "rpId": "127.0.0.1", "userVerification": "preferred", "timeout": 1000, "allowCredentials": []}),
    );
    // Read on opening, then for the CSRF token of the upload, of the step-up and of the upload sent again.
    let mut plan = vec![
        status(true, false),
        status(true, false),
        status(true, false),
        status(true, false),
    ];
    plan.extend([
        answer("POST", UPLOAD, 401, json!({"error": "step_up_required"})),
        begin,
        answer("POST", "/auth/step-up", 200, json!({})),
        answer("POST", UPLOAD, 401, json!({"error": "unauthorized"})),
        status(false, true),
    ]);
    let Some(page) = open_as(
        true,
        1280,
        "/projects/demo/features/home",
        vec![feature("home", "frontend", None)],
        plan,
        Some(zip_file(&zip)),
        upload,
    ) else {
        return;
    };
    let uploads = page
        .sent()
        .into_iter()
        .filter(|s| s["url"].as_str().unwrap().contains("design-packages"))
        .count();
    assert_eq!(
        uploads, 2,
        "sent once more after the step-up, then signed out: {}",
        page.result
    );
}

#[test]
fn with_frontend_off_there_is_no_package_field_and_no_upload() {
    let zip = package(Some("egiftit-home"));
    let mut steps = adding(false, "", false);
    steps.push(json!({"wait": "[role=status]", "text": "Added home."}));
    steps.push(json!({"eval": "field", "js": "return document.querySelectorAll('[data-package-field]').length;"}));
    let Some(page) = open(
        1280,
        "/projects/demo/features",
        vec![],
        vec![answer("POST", ADD, 200, json!({}))],
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(page.calls(), [format!("POST {ADD}")], "{}", page.result);
    assert_eq!(page.evals("field"), 0, "{}", page.result);
}

#[test]
fn an_existing_frontend_features_upload_package_uploads_the_same_way() {
    let zip = package(Some("egiftit-home"));
    let plan = vec![
        installed(UPLOAD),
        fields("Build it."),
        answer("POST", EDIT, 200, json!({})),
    ];
    let steps = vec![
        json!({"wait": "[data-design-package]", "text": "No design package found"}),
        json!({"click": "[data-package-upload]"}),
        json!({"wait": "[data-package-name-from=manifest]"}),
        json!({"click": "[data-package-send]"}),
        done("line"),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features/home",
        vec![feature("home", "frontend", None)],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    assert_eq!(
        page.calls(),
        [
            format!("POST {UPLOAD}"),
            format!("GET {FIELDS}"),
            format!("POST {EDIT}")
        ],
        "{}",
        page.result
    );
    let edit: Value = serde_json::from_str(page.sent()[2]["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        edit,
        json!({"fields": {"description": "Build it.\n\nDesign package: egiftit-home"}, "version": "v7"})
    );
    assert!(
        page.text()
            .contains("Installed designs/egiftit-home/ (2 files)."),
        "{}",
        page.text()
    );

    // Beside a package already found, too; a standard feature has none to upload.
    let steps = vec![json!({"wait": "[data-package-upload]"})];
    let Some(page) = open(
        1280,
        "/projects/demo/features/home",
        vec![feature("home", "frontend", Some("home"))],
        vec![],
        None,
        steps,
    ) else {
        return;
    };
    assert!(page.text().contains("designs/home/"), "{}", page.text());
    let steps = vec![
        json!({"wait": "[data-frontend-switch]"}),
        json!({"eval": "upload", "js": "return document.querySelectorAll('[data-package-upload]').length;"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features/home",
        vec![feature("home", "standard", None)],
        vec![],
        None,
        steps,
    ) else {
        return;
    };
    assert_eq!(page.evals("upload"), 0, "{}", page.result);
}

#[test]
fn the_upload_package_button_is_shown_once_after_the_frontend_switch_is_turned_on_and_off() {
    // Each flip's `/kind` call, and the reload after it giving the feature that kind from then on.
    let mut plan = Vec::new();
    for (times, kind) in [(3, "frontend"), (2, "standard"), (1, "frontend")] {
        let mut reload = answer(
            "GET",
            ADD,
            200,
            json!({"features": [feature("home", kind, None)], "remote_actions": true}),
        );
        reload["after"] = json!({"url": KIND, "times": times});
        reload["keep"] = json!(true);
        plan.push(reload);
    }
    for kind in ["frontend", "standard", "frontend"] {
        plan.push(answer(
            "POST",
            KIND,
            200,
            json!({"feature": "home", "kind": kind}),
        ));
    }
    let switch = |on: bool| json!({"click": format!("[data-frontend-switch][aria-checked={on}]:not([disabled])")});
    let steps = vec![
        json!({"wait": "body[data-uploads='0'] [data-frontend-switch]"}),
        switch(false),
        json!({"wait": "body[data-uploads='1'] [data-frontend-switch][aria-checked=true]:not([disabled])"}),
        switch(true),
        json!({"wait": "body[data-uploads='0'] [data-frontend-switch][aria-checked=false]:not([disabled])"}),
        switch(false),
        json!({"wait": "body[data-uploads='1'] [data-frontend-switch][aria-checked=true]:not([disabled])"}),
        // Upload package opens one field in its place; Cancel brings the button back, and it opens one again.
        json!({"click": "[data-package-upload]"}),
        json!({"wait": "body[data-uploads='0'] [data-package-field]"}),
        json!({"click": ".package-upload [data-cancel]"}),
        json!({"click": "body[data-uploads='1'] [data-package-upload]"}),
        json!({"wait": "body[data-uploads='0'] [data-package-field]"}),
        json!({"eval": "uploads", "js": "return window.__uploads;"}),
        json!({"eval": "fields", "js": "return document.querySelectorAll('[data-package-field]').length;"}),
    ];
    let Some(page) = open(
        1280,
        "/projects/demo/features/home",
        vec![feature("home", "standard", None)],
        plan,
        None,
        steps,
    ) else {
        return;
    };
    let kinds: Vec<String> = page
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("POST"))
        .collect();
    assert_eq!(
        kinds,
        [
            format!("POST {KIND}"),
            format!("POST {KIND}"),
            format!("POST {KIND}")
        ],
        "{}",
        page.result
    );
    let bodies: Vec<Value> = page
        .sent()
        .iter()
        .filter(|s| s["method"] == "POST")
        .map(|s| s["body"].clone())
        .collect();
    assert_eq!(
        bodies,
        ["frontend", "standard", "frontend"].map(|kind| json!(json!({"kind": kind}).to_string())),
        "{}",
        page.result
    );
    // Standard, on, off, on, the field opened, Cancel, the field opened again: one button at most each time.
    assert_eq!(
        page.evals("uploads"),
        &json!([0, 1, 0, 1, 0, 1, 0]),
        "{}",
        page.result
    );
    assert_eq!(page.evals("fields"), 1, "{}", page.result);
}

#[test]
fn the_field_and_the_steps_fit_at_390_wide_while_the_upload_shows_its_progress() {
    let zip = package(Some("egiftit-home"));
    let mut plan = saved();
    let mut held = installed(UPLOAD);
    held["hold"] = json!(true);
    plan.push(held);
    let field = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"wait": "[data-package-name-from=manifest]"}),
        json!({"boxes": "[data-package-field]"}),
    ];
    let Some(page) = open(
        PHONE,
        "/projects/demo/features",
        vec![],
        vec![],
        Some(zip_file(&zip)),
        field.clone(),
    ) else {
        return;
    };
    fits(&page);
    assert_eq!(
        page.result["boxes"]["[data-package-field]"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "{}",
        page.result
    );

    let mut steps = field;
    steps.extend([
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
        json!({"wait": "[data-step=upload][data-step-state=working]", "text": "Uploading… 50%"}),
    ]);
    let Some(page) = open(
        PHONE,
        "/projects/demo/features",
        vec![],
        plan,
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    fits(&page);
    assert!(page.text().contains("Uploading… 50%"), "{}", page.text());

    let steps = vec![
        json!({"click": "[data-package-upload]"}),
        json!({"wait": "[data-package-name-from=manifest]"}),
    ];
    let Some(page) = open(
        PHONE,
        "/projects/demo/features/home",
        vec![feature("home", "frontend", None)],
        vec![],
        Some(zip_file(&zip)),
        steps,
    ) else {
        return;
    };
    fits(&page);
}

fn fits(page: &Page) {
    let result = &page.result;
    assert!(
        result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
        "the page scrolls sideways: {result}"
    );
    assert_eq!(
        result["offenders"],
        json!([]),
        "something runs past the screen: {result}"
    );
}
