use std::path::PathBuf;

use orq_features::{
    built_in_profiles, load_model_profiles, resolve_run_models, AgentProfile, AgentRole,
    ModelProfiles, ResolvedModel, RunModelsError, RunSelection, TddReviewerConfig,
};

const USER: &str = r#"
[models.opus]
harness = "claude"
model = "opus"

[models.sonnet]
harness = "claude"
model = "sonnet"
thinking = "high"

[models.gpt-6-astra]
harness = "pi"
model = "openai/gpt-6-astra"
thinking = "medium"

[models.kimi]
harness = "pi"
model = "kimi-k3"

[models.mystery]
harness = "bogus"
model = "m1"

[roles]
implementer = "opus"
reviewer = "gpt-6-astra"
"#;

fn profiles(tag: &str, text: &str) -> ModelProfiles {
    let dir: PathBuf = orq_test_support::process_temp_dir()
        .join(format!("orq-run-models-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), text).unwrap();
    load_model_profiles(&dir.join("config.toml"), &dir.join("absent.toml")).unwrap()
}

fn config(default: Option<(&str, &str)>, allowed: Option<&[&str]>) -> TddReviewerConfig {
    TddReviewerConfig {
        default_reviewer: default.map(|(harness, model)| AgentProfile {
            harness: harness.to_string(),
            model: model.to_string(),
        }),
        allowed_models: allowed.map(|models| models.iter().map(|m| m.to_string()).collect()),
    }
}

fn pick(implementer: Option<&str>, reviewer: Option<&str>) -> RunSelection<'static> {
    RunSelection {
        implementer: implementer.map(|s| Box::leak(s.to_string().into_boxed_str()) as &'static str),
        reviewer: reviewer.map(|s| Box::leak(s.to_string().into_boxed_str()) as &'static str),
    }
}

#[test]
fn the_implementer_comes_from_the_flag_then_the_roles_table_then_the_built_in() {
    let configured = profiles("impl", USER);
    let none = config(None, None);

    let by_role = resolve_run_models(&configured, &none, &pick(None, None)).unwrap();
    assert_eq!(
        (
            by_role.implementer.harness.as_str(),
            by_role.implementer.model.as_str()
        ),
        ("claude", "opus")
    );

    let by_flag = resolve_run_models(&configured, &none, &pick(Some("sonnet"), None)).unwrap();
    assert_eq!(by_flag.implementer.model, "sonnet");
    assert_eq!(by_flag.implementer.thinking.as_deref(), Some("high"));

    let bare = profiles("impl-bare", "");
    let built_in = resolve_run_models(&bare, &none, &pick(None, None)).unwrap();
    assert_eq!(built_in.implementer.harness, "claude");
    assert!(!built_in.implementer.model.is_empty());
}

#[test]
fn the_reviewer_comes_from_the_flag_then_tdd_config_then_roles_then_the_built_in() {
    let configured = profiles("rev", USER);

    let by_role = resolve_run_models(&configured, &config(None, None), &pick(None, None)).unwrap();
    assert_eq!(by_role.reviewer.model, "openai/gpt-6-astra");
    assert_eq!(by_role.reviewer.thinking.as_deref(), Some("medium"));

    // reviewers.default is used directly (harness + model), needing no profile, and beats [roles].
    let by_config = resolve_run_models(
        &configured,
        &config(Some(("pi", "deepseek-r2")), None),
        &pick(None, None),
    )
    .unwrap();
    assert_eq!(
        (
            by_config.reviewer.harness.as_str(),
            by_config.reviewer.model.as_str()
        ),
        ("pi", "deepseek-r2")
    );
    assert_eq!(by_config.reviewer.thinking, None);

    // The flag beats both.
    let by_flag = resolve_run_models(
        &configured,
        &config(Some(("pi", "deepseek-r2")), None),
        &pick(None, Some("kimi")),
    )
    .unwrap();
    assert_eq!(by_flag.reviewer.model, "kimi-k3");

    let bare = profiles("rev-bare", "");
    let built_in = resolve_run_models(&bare, &config(None, None), &pick(None, None)).unwrap();
    assert!(!built_in.reviewer.harness.is_empty() && !built_in.reviewer.model.is_empty());
}

#[test]
fn policy_errors_are_typed_for_unknown_names_unknown_implementer_harnesses_and_unlisted_reviewers()
{
    let configured = profiles("errors", USER);
    let none = config(None, None);

    assert!(matches!(
        resolve_run_models(&configured, &none, &pick(Some("nope"), None)),
        Err(RunModelsError::UnknownProfile { .. })
    ));
    assert!(matches!(
        resolve_run_models(&configured, &none, &pick(None, Some("nope"))),
        Err(RunModelsError::UnknownProfile { .. })
    ));
    assert!(matches!(
        resolve_run_models(&configured, &none, &pick(Some("mystery"), None)),
        Err(RunModelsError::ImplementerHarnessUnknown { ref harness, .. }) if harness == "bogus"
    ));

    // allowedModels overrides everything, whichever source chose the reviewer.
    let allowed = config(None, Some(&["openai/gpt-6-astra"]));
    assert!(resolve_run_models(&configured, &allowed, &pick(None, None)).is_ok());
    assert!(matches!(
        resolve_run_models(&configured, &allowed, &pick(None, Some("kimi"))),
        Err(RunModelsError::ReviewerNotAllowed { .. })
    ));
    let default_unlisted = config(Some(("pi", "deepseek-r2")), Some(&["openai/gpt-6-astra"]));
    assert!(matches!(
        resolve_run_models(&configured, &default_unlisted, &pick(None, None)),
        Err(RunModelsError::ReviewerNotAllowed { .. })
    ));
}

#[test]
fn agy_builds_and_reviews_by_a_files_profile_or_by_its_own_name_and_builds_only_with_googles_models(
) {
    let text = format!(
        "{USER}\n[models.team-agy]\nharness = \"agy\"\nmodel = \"Gemini Neon\"\nthinking = \"high\"\n\
         [models.\"agy/Taken/low\"]\nharness = \"pi\"\nmodel = \"kimi-k3\"\n"
    );
    let configured = profiles("agy", &text);
    let none = config(None, None);
    let agent = |harness: &str, model: &str, thinking: Option<&str>| ResolvedModel {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: thinking.map(str::to_string),
    };

    // A file's profile of the same name comes first.
    for (name, expected) in [
        ("team-agy", agent("agy", "Gemini Neon", Some("high"))),
        (
            "agy/Gemini Neon Flash/low",
            agent("agy", "Gemini Neon Flash", Some("low")),
        ),
        ("agy/Taken/low", agent("pi", "kimi-k3", None)),
    ] {
        let resolved = resolve_run_models(&configured, &none, &pick(None, Some(name))).unwrap();
        assert_eq!(resolved.reviewer, expected, "{name}");
        assert_eq!(
            configured.role_refusal(AgentRole::Reviewer, name),
            None,
            "{name}"
        );
    }

    for name in [
        "agy/Gemini Neon/huge",
        "agy//low",
        "agy/low",
        "agy/A\nB/low",
    ] {
        assert!(
            matches!(
                resolve_run_models(&configured, &none, &pick(None, Some(name))),
                Err(RunModelsError::UnknownProfile { .. })
            ),
            "{name:?}"
        );
        assert!(configured
            .role_refusal(AgentRole::Reviewer, name)
            .is_some_and(|reason| reason.contains("not defined")));
    }

    for name in ["team-agy", "agy/Gemini Neon/high"] {
        let resolved = resolve_run_models(&configured, &none, &pick(Some(name), None)).unwrap();
        assert_eq!(
            resolved.implementer,
            agent("agy", "Gemini Neon", Some("high")),
            "{name}"
        );
        assert_eq!(
            configured.role_refusal(AgentRole::Implementer, name),
            None,
            "{name}"
        );
    }
    // agy also lists Claude models: orq does not build with those on it.
    let claude = "agy/Claude Sonnet/high";
    let refused = resolve_run_models(&configured, &none, &pick(Some(claude), None))
        .unwrap_err()
        .to_string();
    let reason = configured
        .role_refusal(AgentRole::Implementer, claude)
        .expect("a reason");
    for said in [refused, reason] {
        assert!(said.contains("agy with Claude Sonnet"), "{said}");
    }
    assert_eq!(
        configured.role_refusal(AgentRole::Implementer, "sonnet"),
        None
    );

    // What the pickers list is what the names above resolve to.
    let listed = built_in_profiles("agy", &["Gemini Neon".to_string()]);
    let names: Vec<&str> = listed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "agy/Gemini Neon/low",
            "agy/Gemini Neon/medium",
            "agy/Gemini Neon/high"
        ]
    );
    for profile in &listed {
        assert_eq!(configured.find(&profile.name).as_ref(), Some(profile));
    }
    assert_eq!(built_in_profiles("pi", &["kimi-k3".to_string()]), []);
}

#[test]
fn a_plug_in_builds_and_never_reviews() {
    let text = format!(
        "{USER}\n[models.stand-in]\nharness = \"orq-stand-in\"\nmodel = \"large\"\nthinking = \"high\"\n"
    );
    let configured = profiles("plug-in", &text);
    let none = config(None, None);

    let resolved = resolve_run_models(&configured, &none, &pick(Some("stand-in"), None)).unwrap();
    assert_eq!(resolved.implementer.harness, "orq-stand-in");
    assert_eq!(
        configured.role_refusal(AgentRole::Implementer, "stand-in"),
        None
    );

    let refused = resolve_run_models(&configured, &none, &pick(None, Some("stand-in")))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("orq-stand-in"), "{refused}");
    assert!(configured
        .role_refusal(AgentRole::Reviewer, "stand-in")
        .is_some_and(|reason| reason.contains("orq-stand-in")));
}

