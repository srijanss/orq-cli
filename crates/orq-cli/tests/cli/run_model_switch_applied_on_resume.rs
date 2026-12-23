use std::collections::BTreeMap;
use std::process::Output;

use orq_orchestrator::{
    carry_session_references, session_references, Event, RoleProfile, RunRecord, RunStore,
};
use orq_test_support::{write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, printed, stderr, ProviderWorld, World, PROFILES,
    SKIP_GATE_FIX,
};

fn world(tag: &str, agent: &FakeAgent) -> ProviderWorld {
    let w = World::new("orq-switch-apply", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, agent);
    w.with_provider(github().build())
}

fn start(w: &ProviderWorld) -> Output {
    w.run_feature(&w.path, "COM-01")
        .arg("--no-ci-check")
        .output()
        .unwrap()
}

fn start_paused(w: &ProviderWorld) -> (String, RunStore) {
    let gate_runs = w.pausing_gate();
    w.paused_run(&start(w), &gate_runs)
}

fn setup_profiles(w: &World) {
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
}

#[test]
fn a_resumed_run_uses_the_latest_requested_profile_per_role_and_records_the_switch() {
    let agent = committing_agent();
    let w = world("apply", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    let before = store.load(&run_id).unwrap().profiles;

    w.switch(&run_id, "reviewer", "slow-claude");
    w.switch(&run_id, "reviewer", "team-pi");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));

    let new_id = w.resumed_run(&run_id);
    let after = store.load(&new_id).unwrap().profiles;
    assert_eq!(after["reviewer"].harness, "pi");
    assert_eq!(after["reviewer"].model, "team/model");
    // The role with no request keeps its profile.
    assert_eq!(after["implementer"], before["implementer"]);

    let switched: Vec<_> = store
        .events(&new_id)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "run.model_switched")
        .collect();
    assert_eq!(switched.len(), 1);
    assert_eq!(switched[0].payload["role"], "reviewer");
    assert_eq!(
        switched[0].payload["from"]["model"],
        before["reviewer"].model
    );
    assert_eq!(switched[0].payload["to"]["model"], "team/model");
}

#[test]
fn both_roles_can_be_switched_independently_and_a_resume_without_requests_records_no_switch() {
    let agent = committing_agent();
    let w = world("both", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    w.switch(&run_id, "implementer", "slow-claude");
    w.switch(&run_id, "reviewer", "fast-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let after = store.load(&w.resumed_run(&run_id)).unwrap().profiles;
    assert_eq!(after["implementer"].model, "opus");
    assert_eq!(after["reviewer"].model, "sonnet");

    let w = world("none", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let new_id = w.resumed_run(&run_id);
    assert!(store
        .events(&new_id)
        .unwrap()
        .iter()
        .all(|e| e.kind != "run.model_switched"));
    assert_eq!(
        store.load(&new_id).unwrap().profiles,
        store.load(&run_id).unwrap().profiles
    );
}

#[test]
fn a_run_setting_model_does_not_override_a_requested_implementer_profile() {
    let agent = committing_agent();
    let w = world("setting", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    w.switch(&run_id, "implementer", "slow-claude");
    let run_toml = w.repo.root().join(".orq/run.toml");
    let mut text = std::fs::read_to_string(&run_toml).unwrap();
    text.push_str("model = \"haiku\"\n");
    std::fs::write(&run_toml, text).unwrap();

    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        store.load(&w.resumed_run(&run_id)).unwrap().profiles["implementer"].model,
        "opus"
    );
}

#[test]
fn a_profile_that_is_no_longer_configured_refuses_the_resume_and_starts_no_run() {
    let agent = committing_agent();
    let w = world("gone", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    w.switch(&run_id, "reviewer", "team-pi");
    std::fs::write(
        w.repo.root().join(".orq.toml"),
        "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n",
    )
    .unwrap();

    let out = w.resume(&run_id);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("team-pi") && err.contains("no longer configured"),
        "{err}"
    );
    assert_eq!(store.run_ids().unwrap().len(), 1);
}

#[test]
fn an_unswitched_role_keeps_its_stored_profile_even_when_the_configuration_no_longer_has_it() {
    let agent = committing_agent();
    let w = world("lost", &agent);
    std::fs::write(
        w.repo.root().join(".orq.toml"),
        PROFILES.to_string() + "\n[roles]\nreviewer = \"team-pi\"\n",
    )
    .unwrap();
    let (run_id, store) = start_paused(&w);
    let before = store.load(&run_id).unwrap().profiles;
    assert_eq!(before["reviewer"].model, "team/model");
    std::fs::write(
        w.repo.root().join(".orq.toml"),
        "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n",
    )
    .unwrap();

    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        store.load(&w.resumed_run(&run_id)).unwrap().profiles,
        before
    );
}

#[test]
fn a_resume_restores_the_model_the_run_was_started_with_after_the_setting_is_gone() {
    let agent = committing_agent();
    let w = world("chain", &agent);
    setup_profiles(&w);
    let run_toml = w.repo.root().join(".orq/run.toml");
    // The run starts with a run-level model, which the stored implementer profile records.
    w.pausing_gate();
    let mut text = std::fs::read_to_string(&run_toml).unwrap();
    text.push_str("model = \"haiku\"\n");
    std::fs::write(&run_toml, text).unwrap();
    let first = start(&w);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let (run_id, store) = (w.only_run(), w.store());
    assert_eq!(
        store.load(&run_id).unwrap().profiles["implementer"].model,
        "haiku"
    );
    // The setting goes away; the resume still continues on the model the run was started with.
    let text = std::fs::read_to_string(&run_toml)
        .unwrap()
        .replace("model = \"haiku\"\n", "");
    std::fs::write(&run_toml, text).unwrap();
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        store.load(&w.resumed_run(&run_id)).unwrap().profiles["implementer"].model,
        "haiku"
    );
}

#[test]
fn a_switch_keeps_the_sessions_already_run_queryable_with_their_harness_and_model() {
    let agent = committing_agent();
    let w = world("sessions", &agent);
    setup_profiles(&w);
    let (run_id, store) = start_paused(&w);
    let had = store.load(&run_id).unwrap().profiles["implementer"].clone();
    let events_before = store.events(&run_id).unwrap().len();

    w.switch(&run_id, "implementer", "slow-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let new_id = w.resumed_run(&run_id);
    let sessions = orq_orchestrator::session_references(&store, &new_id).unwrap();
    let first = sessions
        .iter()
        .find(|s| s.run_id == run_id && s.stage == "implement_and_review")
        .expect("the paused run's implement session");
    assert_eq!(
        (
            first.role.as_str(),
            first.harness.as_str(),
            first.model.as_str()
        ),
        ("implementer", had.harness.as_str(), had.model.as_str())
    );
    // Nothing of the paused run's history was deleted or overwritten (only the switch request and the resume were added).
    assert!(store.events(&run_id).unwrap().len() >= events_before);
    assert_eq!(store.load(&run_id).unwrap().profiles["implementer"], had);
}

fn chain_record(id: &str, model: &str) -> RunRecord {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "implementer".to_string(),
        RoleProfile {
            harness: "claude".into(),
            model: model.into(),
            thinking: None,
            thinking_source: None,
            model_source: None,
        },
    );
    RunRecord {
        delivery: Default::default(),
        run_id: id.into(),
        project_id: "p".into(),
        feature_id: "F".into(),
        remote: "origin".into(),
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: "orq/x".into(),
        worktree: std::path::PathBuf::from("/tmp/none"),
        repository: String::new(),
        profiles,
    }
}

fn chain_session_started(run: &str, stage: &str, session: Option<&str>) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{run}-{stage}"),
        run_id: run.into(),
        project_id: "p".into(),
        feature_id: "F".into(),
        kind: "stage.started".into(),
        stage: Some(stage.into()),
        attempt: 1,
        occurred_at: "2026-11-02T10:00:00Z".into(),
        payload: serde_json::json!({ "session_id": session, "log": "/tmp/x.log" }),
    }
}

