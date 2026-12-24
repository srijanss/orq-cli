//! The deterministic review report (schema v1): what changed, the commit it
//! was pinned to, what the tests did and what the review skill reported.
//! Evidence that is missing is stated as missing; the builder never invents a
//! finding, a round or a test result.

use std::io::ErrorKind;
use std::path::Path;

use serde_json::{json, Value};

use crate::review_input::{optional_text, InputError, ReviewInput};

pub const REPORT_SCHEMA_VERSION: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStatus {
    Passed,
    Failed,
    NotRun,
    Unknown,
}

impl TestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TestStatus::Passed => "passed",
            TestStatus::Failed => "failed",
            TestStatus::NotRun => "not_run",
            TestStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCommand {
    pub command: String,
    pub exit_code: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestEvidence {
    pub status: TestStatus,
    pub commands: Vec<TestCommand>,
    /// The commit the commands ran against; `None` when the file names none.
    pub head_sha: Option<String>,
}

/// Reads the run's exported `tests.json`. The status comes from the recorded
/// exit codes alone; prose is never read as a result.
pub fn load_test_evidence(path: &Path) -> Result<TestEvidence, InputError> {
    let text = std::fs::read_to_string(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound => InputError::Missing,
        _ => InputError::Inaccessible(err.to_string()),
    })?;
    let value: Value =
        serde_json::from_str(&text).map_err(|err| InputError::Malformed(err.to_string()))?;
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(InputError::Malformed(
            "unsupported or missing schema_version".to_string(),
        ));
    }
    let list = value
        .get("commands")
        .and_then(Value::as_array)
        .ok_or_else(|| InputError::Malformed("commands is not a list".to_string()))?;
    let mut commands = Vec::new();
    for entry in list {
        let command = entry
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| InputError::Malformed("command is not text".to_string()))?;
        commands.push(TestCommand {
            command: command.to_string(),
            exit_code: entry.get("exit_code").and_then(Value::as_i64),
        });
    }
    let status = if commands.is_empty() {
        TestStatus::NotRun
    } else if commands
        .iter()
        .any(|c| c.exit_code.is_some_and(|code| code != 0))
    {
        TestStatus::Failed
    } else if commands.iter().all(|c| c.exit_code == Some(0)) {
        TestStatus::Passed
    } else {
        TestStatus::Unknown
    };
    Ok(TestEvidence {
        status,
        commands,
        head_sha: optional_text(&value, "head_sha")?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFile {
    pub path: String,
    pub old_path: Option<String>,
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}

pub struct ReportInputs {
    pub run_id: String,
    pub project_id: String,
    pub feature_id: String,
    pub base_sha: String,
    pub head_sha: String,
    pub files: Vec<ReportFile>,
    pub tests: Result<TestEvidence, InputError>,
    pub review: Result<ReviewInput, InputError>,
    pub generated_at: String,
}

fn why(error: &InputError) -> String {
    match error {
        InputError::Missing => "not provided".to_string(),
        InputError::Inaccessible(detail) => format!("could not be read: {detail}"),
        InputError::Malformed(detail) => format!("malformed: {detail}"),
        InputError::Stale(detail) => detail.clone(),
    }
}

/// Builds the report. It is `current` only when both test and review
/// evidence were available; otherwise it is `incomplete`, with each gap named.
pub fn build_report(inputs: &ReportInputs) -> Value {
    let mut gaps = Vec::new();
    // Evidence is only current for the commit it names: another commit's is
    // stale (not shown), and evidence naming no commit cannot be verified.
    let stale = |head: &Option<String>, what: &str| match head {
        Some(named) if named != &inputs.head_sha => Some(InputError::Stale(format!(
            "{what} belongs to commit {named}, not {}",
            inputs.head_sha
        ))),
        _ => None,
    };
    let tests_in = match &inputs.tests {
        Ok(evidence) => stale(&evidence.head_sha, "test evidence").map_or(Ok(evidence), Err),
        Err(error) => Err(error.clone()),
    };
    let (tests, tests_known) = match &tests_in {
        Ok(evidence) => {
            if evidence.head_sha.is_none() {
                gaps.push("test evidence is not bound to a commit".to_string());
            }
            (
                json!({
                    "status": evidence.status.as_str(),
                    "commands": evidence.commands.iter().map(|c| json!({"command": c.command, "exit_code": c.exit_code})).collect::<Vec<_>>(),
                }),
                matches!(evidence.status, TestStatus::Passed | TestStatus::Failed),
            )
        }
        Err(error) => {
            gaps.push(match error {
                InputError::Stale(_) => why(error),
                _ => format!("test evidence {}", why(error)),
            });
            (
                json!({"status": "unknown", "commands": [], "reason": why(error)}),
                false,
            )
        }
    };
    if tests_in.is_ok() && !tests_known {
        gaps.push("test evidence does not show a result".to_string());
    }
    let review_in = match &inputs.review {
        Ok(input) => stale(&input.head_sha, "review details").map_or(Ok(input), Err),
        Err(error) => Err(error.clone()),
    };
    let review = match &review_in {
        Ok(input) => {
            if input.head_sha.is_none() {
                gaps.push("review details are not bound to a commit".to_string());
            }
            json!({"status": "available", "rounds_observed": input.rounds_observed, "outcome": input.outcome})
        }
        Err(error) => {
            gaps.push(match error {
                InputError::Stale(_) => why(error),
                _ => format!("review details {}", why(error)),
            });
            json!({"status": "unavailable", "reason": why(error), "rounds_observed": null, "outcome": null})
        }
    };
    let sum =
        |pick: fn(&ReportFile) -> Option<u64>| inputs.files.iter().filter_map(pick).sum::<u64>();
    let files: Vec<Value> = inputs
        .files
        .iter()
        .map(|f| json!({"path": f.path, "old_path": f.old_path, "added": f.added, "deleted": f.deleted, "binary": f.added.is_none() && f.deleted.is_none()}))
        .collect();
    json!({
        "schema_version": REPORT_SCHEMA_VERSION,
        "report_id": format!("{}-{}", inputs.run_id, inputs.head_sha.get(..12).unwrap_or(&inputs.head_sha)),
        "run_id": inputs.run_id,
        "project_id": inputs.project_id,
        "feature_id": inputs.feature_id,
        "base_sha": inputs.base_sha,
        "head_sha": inputs.head_sha,
        "status": if gaps.is_empty() { "current" } else { "incomplete" },
        "generator": {"name": "orq", "version": env!("CARGO_PKG_VERSION"), "method": "deterministic"},
        "generated_at": inputs.generated_at,
        "summary": {
            "files_changed": inputs.files.len(),
            "added": sum(|f| f.added),
            "deleted": sum(|f| f.deleted),
            "binary_files": inputs.files.iter().filter(|f| f.added.is_none() && f.deleted.is_none()).count(),
        },
        "files": files,
        "tests": tests,
        "review": review,
        "risks": [],
        "gaps": gaps,
    })
}

/// A readable rendering of [`build_report`]'s output. Pure: the same report
/// always renders the same text.
/// One area a delivery review judges, with the severity every finding in it carries.
pub struct DeliveryReviewArea {
    pub id: &'static str,
    pub title: &'static str,
    pub checks: &'static str,
    pub severity: &'static str,
}

const fn area(
    id: &'static str,
    title: &'static str,
    checks: &'static str,
    severity: &'static str,
) -> DeliveryReviewArea {
    DeliveryReviewArea {
        id,
        title,
        checks,
        severity,
    }
}

/// The areas of a delivery review, in the order the reviewer is asked about them.
pub const DELIVERY_REVIEW_AREAS: [DeliveryReviewArea; 13] = [
    area(
        "specification_compliance",
        "Specification compliance",
        "Implementation matches agreed requirements",
        "critical",
    ),
    area(
        "architecture",
        "Architecture",
        "Architectural boundaries and design decisions",
        "high",
    ),
    area(
        "functional_correctness",
        "Functional correctness",
        "Bugs, logic errors and edge cases",
        "critical",
    ),
    area(
        "security",
        "Security",
        "Vulnerabilities, credentials and permissions",
        "critical",
    ),
    area(
        "testing",
        "Testing",
        "Test quality, coverage and acceptance criteria",
        "high",
    ),
    area(
        "regression",
        "Regression",
        "Existing functionality is preserved",
        "critical",
    ),
    area(
        "maintainability",
        "Maintainability",
        "Readability, modularity and duplication",
        "medium",
    ),
    area(
        "complexity",
        "Complexity",
        "Overengineering and unnecessary abstractions",
        "medium",
    ),
    area(
        "performance",
        "Performance",
        "Resource consumption and inefficient operations",
        "medium",
    ),
    area(
        "dependencies",
        "Dependencies",
        "Unnecessary or risky dependencies",
        "high",
    ),
    area(
        "reliability",
        "Reliability",
        "Error handling and recovery",
        "high",
    ),
    area(
        "deployment",
        "Deployment",
        "Configuration and deployment compatibility",
        "high",
    ),
    area(
        "mr_hygiene",
        "MR hygiene",
        "Unrelated changes and generated files",
        "medium",
    ),
];

/// The JSON object in a reviewer's answer: the whole answer, a fenced block, or the text between its
/// first `{` and its last `}`.
pub fn answer_object(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    let fenced = trimmed.split("```").nth(1).map(|block| {
        block
            .strip_prefix("json")
            .unwrap_or(block)
            .trim()
            .to_string()
    });
    let braced = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if start < end => Some(trimmed[start..=end].to_string()),
        _ => None,
    };
    [Some(trimmed.to_string()), fenced, braced]
        .into_iter()
        .flatten()
        .find_map(|candidate| {
            serde_json::from_str::<Value>(&candidate)
                .ok()
                .filter(Value::is_object)
        })
}

fn non_empty(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A delivery reviewer's answer checked against the schema, as stored: every area with its verdict
/// (and what it checked, in an answer that describes each area); the findings, each with a place, a
/// reason and its area's severity; at most five places to look; and the verdict, `hold` whenever a
/// Critical finding stands, else `check findings` when any finding does, else `ready`. An answer
/// outside the schema (a finding with no file, line, problem or failure scenario included), or one
/// whose verdict or flagged areas its findings do not bear out, is an error saying what is wrong.
///
/// An answer in the recommended form (a `recommendation`, or an `action` on a finding) instead keeps
/// each finding's own severity, its action and why, the summary and the recommendation (see
/// [`recommended_review`]); every finding then needs an action, and the verdict follows the recommendation.
/// It also keeps where the problem comes from, when that is said: one that was already there is not "fix now".
/// A finding's plain sentence and what it puts at risk are kept when the answer gives them.
pub fn parse_delivery_review(text: &str) -> Result<Value, String> {
    let answer = answer_object(text).ok_or("the answer holds no JSON object")?;
    let listed = answer.get("ok").is_some() || answer.get("not_applicable").is_some();
    let areas = match answer["areas"].as_array() {
        Some(given) if !listed => described_areas(given)?,
        _ => listed_areas(&answer)?,
    };
    let mut findings = Vec::new();
    let given_findings = answer["findings"]
        .as_array()
        .ok_or("the answer has no \"findings\" list")?;
    // An answer with a recommendation, or with an action on a finding, is in the recommended form.
    let recommended = answer.get("recommendation").is_some()
        || given_findings.iter().any(|f| f.get("action").is_some());
    for finding in given_findings {
        if !finding.is_object() {
            return Err(format!("a finding is {finding}, not an object"));
        }
        let Some(area) = DELIVERY_REVIEW_AREAS
            .iter()
            .find(|a| finding["area"] == a.id)
        else {
            return Err(format!(
                "a finding names the area {:?}, which is not one of the review's areas",
                finding["area"]
            ));
        };
        let required = |field: &str, value: Option<Value>| {
            value.ok_or_else(|| {
                format!(
                    "a finding in the area {} has no usable {field} (it is {}): every finding needs \
                     a file, a line from 1, a problem and a failure_scenario",
                    area.id, finding[field]
                )
            })
        };
        let file = required("file", non_empty(&finding["file"]).map(Value::String))?;
        let line = required(
            "line",
            finding["line"]
                .as_u64()
                .filter(|line| *line > 0)
                .map(Value::from),
        )?;
        let problem = required("problem", non_empty(&finding["problem"]).map(Value::String))?;
        let scenario = required(
            "failure_scenario",
            non_empty(&finding["failure_scenario"]).map(Value::String),
        )?;
        let mut kept = json!({
            "area": area.id,
            "severity": area.severity,
            "file": file,
            "line": line,
            "problem": problem,
            "failure_scenario": scenario,
            "check": non_empty(&finding["check"]).unwrap_or_default(),
        });
        if recommended {
            // The reviewer's own judgement of the finding, the area's severity only a guide.
            if let Some(severity) = finding["severity"]
                .as_str()
                .filter(|s| FINDING_SEVERITIES.contains(s))
            {
                kept["severity"] = json!(severity);
            }
            let action = finding["action"]
                .as_str()
                .filter(|a| FINDING_ACTIONS.contains(a))
                .ok_or_else(|| {
                    format!(
                        "a finding in the area {} has the action {}, not one of {}",
                        area.id,
                        finding["action"],
                        FINDING_ACTIONS.join(", ")
                    )
                })?;
            // An unknown origin says nothing: the finding stands as one the run caused.
            let origin = finding["origin"]
                .as_str()
                .filter(|o| FINDING_ORIGINS.contains(o));
            if let Some(origin) = origin {
                kept["origin"] = json!(origin);
            }
            let serious = kept["severity"] == "critical" || kept["severity"] == "high";
            let action = match (origin, action) {
                (Some(ALREADY_THERE), "fix now") if serious => "new feature",
                (Some(ALREADY_THERE), "fix now") => "optional",
                _ => action,
            };
            kept["action"] = json!(action);
            kept["why"] = json!(non_empty(&finding["why"]).unwrap_or_default());
        }
        if let Some(plain) = non_empty(&finding["plain"]) {
            kept["plain"] = json!(plain);
        }
        // Only "none" says there is no risk: one left out or not known is still one. A review
        // with no risk at all is then one stored before findings named it.
        let risk = non_empty(&finding["risk"]).filter(|r| FINDING_RISKS.contains(&r.as_str()));
        kept["risk"] = json!(risk.unwrap_or_else(|| "other".to_string()));
        findings.push(kept);
    }
    let where_to_look: Vec<Value> = answer["where_to_look"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|place| {
            Some(json!({
                "file": non_empty(&place["file"])?,
                "line": place["line"].as_u64()?,
                "why": non_empty(&place["why"])?,
            }))
        })
        .take(5)
        .collect();
    if recommended {
        return recommended_review(&answer, areas, findings, where_to_look);
    }
    let given_verdict = answer["verdict"].as_str().unwrap_or_default();
    if !["ready", "check findings", "hold"].contains(&given_verdict) {
        return Err(format!(
            "the verdict is {:?}, not ready, check findings or hold",
            answer["verdict"]
        ));
    }
    let verdict = if findings.iter().any(|f| f["severity"] == "critical") {
        "hold"
    } else if !findings.is_empty() {
        "check findings"
    } else {
        "ready"
    };
    // The verdict comes from the findings, so it is never laxer than they give. An answer claiming
    // more than its findings bear out is kept (the reviewer's own verdict is stored beside), but
    // refused when it has no findings at all: it may have lost them.
    let flagged_critical = areas
        .iter()
        .any(|a| a["verdict"] == "findings" && a["severity"] == "critical")
        .then_some("hold");
    let flagged = areas
        .iter()
        .any(|a| a["verdict"] == "findings")
        .then_some("check findings");
    if findings.is_empty() {
        if let Some(said) = [Some(given_verdict), flagged_critical, flagged]
            .into_iter()
            .flatten()
            .find(|said| verdict_rank(said) > verdict_rank(verdict))
        {
            return Err(format!(
                "the answer says {said}, but it has no finding with a file, a line and a reason to show for it"
            ));
        }
    }
    let mut review = json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": where_to_look,
        "verdict": verdict,
    });
    if verdict_rank(given_verdict) > verdict_rank(verdict) {
        review["reviewer_verdict"] = json!(given_verdict);
    }
    Ok(review)
}