#[test]
fn a_pi_profile_is_accepted_as_the_implementer_from_the_flag_and_from_the_roles_table() {
    let flagged = resolve_run_models(
        &profiles("pi-flag", USER),
        &config(None, None),
        &pick(Some("kimi"), None),
    )
    .unwrap();
    assert_eq!(
        (
            flagged.implementer.harness.as_str(),
            flagged.implementer.model.as_str()
        ),
        ("pi", "kimi-k3")
    );

    let roles = USER.replace("implementer = \"opus\"", "implementer = \"gpt-6-astra\"");
    let from_roles = resolve_run_models(
        &profiles("pi-role", &roles),
        &config(None, None),
        &pick(None, None),
    )
    .unwrap();
    assert_eq!(from_roles.implementer.harness, "pi");
    assert_eq!(from_roles.implementer.thinking.as_deref(), Some("medium"));
}

const MACHINE: &str = r#"
[models.opus]
harness = "claude"
model = "opus"

[implementer]
harness = "claude"
model = "sonnet"
effort = "high"

[reviewer]
harness = "pi"
model = "vendor/checker"
effort = "low"
"#;

#[test]
fn the_machine_defaults_come_after_roles_and_tdd_config_and_before_the_built_in() {
    let resolved = |text: &str, tag: &str, reviewers: &TddReviewerConfig| {
        resolve_run_models(&profiles(tag, text), reviewers, &RunSelection::default()).unwrap()
    };
    let plain = resolved(MACHINE, "machine-plain", &config(None, None));
    assert_eq!(
        (
            plain.implementer.harness.as_str(),
            plain.implementer.model.as_str(),
            plain.implementer.thinking.as_deref()
        ),
        ("claude", "sonnet", Some("high"))
    );
    assert_eq!(
        (
            plain.reviewer.harness.as_str(),
            plain.reviewer.model.as_str(),
            plain.reviewer.thinking.as_deref()
        ),
        ("pi", "vendor/checker", Some("low"))
    );

    let with_roles = format!("{MACHINE}\n[roles]\nimplementer = \"opus\"\nreviewer = \"opus\"\n");
    let roles = resolved(&with_roles, "machine-roles", &config(None, None));
    assert_eq!(
        roles.implementer.model, "opus",
        "[roles] wins over the machine default"
    );
    assert_eq!(
        roles.reviewer.model, "opus",
        "[roles] wins over the machine default"
    );

    let tdd = resolved(
        MACHINE,
        "machine-tdd",
        &config(Some(("pi", "kimi-k3")), None),
    );
    assert_eq!(
        tdd.reviewer.model, "kimi-k3",
        ".tdd-config.json wins over the machine default"
    );

    // Settings written before the rename keep the model under `profile`.
    let legacy = resolved(
        "[implementer]\nharness = \"claude\"\nprofile = \"haiku\"\n",
        "machine-legacy",
        &config(None, None),
    );
    assert_eq!(legacy.implementer.model, "haiku");
    assert_eq!(legacy.implementer.thinking, None);
}

