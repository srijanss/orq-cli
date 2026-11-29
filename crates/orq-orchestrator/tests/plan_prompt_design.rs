//! A planning session drafting a frontend feature with a design package is told where the package is,
//! which of its files to read, and what the build brief must cover; any other draft's prompt has no
//! design part.

use orq_orchestrator::{plan_prompt, PlanIdea};

fn idea(design_package: Option<&str>) -> String {
    let idea = PlanIdea {
        title: "home",
        text: "The homepage.",
        notes: "",
        current: None,
        design_package,
    };
    plan_prompt("Write a draft.", &idea)
}

#[test]
fn a_package_adds_the_design_part_with_its_path_files_and_the_eight_asks_and_none_without() {
    let prompt = idea(Some("egift-home"));
    let start = prompt
        .find("<design-package>")
        .unwrap_or_else(|| panic!("no design part: {prompt}"));
    let end = prompt
        .find("</design-package>")
        .unwrap_or_else(|| panic!("the design part is not closed: {prompt}"));
    let part = &prompt[start..end];
    assert!(part.contains("designs/egift-home/"), "{part}");
    for file in ["README.md", "DESIGN.md", "UX.md", "RESPONSIVE.md"] {
        assert!(part.contains(file), "the part names {file}: {part}");
    }
    for ask in [
        "URL config",
        "never invent",
        "switch or flag",
        "branch to start from",
        "page order",
        "not to show",
        "reuse",
        "open",
        "never change them silently",
        "checkpoint",
        "behaviour only",
        "no CSS or layout tests",
        "accessibility",
        "put to the person",
    ] {
        assert!(part.contains(ask), "the part asks for {ask:?}: {part}");
    }
    for n in 1..=8 {
        assert!(
            part.contains(&format!("\n{n}. ")),
            "ask {n} is listed: {part}"
        );
    }
    assert!(
        part.contains("Design package: egift-home"),
        "the answer is told to keep the package line: {part}"
    );

    let plain = idea(None);
    assert!(
        !plain.contains("design-package") && !plain.contains("designs/"),
        "no design part without a package: {plain}"
    );
}