/// The areas of an answer that describes each of them, with its verdict and what was checked.
fn described_areas(given: &[Value]) -> Result<Vec<Value>, String> {
    let mut areas = Vec::new();
    for area in &DELIVERY_REVIEW_AREAS {
        let judged = given
            .iter()
            .find(|a| a["area"] == area.id)
            .ok_or_else(|| format!("the area {} is not judged", area.id))?;
        let verdict = judged["verdict"].as_str().unwrap_or_default();
        if !["ok", "findings", "not applicable"].contains(&verdict) {
            return Err(format!(
                "the area {} has the verdict {:?}, not ok, findings or not applicable",
                area.id, judged["verdict"]
            ));
        }
        let checked = non_empty(&judged["checked"])
            .ok_or_else(|| format!("the area {} does not say what it checked", area.id))?;
        areas.push(json!({
            "area": area.id,
            "title": area.title,
            "severity": area.severity,
            "verdict": verdict,
            "checked": checked,
        }));
    }
    Ok(areas)
}

/// The areas of an answer that gives details only for findings: each has a finding, or is named in
/// exactly one of the lists `ok` and `not_applicable`. They carry no `checked` text.
fn listed_areas(answer: &Value) -> Result<Vec<Value>, String> {
    let named = |list: &str| -> Result<Vec<&'static str>, String> {
        let given = answer[list]
            .as_array()
            .ok_or_else(|| format!("the answer has no \"{list}\" list of areas"))?;
        given
            .iter()
            .map(|name| {
                DELIVERY_REVIEW_AREAS
                    .iter()
                    .find(|a| *name == a.id)
                    .map(|a| a.id)
                    .ok_or_else(|| {
                        format!(
                            "\"{list}\" names the area {name}, which is not one of the review's areas"
                        )
                    })
            })
            .collect()
    };
    let (ok, not_applicable) = (named("ok")?, named("not_applicable")?);
    let findings = answer["findings"].as_array().map_or(&[][..], Vec::as_slice);
    DELIVERY_REVIEW_AREAS
        .iter()
        .map(|area| {
            let places = [
                ("findings", findings.iter().any(|f| f["area"] == area.id)),
                ("ok", ok.contains(&area.id)),
                ("not applicable", not_applicable.contains(&area.id)),
            ];
            let mut verdicts = places.iter().filter(|(_, there)| *there).map(|(v, _)| *v);
            let verdict = verdicts.next().ok_or_else(|| {
                format!(
                    "the area {} has no finding and is not in \"ok\" or \"not_applicable\"",
                    area.id
                )
            })?;
            if let Some(other) = verdicts.next() {
                return Err(format!(
                    "the area {} is given as both {verdict} and {other}",
                    area.id
                ));
            }
            Ok(json!({
                "area": area.id,
                "title": area.title,
                "severity": area.severity,
                "verdict": verdict,
            }))
        })
        .collect()
}

