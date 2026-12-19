//! A design group's runner: each member gets its own implement session, the gate and, for a frontend member,
//! its own design loop, in the group's order, and the group is finished once.

/// A run of the store, for the group runner's events.
fn store(tag: &str) -> (orq_orchestrator::RunStore, std::path::PathBuf) {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-design-group-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = orq_orchestrator::RunStore::new(&root.join("state"));
    store
        .create(&orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "hero".to_string(),
            remote: "origin".to_string(),
            provider: "github".to_string(),
            target_branch: "main".to_string(),
            base_sha: "0".repeat(40),
            branch: "fix--hero".to_string(),
            worktree: root.join("worktree"),
            repository: String::new(),
            profiles: Default::default(),
        })
        .unwrap();
    (store, root)
}

fn member(feature: &str, components: &[&str]) -> orq_orchestrator::DesignGroupMember {
    orq_orchestrator::DesignGroupMember {
        feature: feature.to_string(),
        frontend: !components.is_empty(),
        components: components.iter().map(|c| c.to_string()).collect(),
    }
}

/// Fake steps: every call is written down; `stop` names the step (`"design b"`) that stops the group.
#[derive(Default)]
struct Steps {
    calls: Vec<String>,
    stop: Option<String>,
}

impl Steps {
    fn step(&mut self, call: String) -> Result<Option<String>, orq_orchestrator::StoreError> {
        let stops = self.stop.as_deref() == Some(call.as_str());
        self.calls.push(call.clone());
        Ok(stops.then(|| format!("{call} needs review")))
    }
}

impl orq_orchestrator::DesignGroupSteps for Steps {
    type Stop = String;

    fn implement(
        &mut self,
        at: &orq_orchestrator::MemberAt<'_>,
    ) -> Result<Option<String>, orq_orchestrator::StoreError> {
        self.step(format!("implement {}", at.member.feature))
    }

    fn gate(
        &mut self,
        at: &orq_orchestrator::MemberAt<'_>,
    ) -> Result<Option<String>, orq_orchestrator::StoreError> {
        self.step(format!("gate {}", at.member.feature))
    }

    fn design(
        &mut self,
        at: &orq_orchestrator::MemberAt<'_>,
        done: &[String],
    ) -> Result<Option<String>, orq_orchestrator::StoreError> {
        self.calls
            .push(format!("done {} {}", at.member.feature, done.join(",")));
        self.step(format!("design {}", at.member.feature))
    }

    fn finish(&mut self) -> Result<Option<String>, orq_orchestrator::StoreError> {
        self.step("finish".to_string())
    }
}