#[test]
fn sessions_of_every_earlier_run_in_a_chain_stay_queryable_and_history_is_untouched() {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-session-refs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = RunStore::new(&dir);
    for (id, model) in [("run-1", "sonnet"), ("run-2", "opus"), ("run-3", "opus")] {
        store.create(&chain_record(id, model)).unwrap();
    }
    store
        .append_event(&chain_session_started(
            "run-1",
            "implement_and_review",
            Some("sess-1"),
        ))
        .unwrap();
    store
        .append_event(&chain_session_started("run-2", "gate_fix", None))
        .unwrap();
    let before = store.events("run-1").unwrap();

    carry_session_references(&store, &store.load("run-2").unwrap(), "run-1").unwrap();
    carry_session_references(&store, &store.load("run-3").unwrap(), "run-2").unwrap();

    let refs = session_references(&store, "run-3").unwrap();
    assert_eq!(refs.len(), 2, "{refs:?}");
    assert_eq!(
        (
            refs[0].run_id.as_str(),
            refs[0].stage.as_str(),
            refs[0].model.as_str(),
            refs[0].session_id.as_deref()
        ),
        ("run-1", "implement_and_review", "sonnet", Some("sess-1"))
    );
    assert_eq!(
        (
            refs[1].run_id.as_str(),
            refs[1].stage.as_str(),
            refs[1].model.as_str(),
            refs[1].session_id.as_deref()
        ),
        ("run-2", "gate_fix", "opus", None)
    );
    assert_eq!(refs[0].harness, "claude");
    assert_eq!(refs[0].role, "implementer");
    assert_eq!(store.events("run-1").unwrap(), before);
}

#[test]
fn a_carried_history_that_cannot_be_decoded_is_an_error_not_an_empty_history() {
    for (tag, payload) in [
        (
            "malformed",
            serde_json::json!({ "sessions": [{ "run_id": "run-0" }] }),
        ),
        ("missing", serde_json::json!({})),
    ] {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-session-refs-bad-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = RunStore::new(&dir);
        store.create(&chain_record("run-1", "sonnet")).unwrap();
        let mut bad = chain_session_started("run-1", "x", None);
        bad.kind = "run.sessions_carried".into();
        bad.stage = None;
        bad.payload = payload;
        store.append_event(&bad).unwrap();
        assert!(
            matches!(
                session_references(&store, "run-1"),
                Err(orq_orchestrator::StoreError::Corrupt(_))
            ),
            "{tag}"
        );
    }
}