/// What a reviewer may say to do about a finding, most urgent first.
pub const FINDING_ACTIONS: [&str; 4] = ["fix now", "new feature", "optional", "no action"];
/// The origin of a problem the run neither caused nor made worse: it is never "fix now".
const ALREADY_THERE: &str = "already there";
/// Where a reviewer may say a finding's problem comes from.
pub const FINDING_ORIGINS: [&str; 4] = ["this run", "made worse", ALREADY_THERE, "cannot tell"];
/// What a finding may put at risk, so that it is never folded away.
const FINDING_RISKS: [&str; 5] = ["data", "secret", "access", "money", "none"];
/// The severities a reviewer may judge a finding.
pub const FINDING_SEVERITIES: [&str; 4] = ["critical", "high", "medium", "low"];
/// What a reviewer may recommend for the whole delivery.
pub const RECOMMENDATIONS: [&str; 3] = ["keep", "keep, fix later", "fix now"];

/// The review of an answer in the recommended form: its summary and recommendation (with why) beside the
/// areas, findings and places, and the verdict old readers know, derived from the recommendation. The
/// recommendation follows the strictest finding action: "fix now" when a finding is "fix now", "keep, fix
/// later" when the worst is "new feature", else "keep". A reviewer that said otherwise has its own word
/// kept beside as `reviewer_recommendation`.
fn recommended_review(
    answer: &Value,
    areas: Vec<Value>,
    findings: Vec<Value>,
    where_to_look: Vec<Value>,
) -> Result<Value, String> {
    let given = match answer.get("recommendation") {
        None | Some(Value::Null) => None,
        Some(said) => Some(
            said.as_str()
                .filter(|r| RECOMMENDATIONS.contains(r))
                .ok_or_else(|| {
                    format!("the recommendation is {said}, not keep, keep, fix later or fix now")
                })?,
        ),
    };
    // An answer saying there is something to act on, by a flagged area or its recommendation, with no
    // finding to show for it may have lost its findings, and is refused rather than read as "keep".
    if findings.is_empty() {
        let flagged = areas.iter().find(|a| a["verdict"] == "findings");
        if let Some(area) = flagged {
            return Err(format!(
                "the area {} has findings, but the answer has no finding with a file, a line and a reason to show for it",
                area["area"]
            ));
        }
        if let Some(said) = given.filter(|said| *said != "keep") {
            return Err(format!(
                "the answer recommends {said}, but it has no finding with a file, a line and a reason to show for it"
            ));
        }
    }
    let has = |action: &str| findings.iter().any(|f| f["action"] == action);
    let recommendation = if has("fix now") {
        "fix now"
    } else if has("new feature") {
        "keep, fix later"
    } else {
        "keep"
    };
    let mut review = json!({
        "summary": non_empty(&answer["summary"]).unwrap_or_default(),
        "recommendation": recommendation,
        "recommendation_reason": non_empty(&answer["recommendation_reason"]).unwrap_or_default(),
        "areas": areas,
        "findings": findings,
        "where_to_look": where_to_look,
        "verdict": recommended_verdict(recommendation),
    });
    if let Some(said) = given.filter(|said| *said != recommendation) {
        review["reviewer_recommendation"] = json!(said);
    }
    Ok(review)
}