#[test]
fn a_half_filled_machine_default_is_an_error_only_for_a_run_that_falls_back_to_it() {
    let loaded = profiles(
        "machine-half",
        "[models.kimi]\nharness = \"pi\"\nmodel = \"kimi-k3\"\n\n[reviewer]\nharness = \"pi\"\n",
    );
    let error =
        resolve_run_models(&loaded, &config(None, None), &RunSelection::default()).unwrap_err();
    assert!(
        error.to_string().contains("reviewer model is missing"),
        "{error}"
    );

    let chosen = RunSelection {
        implementer: None,
        reviewer: Some("kimi"),
    };
    let resolved = resolve_run_models(&loaded, &config(None, None), &chosen).unwrap();
    assert_eq!(
        resolved.reviewer.model, "kimi-k3",
        "a run that names its reviewer never reads the table"
    );
}

#[test]
fn a_project_s_own_agents_come_after_the_flags_and_before_every_configured_source() {
    use orq_features::{resolve_project_run_models, ProjectAgents, ResolvedModel};
    let model = |harness: &str, model: &str, thinking: Option<&str>| ResolvedModel {
        harness: harness.into(),
        model: model.into(),
        thinking: thinking.map(str::to_string),
    };
    let project = ProjectAgents {
        implementer: Some(model("claude", "haiku", Some("low"))),
        reviewer: Some(model("pi", "vendor/project", Some("high"))),
    };
    let configured = profiles("project-agents", &format!("{USER}\n[implementer]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[reviewer]\nharness = \"pi\"\nmodel = \"vendor/checker\"\n"));
    let tdd = config(Some(("pi", "kimi-k3")), None);

    let resolved =
        resolve_project_run_models(&configured, &tdd, &RunSelection::default(), &project).unwrap();
    assert_eq!(
        resolved.implementer,
        model("claude", "haiku", Some("low")),
        "before [roles] and the machine default"
    );
    assert_eq!(
        resolved.reviewer,
        model("pi", "vendor/project", Some("high")),
        "before .tdd-config.json, [roles] and the machine default"
    );

    let flagged = resolve_project_run_models(
        &configured,
        &tdd,
        &pick(Some("sonnet"), Some("kimi")),
        &project,
    )
    .unwrap();
    assert_eq!(
        (
            flagged.implementer.model.as_str(),
            flagged.reviewer.model.as_str()
        ),
        ("sonnet", "kimi-k3"),
        "a flag still wins"
    );

    let unset = ProjectAgents {
        implementer: None,
        reviewer: None,
    };
    let fallback =
        resolve_project_run_models(&configured, &tdd, &RunSelection::default(), &unset).unwrap();
    assert_eq!(
        (
            fallback.implementer.model.as_str(),
            fallback.reviewer.model.as_str()
        ),
        ("opus", "kimi-k3"),
        "an unset role falls back"
    );

    let allowed = config(None, Some(&["kimi-k3"]));
    assert!(matches!(
        resolve_project_run_models(&configured, &allowed, &RunSelection::default(), &project),
        Err(RunModelsError::ReviewerNotAllowed { model, .. }) if model == "vendor/project"
    ));
    let bogus = ProjectAgents {
        implementer: Some(model("bogus", "m1", None)),
        reviewer: None,
    };
    assert!(matches!(
        resolve_project_run_models(&configured, &tdd, &RunSelection::default(), &bogus),
        Err(RunModelsError::ImplementerHarnessUnknown { .. })
    ));
}