#[test]
fn a_group_of_three_frontend_members_runs_each_members_session_and_design_loop_in_order_and_finishes_once(
) {
    let (store, root) = store("three");
    let members = [
        member("a", &["H01"]),
        member("b", &["H02"]),
        member("c", &["H03"]),
    ];
    let mut steps = Steps::default();

    let stop = orq_orchestrator::run_design_group(&store, "run-1", &members, &mut steps).unwrap();

    assert!(stop.is_none());
    let expected = [
        "implement a",
        "gate a",
        "done a ",
        "design a",
        "implement b",
        "gate b",
        "done b H01",
        "design b",
        "implement c",
        "gate c",
        "done c H01,H02",
        "design c",
        "finish",
    ];
    assert_eq!(steps.calls, expected);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_member_that_stops_stops_the_group_and_the_resume_continues_with_it_not_the_members_before() {
    let (store, root) = store("stop-resume");
    let members = [
        member("a", &["H01"]),
        member("s", &[]),
        member("b", &["H02"]),
        member("c", &["H03"]),
    ];
    let mut first = Steps {
        stop: Some("design b".to_string()),
        ..Steps::default()
    };

    let stop = orq_orchestrator::run_design_group(&store, "run-1", &members, &mut first)
        .unwrap()
        .expect("b stops the group");

    assert_eq!(
        (
            stop.index,
            stop.of,
            stop.member.as_str(),
            stop.stop.as_str()
        ),
        (3, 4, "b", "design b needs review")
    );
    let expected = [
        "implement a",
        "gate a",
        "done a ",
        "design a",
        "implement s",
        "gate s",
        "implement b",
        "gate b",
        "done b H01",
        "design b",
    ];
    assert_eq!(
        first.calls, expected,
        "the standard member s has no design loop, and c never starts"
    );

    let mut resumed = Steps::default();
    assert!(
        orq_orchestrator::run_design_group(&store, "run-1", &members, &mut resumed)
            .unwrap()
            .is_none()
    );
    let expected = [
        "gate b",
        "done b H01",
        "design b",
        "implement c",
        "gate c",
        "done c H01,H02",
        "design c",
        "finish",
    ];
    assert_eq!(
        resumed.calls, expected,
        "b's session is not run again, nor anything of a and s"
    );
    let _ = std::fs::remove_dir_all(root);
}

fn review(verdict: orq_orchestrator::DesignVerdict) -> orq_orchestrator::DesignReviewOutcome {
    let issues = match verdict {
        orq_orchestrator::DesignVerdict::ChangesRequired => vec![orq_orchestrator::ReviewIssue {
            id: "hero-size".to_string(),
            section: "H01".to_string(),
            viewport: "desktop".to_string(),
            source: "references/desktop.png".to_string(),
            expected: "a 48px heading".to_string(),
            actual: "a 32px heading".to_string(),
            evidence: vec!["round-1/desktop/index.png".to_string()],
            severity: orq_orchestrator::Severity::Major,
            status: orq_orchestrator::IssueStatus::Open,
            fix_direction: "raise the heading size".to_string(),
            selector: None,
            confidence: None,
            basis: None,
            copy: None,
            quote: None,
            token: None,
            reference: None,
            downgraded_from: None,
            needs: None,
        }],
        _ => Vec::new(),
    };
    orq_orchestrator::DesignReviewOutcome {
        verdict,
        reason: None,
        review: Some(orq_orchestrator::DesignReview {
            run_id: "run-1".to_string(),
            reference_hash: "abc".to_string(),
            capture_revision: "rev".to_string(),
            evaluation: "compared".to_string(),
            verdict,
            checks: Vec::new(),
            issues,
            suggestions: Vec::new(),
            blockers: Vec::new(),
        }),
        report: std::path::PathBuf::from("/logs/run-1/design/report.md"),
    }
}

/// A member's fake design loop: the reviews it answers, in order; each correction moves the head.
struct Loop {
    head: String,
    reviews: std::collections::VecDeque<orq_orchestrator::DesignReviewOutcome>,
    reviewed: Vec<u32>,
}

impl Loop {
    fn new(head: &str, reviews: Vec<orq_orchestrator::DesignReviewOutcome>) -> Loop {
        Loop {
            head: head.to_string(),
            reviews: reviews.into(),
            reviewed: Vec::new(),
        }
    }
}

impl orq_orchestrator::DesignLoopSteps for Loop {
    fn head(&mut self) -> Result<String, orq_orchestrator::StoreError> {
        Ok(self.head.clone())
    }

    fn review(
        &mut self,
        round: u32,
    ) -> Result<orq_orchestrator::DesignReviewOutcome, orq_orchestrator::StoreError> {
        self.reviewed.push(round);
        Ok(self.reviews.pop_front().expect("a scripted review"))
    }

    fn correct(
        &mut self,
        batch: u32,
        _: &[orq_orchestrator::ReviewIssue],
        _: &[String],
    ) -> Result<orq_orchestrator::CorrectionOutcome, orq_orchestrator::StoreError> {
        self.head = format!("{}-fix-{batch}", self.head);
        Ok(orq_orchestrator::CorrectionOutcome::Done)
    }

    fn review_code(
        &mut self,
        _: u32,
        _: &str,
    ) -> Result<orq_orchestrator::CorrectionOutcome, orq_orchestrator::StoreError> {
        Ok(orq_orchestrator::CorrectionOutcome::Done)
    }
}

#[test]
fn each_members_design_loop_has_its_own_rounds_and_correction_budget() {
    use orq_orchestrator::DesignVerdict::{ChangesRequired, Pass};
    let (store, root) = store("budget");
    let mut a = Loop::new("a", vec![review(ChangesRequired), review(ChangesRequired)]);
    let ended =
        orq_orchestrator::run_design_loop_member(&store, "run-1", Some("a"), 1, &mut a).unwrap();
    assert!(
        matches!(
            ended,
            orq_orchestrator::DesignLoopOutcome::NeedsReview { .. }
        ),
        "{ended:?}"
    );

    // b's loop starts at round 1 with the whole budget: a's correction round is not counted against it.
    let mut b = Loop::new("b", vec![review(ChangesRequired), review(Pass)]);
    let ended =
        orq_orchestrator::run_design_loop_member(&store, "run-1", Some("b"), 1, &mut b).unwrap();

    assert!(
        matches!(ended, orq_orchestrator::DesignLoopOutcome::Passed { .. }),
        "{ended:?}"
    );
    assert_eq!(b.reviewed, [1, 2]);
    let events = store.events("run-1").unwrap();
    let of_b = events
        .iter()
        .filter(|e| e.kind == "design_review" && e.payload["member"] == "b")
        .count();
    assert_eq!(of_b, 2, "b's reviews are recorded as b's");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_members_design_folder_has_the_frozen_package_and_the_earlier_members_components_as_done() {
    let (_, root) = store("member-logs");
    let logs = root.join("logs");
    let design = logs.join("design");
    std::fs::create_dir_all(design.join("package")).unwrap();
    std::fs::create_dir_all(design.join("round-1")).unwrap();
    std::fs::write(design.join("manifest.json"), "{}").unwrap();
    std::fs::write(
        design.join("package/DESIGN.md"),
        "### H01 Hero\n### H02 Process\n",
    )
    .unwrap();
    std::fs::write(design.join("round-1/report.md"), "an earlier round").unwrap();
    let scope = orq_orchestrator::DesignScope {
        feature: "a".to_string(),
        package: "home".to_string(),
        components: Some(vec!["H01".to_string()]),
        done: Vec::new(),
    };
    std::fs::write(
        design.join("scope.json"),
        serde_json::to_vec(&scope).unwrap(),
    )
    .unwrap();

    let member_logs = orq_orchestrator::member_design_logs(
        &logs,
        "b",
        &["H02".to_string()],
        &["H01".to_string()],
    )
    .unwrap();

    let scope = orq_orchestrator::frozen_design_scope(&member_logs).expect("the member's scope");
    assert_eq!(scope.feature, "b");
    assert_eq!(scope.package, "home");
    assert_eq!(scope.components, Some(vec!["H02".to_string()]));
    assert_eq!(
        scope.done,
        ["H01"],
        "the components the members before it built are done"
    );
    let copied = member_logs.join("design");
    assert!(copied.join("manifest.json").is_file() && copied.join("package/DESIGN.md").is_file());
    assert!(
        !copied.join("round-1").exists(),
        "no round of another member is copied"
    );
    let _ = std::fs::remove_dir_all(root);
}