/// The verdict a recommendation reads as for readers that know only verdicts.
fn recommended_verdict(recommendation: &str) -> &'static str {
    match recommendation {
        "fix now" => "hold",
        "keep, fix later" => "check findings",
        _ => "ready",
    }
}

fn verdict_rank(verdict: &str) -> u8 {
    match verdict {
        "hold" => 2,
        "check findings" => 1,
        _ => 0,
    }
}

/// Keep a run's delivery review (as stored with the run) in its review report, and with the report's
/// review rounds as one marked `"delivery": true`.
pub fn attach_delivery_review(report: &mut Value, delivery: &Value) {
    let review = &delivery["review"];
    let findings = review["findings"].as_array().map_or(0, Vec::len);
    let text = match delivery_review_unavailable(delivery) {
        Some(note) => note,
        None => format!(
            "Delivery review: {}, {findings} finding{}",
            review["verdict"].as_str().unwrap_or("unknown"),
            if findings == 1 { "" } else { "s" }
        ),
    };
    report["delivery_review"] = delivery.clone();
    let round = json!({"delivery": true, "text": text});
    match report["rounds"].as_array_mut() {
        Some(rounds) => rounds.push(round),
        None => report["rounds"] = json!([round]),
    }
}

/// Paths, commands and ids come from repositories and test output: control characters are shown
/// escaped so they can neither drive the terminal nor start new report lines. The structured report
/// keeps the originals.
fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("-")
        .chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect::<String>()
}