#[test]
fn advice_and_the_second_look_come_from_the_first_agent_of_the_run_that_can_give_them() {
    let agent = |name: &str| ResolvedModel {
        harness: name.split(' ').next().unwrap().into(),
        model: name.into(),
        thinking: None,
    };
    let (claude, pi, agy) = (Some("claude project"), Some("pi reviewer"), "agy run");
    // The run's implementer, the project's own, the run's reviewer, and who is asked.
    let cases = [
        ("claude run", Some("pi project"), pi, "claude run"),
        ("pi run", claude, pi, "pi run"),
        (agy, claude, pi, "claude project"),
        (agy, Some("agy project"), pi, "pi reviewer"),
        (agy, None, pi, "pi reviewer"),
        // Nobody can: the implementer, whose refusal is the reason shown.
        (agy, Some("agy project"), Some("agy reviewer"), agy),
        (agy, None, None, agy),
    ];
    for (implementer, project, reviewer, asked) in cases {
        let given = orq_features::agent_for_advice(
            &agent(implementer),
            || project.map(agent),
            reviewer.map(agent).as_ref(),
        );
        assert_eq!(
            given,
            agent(asked),
            "{implementer}, {project:?}, {reviewer:?}"
        );
    }
}

#[test]
fn a_role_s_fallback_is_what_a_run_without_a_project_choice_uses_and_names_where_it_comes_from() {
    use orq_features::{role_fallback, AgentRole, FallbackSource};
    let fallback = |text: &str, tag: &str, reviewers: &TddReviewerConfig, role| {
        let (model, source) = role_fallback(&profiles(tag, text), reviewers, role).unwrap();
        (model.harness, model.model, model.thinking, source)
    };
    let s = |text: &str| text.to_string();

    assert_eq!(
        fallback(
            MACHINE,
            "fallback-machine",
            &config(None, None),
            AgentRole::Implementer
        ),
        (
            s("claude"),
            s("sonnet"),
            Some(s("high")),
            FallbackSource::MachineDefault
        )
    );
    assert_eq!(
        fallback(
            USER,
            "fallback-roles",
            &config(None, None),
            AgentRole::Reviewer
        ),
        (
            s("pi"),
            s("openai/gpt-6-astra"),
            Some(s("medium")),
            FallbackSource::Roles
        )
    );
    assert_eq!(
        fallback(
            USER,
            "fallback-tdd",
            &config(Some(("pi", "kimi-k3")), None),
            AgentRole::Reviewer
        ),
        (s("pi"), s("kimi-k3"), None, FallbackSource::TddConfig)
    );
    assert_eq!(
        fallback(
            "",
            "fallback-built-in",
            &config(None, None),
            AgentRole::Implementer
        ),
        (s("claude"), s("opus"), None, FallbackSource::BuiltIn)
    );
    assert_eq!(
        [
            FallbackSource::TddConfig,
            FallbackSource::Roles,
            FallbackSource::MachineDefault,
            FallbackSource::BuiltIn
        ]
        .map(FallbackSource::as_str),
        ["tdd_config", "roles", "machine_default", "built_in"]
    );
}
