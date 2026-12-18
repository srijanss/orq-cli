//! `POST /api/projects/{id}/runs/{run}/send-back` with `{"findings": [...], "note": "..."}` asks the provider to
//! send a run back from its delivery review with the chosen findings (their positions in the review) and the
//! owner's note. It is there only when remote actions are on and answers 202 with the run that carries on. A
//! refusal is the orchestrator's own words; every attempt is audited as run.send_back.

use orq_core::remote_audit;
use orq_core::remote_inbox::{
    handle_with_body, step_up_action, ProjectsProvider, RemoteConfig, Request, RunControlOutcome,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};
use std::sync::Mutex;

type Asked = (String, Vec<usize>, String);

struct Fake {
    asked: Mutex<Vec<Asked>>,
}

impl ProjectsProvider for Fake {
    fn projects(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    fn send_back_run(
        &self,
        _id: &str,
        run: &str,
        findings: &[usize],
        note: &str,
    ) -> Result<RunControlOutcome, String> {
        self.asked
            .lock()
            .unwrap()
            .push((run.into(), findings.to_vec(), note.into()));
        match run {
            "r-ok" => Ok(RunControlOutcome::Done("r-next".into())),
            "r-twice" => Ok(RunControlOutcome::Refused(
                "r-twice was already sent back twice; merge or stop it".into(),
            )),
            "r-broken" => Err("git worktree add failed in /home/me/r-broken".into()),
            _ => Ok(RunControlOutcome::Unknown),
        }
    }
}

fn roots(tag: &str) -> StorageRoots {
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-runsendback-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    roots
}

fn post(roots: &StorageRoots, fake: &Fake, run: &str, body: &str) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let path = format!("/api/projects/p-1/runs/{run}/send-back");
    let request = Request {
        method: "POST",
        path: &path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with_body(roots, &config, "p", "p", &request, body.as_bytes(), fake);
    (r.status, r.body)
}

fn audit(roots: &StorageRoots) -> Vec<(String, String, String)> {
    remote_audit::read(roots, 20)
        .unwrap()
        .iter()
        .rev()
        .map(|l| {
            (
                l["action"].as_str().unwrap().to_string(),
                l["outcome"].as_str().unwrap().to_string(),
                l["reason"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[test]
fn a_run_is_sent_back_with_the_chosen_findings_only_with_actions_on_and_every_attempt_is_audited() {
    let roots = roots("send-back");
    let fake = Fake {
        asked: Mutex::new(Vec::new()),
    };
    let chosen = r#"{"findings": [0, 2], "note": "keep the orders table"}"#;
    assert_eq!(post(&roots, &fake, "r-ok", chosen).0, 404, "off by default");
    assert!(fake.asked.lock().unwrap().is_empty());
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();

    assert_eq!(
        post(&roots, &fake, "r-ok", chosen),
        (202, json!({"run": "r-next"}))
    );
    for bad in [
        r#"{"note": "no findings"}"#,
        r#"{"findings": "0"}"#,
        r#"{"findings": [-1]}"#,
        r#"{"findings": [0.5]}"#,
        r#"{"findings": [0], "note": 3}"#,
        r#"{"findings": [0], "answer": "x"}"#,
    ] {
        assert_eq!(post(&roots, &fake, "r-ok", bad).0, 400, "{bad}");
    }
    assert_eq!(
        post(&roots, &fake, "r-twice", r#"{"findings": [1]}"#),
        (
            409,
            json!({"error": "r-twice was already sent back twice; merge or stop it"})
        )
    );
    assert_eq!(
        post(&roots, &fake, "r-broken", r#"{"findings": [1]}"#),
        (500, json!({"error": "the run could not be sent back"}))
    );
    assert_eq!(post(&roots, &fake, "r-none", r#"{"findings": [1]}"#).0, 404);

    assert_eq!(
        fake.asked.lock().unwrap()[0],
        (
            "r-ok".to_string(),
            vec![0, 2],
            "keep the orders table".to_string()
        )
    );
    assert_eq!(
        fake.asked.lock().unwrap()[1].2,
        "",
        "no note is an empty one"
    );
    let row = |o: &str, r: &str| ("run.send_back".to_string(), o.to_string(), r.to_string());
    let bad = row("refused", "bad request body");
    assert_eq!(
        audit(&roots),
        [
            row("refused", "remote actions are off"),
            row("allowed", "findings 0, 2; note: keep the orders table"),
            bad.clone(),
            bad.clone(),
            bad.clone(),
            bad.clone(),
            bad.clone(),
            bad,
            row(
                "refused",
                "r-twice was already sent back twice; merge or stop it"
            ),
            row("refused", "the run could not be sent back"),
            row("refused", "no such project or run"),
        ]
    );
    assert_eq!(
        step_up_action("POST", "/api/projects/p-1/runs/r-ok/send-back", b"", None),
        None,
        "as a resume, no step up"
    );
}