/// "delivery review unavailable: <reason>" for a delivery review that could not be had.
pub fn delivery_review_unavailable(delivery: &Value) -> Option<String> {
    (delivery["status"] == "unavailable").then(|| {
        format!(
            "delivery review unavailable: {}",
            delivery["reason"]
                .as_str()
                .unwrap_or("no reason was recorded")
        )
    })
}

/// The areas of `review` without a finding, as a line naming the ok ones and a line naming those
/// that do not apply. `None` for a review stored with what was checked in each area, which its
/// readers show area by area.
pub fn clean_area_lines(review: &Value) -> Option<Vec<String>> {
    let areas = review["areas"].as_array()?;
    if areas.iter().any(|a| a["checked"].is_string()) {
        return None;
    }
    let line = |(verdict, label): (&str, &str)| {
        let titles: Vec<String> = areas
            .iter()
            .filter(|a| a["verdict"] == verdict)
            .map(|a| text(&a["title"]))
            .collect();
        (!titles.is_empty()).then(|| format!("{label}: {}", titles.join(", ")))
    };
    let lists = [("ok", "OK"), ("not applicable", "Not applicable")];
    Some(lists.into_iter().filter_map(line).collect())
}

fn render_delivery_review(md: &mut String, delivery: &Value) {
    let review = &delivery["review"];
    md.push_str("\n## Delivery review\n\n");
    if let Some(note) = delivery_review_unavailable(delivery) {
        md.push_str(&format!("{}\n", text(&Value::String(note))));
        return;
    }
    md.push_str(&format!("Verdict: {}\n", text(&review["verdict"])));
    let findings = review["findings"].as_array().cloned().unwrap_or_default();
    if !findings.is_empty() {
        md.push_str("\nFindings:\n");
        for f in findings {
            md.push_str(&format!(
                "- [{}] {} {}:{}: {} (scenario: {}; check: {})\n",
                text(&f["severity"]),
                text(&f["area"]),
                text(&f["file"]),
                f["line"],
                text(&f["problem"]),
                text(&f["failure_scenario"]),
                text(&f["check"])
            ));
        }
    }
    let clean = clean_area_lines(review);
    for line in clean.iter().flatten() {
        md.push_str(&format!("\n{line}\n"));
    }
    let places = review["where_to_look"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !places.is_empty() {
        md.push_str("\nWhere to look:\n");
        for p in places {
            md.push_str(&format!(
                "- {}:{}: {}\n",
                text(&p["file"]),
                p["line"],
                text(&p["why"])
            ));
        }
    }
    if clean.is_some() {
        return;
    }
    md.push_str("\nAreas:\n");
    for a in review["areas"].as_array().cloned().unwrap_or_default() {
        md.push_str(&format!(
            "- {}: {} - {}\n",
            text(&a["title"]),
            text(&a["verdict"]),
            text(&a["checked"])
        ));
    }
}

pub fn render_markdown(report: &Value) -> String {
    let mut md = String::new();
    md.push_str(&format!(
        "# Review report {}\n\n",
        text(&report["report_id"])
    ));
    md.push_str(&format!("- State: {}\n", text(&report["status"])));
    md.push_str(&format!(
        "- Run: {} ({} / {})\n",
        text(&report["run_id"]),
        text(&report["project_id"]),
        text(&report["feature_id"])
    ));
    md.push_str(&format!(
        "- Reviewed commit: {}\n- Base: {}\n",
        text(&report["head_sha"]),
        text(&report["base_sha"])
    ));
    md.push_str(&format!(
        "- Generated: {}\n\n",
        text(&report["generated_at"])
    ));
    let summary = &report["summary"];
    md.push_str(&format!(
        "## Files\n\n{} changed, +{} -{}, {} binary\n\n",
        summary["files_changed"], summary["added"], summary["deleted"], summary["binary_files"]
    ));
    for file in report["files"].as_array().into_iter().flatten() {
        let counts = if file["binary"] == true {
            "binary".to_string()
        } else {
            format!("+{} -{}", file["added"], file["deleted"])
        };
        match file["old_path"].as_str() {
            Some(_) => md.push_str(&format!(
                "- {} (renamed from {}) {counts}\n",
                text(&file["path"]),
                text(&file["old_path"])
            )),
            None => md.push_str(&format!("- {} {counts}\n", text(&file["path"]))),
        }
    }
    md.push_str(&format!(
        "\n## Tests\n\nStatus: {}\n",
        text(&report["tests"]["status"])
    ));
    for command in report["tests"]["commands"].as_array().into_iter().flatten() {
        md.push_str(&format!(
            "- `{}` exit {}\n",
            text(&command["command"]),
            command["exit_code"]
        ));
    }
    md.push_str(&format!(
        "\n## Review\n\nStatus: {}\n",
        text(&report["review"]["status"])
    ));
    match report["review"]["status"].as_str() {
        Some("available") => {
            let rounds = report["review"]["rounds_observed"]
                .as_u64()
                .map_or("unknown".to_string(), |n| n.to_string());
            md.push_str(&format!(
                "- Rounds observed: {rounds}\n- Outcome: {}\n",
                text(&report["review"]["outcome"])
            ));
        }
        _ => md.push_str(&format!(
            "- Reason: {}\n",
            text(&report["review"]["reason"])
        )),
    }
    md.push_str("\n## Risks\n\n");
    if let Some(files) = report["file_risks"]["files"].as_array() {
        md.push_str("Files needing attention:\n");
        for file in files.iter().filter(|f| f["level"] != "low") {
            md.push_str(&format!(
                "- {} - {}, {} risk ({})\n",
                text(&file["path"]),
                text(&file["category"]),
                text(&file["level"]),
                text(&file["evidence"])
            ));
        }
        md.push('\n');
    }
    match report["risks"].as_array().filter(|r| !r.is_empty()) {
        None => md.push_str("No findings are recorded in this report.\n"),
        Some(risks) => {
            for risk in risks {
                let place = match (risk["file"].as_str(), risk["line"].as_u64()) {
                    (Some(_), Some(line)) => format!(" {}:{line}", text(&risk["file"])),
                    (Some(_), None) => format!(" {}", text(&risk["file"])),
                    _ => String::new(),
                };
                let state = if risk["unresolved"] == true {
                    "unresolved"
                } else {
                    "resolved"
                };
                let outdated = if risk["reference"] == "outdated" {
                    ", outdated reference"
                } else {
                    ""
                };
                md.push_str(&format!(
                    "- [{}] {} {}{place}: {} ({}; {state}{outdated})\n",
                    text(&risk["standing"]),
                    text(&risk["severity"]),
                    text(&risk["category"]),
                    text(&risk["claim"]),
                    text(&risk["evidence"])
                ));
                if let Some(link) = risk["link"].as_str() {
                    md.push_str(&format!(
                        "  link: {}\n",
                        text(&Value::String(link.to_string()))
                    ));
                }
            }
        }
    }
    if report["delivery_review"].is_object() {
        render_delivery_review(&mut md, &report["delivery_review"]);
    }
    if let Some(rounds) = report["rounds"].as_array().filter(|r| !r.is_empty()) {
        md.push_str("\nReview rounds:\n");
        for round in rounds {
            let line = match round["text"].as_str() {
                Some(_) => text(&round["text"]),
                None => format!(
                    "Round {}: {} findings, {} confirmed, {} potential, {} dismissed, {} unresolved",
                    round["round"], round["findings"], round["confirmed"], round["potential"], round["dismissed"], round["unresolved"]
                ),
            };
            md.push_str(&format!(
                "- {line}{}\n",
                round["summary"]
                    .as_str()
                    .map_or(String::new(), |_| format!(" - {}", text(&round["summary"])))
            ));
        }
    }
    if report["generated_summary"]["generated"] == true {
        md.push_str(&format!(
            "\n## Summary (generated by {})\n\n{}\n",
            text(&report["generated_summary"]["model"]),
            text(&report["generated_summary"]["text"])
        ));
    }
    let gaps = report["gaps"].as_array().cloned().unwrap_or_default();
    if !gaps.is_empty() {
        md.push_str("\n## Gaps\n\n");
        for gap in gaps {
            md.push_str(&format!("- {}\n", text(&gap)));
        }
    }
    md
}
