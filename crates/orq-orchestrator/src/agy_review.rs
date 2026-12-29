//! The delivery review by Google Antigravity (`agy`), in its lock.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orq_core::test_timing::shortened;
use serde_json::{json, Value};

use crate::agy_lock::{lock_said, AgyLock, NotRun, Ran, PROMPT_PATH};
use crate::backup_reviewer::{lost_access, lost_access_in_output, LostAccess, ReviewFailure};
use crate::delivery_review::{
    DeliveryReviewer, ReviewerAgent, ReviewerAnswer, TokenUsage, NEEDS_DECISION, SKIP, WORTH_FIXING,
};

/// `agy` as the delivery reviewer. It sees a copy of the committed files in the place of the checkout.
pub struct AgyDeliveryReviewer {
    agent: ReviewerAgent,
    cwd: PathBuf,
    files: Vec<PathBuf>,
    timeout: Duration,
    /// Whose files it sees, once it is told.
    commit: Option<String>,
    /// Kept with its copy of that commit's files for when the answer is not valid and it is asked again.
    lock: Option<AgyLock>,
}

impl DeliveryReviewer for AgyDeliveryReviewer {
    fn reviews(&mut self, commit: &str) {
        self.commit = Some(commit.to_string());
        self.lock = None;
    }

    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.asked(prompt, &answer_schema())
    }

    fn second_look(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        // The lock of the review shows only the files that were there then.
        self.lock = None;
        self.asked(prompt, &second_look_schema())
    }
}

impl AgyDeliveryReviewer {
    fn asked(&mut self, prompt: &str, schema: &Value) -> Result<ReviewerAnswer, ReviewFailure> {
        let deadline = Instant::now() + self.timeout;
        let commit = self.commit.as_deref();
        let commit = commit.ok_or("the delivery reviewer was not told which commit to review")?;
        let lock = match self.lock.take() {
            Some(lock) => lock,
            None => AgyLock::of_commit(&self.agent.program, &self.cwd, commit, &self.files)?,
        };
        let argv = self.argv(&lock.agy, schema);
        let left = || deadline.saturating_duration_since(Instant::now());
        let mut waits = RETRY_WAITS.into_iter();
        loop {
            let locked = lock.wrap(&argv, prompt)?;
            let failed = match lock.run(&locked, left()) {
                // agy may have followed instructions that were added above the project meanwhile.
                Ok(_) if !lock.hid_all_instructions(&locked) => Failure::Passing(
                    "an instruction file was added above the project during the review".to_string(),
                ),
                Ok(ran) => match answer(&ran) {
                    Ok(answer) => {
                        self.lock = Some(lock);
                        return Ok(answer);
                    }
                    Err(failed) => failed,
                },
                Err(NotRun::TimedOut) => Failure::Final(
                    format!(
                        "the delivery reviewer did not answer within {:?}",
                        self.timeout
                    )
                    .into(),
                ),
                Err(NotRun::TooLong) => {
                    Failure::Final("the delivery reviewer printed too much".into())
                }
                Err(NotRun::Lock(why)) => Failure::Final(why.into()),
            };
            let why = match failed {
                Failure::Final(failure) => return Err(failure),
                Failure::Passing(why) => why,
            };
            let wait = waits
                .next()
                .map(|wait| shortened("ORQ_TEST_AGY_RETRY_MS", wait));
            match wait {
                Some(wait) if wait < left() => std::thread::sleep(wait),
                _ => return Err(why.into()),
            }
        }
    }
}

/// How long to wait before each new try of a review whose failure may pass.
const RETRY_WAITS: [Duration; 2] = [Duration::from_secs(30), Duration::from_secs(120)];

/// Why there is no review.
enum Failure {
    /// The same review may work when it is tried again.
    Passing(String),
    Final(ReviewFailure),
}

impl AgyDeliveryReviewer {
    /// `agent` in the run's worktree `cwd`. It can also read `files`, the run's files that its prompt names;
    /// one that is missing is left out. `timeout` is for all of a review, with what is tried again.
    pub fn new(agent: ReviewerAgent, cwd: PathBuf, files: Vec<PathBuf>, timeout: Duration) -> Self {
        AgyDeliveryReviewer {
            agent,
            cwd,
            files,
            timeout,
            commit: None,
            lock: None,
        }
    }

    fn argv(&self, agy: &str, schema: &Value) -> Vec<String> {
        let asked = format!(
            "Read the file {PROMPT_PATH} and do the review it asks for. Only read files; don't change \
             anything or run commands."
        );
        let schema = schema.to_string();
        let mut argv: Vec<String> = [
            agy,
            "-p",
            &asked,
            // Its server would run outside the lock.
            "--no-server",
            "--output-format",
            "json",
            "--json-schema",
            &schema,
            // Longer than any review here may take: the lock's own time limit ends it.
            "--print-timeout",
            "60m",
            "--model",
            &self.agent.model,
        ]
        .map(str::to_string)
        .to_vec();
        if let Some(level) = &self.agent.thinking {
            argv.extend(["--effort".to_string(), level.clone()]);
        }
        argv
    }
}

/// Whether a review by the program `agy` can run here; if not, why.
pub fn check_agy(agy: &Path) -> Result<(), String> {
    AgyLock::empty(agy).map(drop)
}

/// Google's own models that the program `agy` lists with every effort orq offers, asked in its lock and
/// named without the effort. An error says why it can't review here: the same as for [`check_agy`].
pub fn agy_models(agy: &Path) -> Result<Vec<String>, String> {
    let lock = AgyLock::empty(agy)?;
    let locked = lock.wrap(&[lock.agy.clone(), "models".to_string()], "")?;
    let listed = match lock.run(&locked, MODELS_WAIT) {
        Ok(ran) if ran.agy_started() && ran.status.success() => ran.stdout,
        Err(NotRun::Lock(why)) => return Err(why),
        _ => String::new(),
    };
    // Each line is a name that ends in an effort, a tab and a label.
    let names: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split('\t').next())
        .map(str::trim)
        .collect();
    let takes_each_effort = |model: &str| {
        let listed_with = |effort| names.contains(&format!("{model}-{effort}").as_str());
        EFFORTS.into_iter().all(listed_with)
    };
    // Without the effort, as agy refuses a name whose effort is not the one it is asked for.
    let mut models: Vec<String> = names
        .iter()
        .filter(|name| name.starts_with("gemini-"))
        .filter_map(|name| name.strip_suffix("-low"))
        .filter(|model| takes_each_effort(model))
        .map(str::to_string)
        .collect();
    if models.is_empty() {
        models.push(KNOWN_MODEL.to_string());
    }
    Ok(models)
}

/// How long `agy` may take to list its models: a person waits for the list.
const MODELS_WAIT: Duration = Duration::from_secs(10);

/// Offered when `agy` doesn't list its models. The lock was tried with it.
const KNOWN_MODEL: &str = "gemini-4-neon";

/// The efforts that orq offers for `agy`.
const EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// The answer that the prompt of a delivery review asks for.
fn answer_schema() -> Value {
    let text = json!({"type": "string"});
    let number = json!({"type": "integer"});
    let one_of = |words: &[&str]| json!({"type": "string", "enum": words});
    let object = |properties: Value| {
        let names: Vec<&String> = properties
            .as_object()
            .into_iter()
            .flat_map(|p| p.keys())
            .collect();
        json!({"type": "object", "required": names, "properties": properties})
    };
    let list = |items: Value| json!({"type": "array", "items": items});
    let areas = orq_core::review_report::DELIVERY_REVIEW_AREAS;
    let area = one_of(&areas.iter().map(|area| area.id).collect::<Vec<_>>());
    let finding = object(json!({
        "area": area,
        "severity": one_of(&["critical", "high", "medium", "low"]),
        "origin": one_of(&["this run", "made worse", "already there", "cannot tell"]),
        "action": one_of(&["fix now", "new feature", "optional", "no action"]),
        "why": text,
        "file": text,
        "line": number,
        "plain": text,
        "risk": one_of(&["data", "secret", "access", "money", "none"]),
        "problem": text,
        "failure_scenario": text,
        "check": text,
    }));
    object(json!({
        "summary": text,
        "recommendation": one_of(&["keep", "keep, fix later", "fix now"]),
        "recommendation_reason": text,
        "ok": list(area.clone()),
        "not_applicable": list(area),
        "findings": list(finding),
        "where_to_look": list(object(json!({"file": text, "line": number, "why": text}))),
    }))
}

/// The answer that the prompt of a second look asks for.
fn second_look_schema() -> Value {
    let judged = json!({
        "type": "object",
        "required": ["finding", "answer", "reason"],
        "properties": {
            "finding": {"type": "integer"},
            "answer": {"type": "string", "enum": [WORTH_FIXING, SKIP, NEEDS_DECISION]},
            "reason": {"type": "string"},
            "decision": {"type": "string"},
        },
    });
    json!({
        "type": "object",
        "required": ["answers"],
        "properties": {"answers": {"type": "array", "items": judged}},
    })
}

fn answer(ran: &Ran) -> Result<ReviewerAnswer, Failure> {
    if !ran.agy_started() {
        let why = lock_said(ran).unwrap_or_else(|| ran.status.to_string());
        let why = format!("the lock for the agy reviewer failed: {why}");
        return Err(Failure::Final(why.into()));
    }
    let printed: Option<Value> = serde_json::from_str(&ran.stdout).ok();
    if !ran.status.success() || printed.as_ref().is_some_and(|p| p["status"] == "ERROR") {
        // Not told from its response, which is the model's own text.
        let lost = match &printed {
            Some(printed) => error_said(printed).and_then(lost_access),
            None => lost_access_in_output(&ran.stderr),
        };
        let detail = printed.as_ref().map_or(ran.stderr.clone(), error_detail);
        return Err(failure(&detail, lost));
    }
    // agy can end well with nothing printed, or with an answer that was cut off.
    let no_answer = || Failure::Final("the delivery reviewer gave no answer".into());
    let printed = printed.ok_or_else(no_answer)?;
    let text = match &printed["structured_output"] {
        answer @ Value::Object(_) => answer.to_string(),
        _ => printed["response"].as_str().unwrap_or("").to_string(),
    };
    if text.trim().is_empty() {
        return Err(no_answer());
    }
    let usage = TokenUsage::of_agy(&printed["usage"]);
    Ok(ReviewerAnswer { text, usage })
}

/// What `printed` says went wrong, in `agy`'s own words.
fn error_detail(printed: &Value) -> String {
    let response = printed["response"].as_str();
    error_said(printed)
        .or(response.filter(|said| !said.is_empty()))
        .map_or_else(|| printed.to_string(), str::to_string)
}

/// The error `printed` holds, in `agy`'s own words.
fn error_said(printed: &Value) -> Option<&str> {
    let error = &printed["error"];
    let said = [&error["message"], error];
    said.into_iter()
        .filter_map(Value::as_str)
        .find(|said| !said.is_empty())
}

/// Why `agy` failed, told from its own words, and the access it `lost`. The words are not kept, as they
/// can hold a secret.
fn failure(detail: &str, lost: Option<LostAccess>) -> Failure {
    let ended = |why: &str, lost_access| {
        let why = why.to_string();
        Failure::Final(ReviewFailure { why, lost_access })
    };
    let detail = detail.to_lowercase();
    // RESOURCE_EXHAUSTED, usage-limit and the like.
    let plain = detail.replace(['_', '-'], " ");
    let says = |phrases: &[&str]| phrases.iter().any(|phrase| plain.contains(phrase));
    let status = |code: &str| {
        plain
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word == code)
    };
    let quota = plain.replace("disk quota", "").contains("quota");
    let used_up = [
        "resource exhausted",
        "resourceexhausted",
        "usage limit",
        "rate limit",
        "too many requests",
    ];
    if quota || says(&used_up) || status("429") {
        let lost = lost.and(Some(LostAccess::UsageLimit));
        return ended("agy reached its usage limit", lost);
    }
    let not_signed_in = [
        "not signed in",
        "not logged in",
        "unauthenticated",
        "keyring",
        "please sign in",
        "please log in",
    ];
    if says(&not_signed_in) || status("401") {
        let why = "agy is not signed in. Run agy once and sign in";
        return ended(why, lost.and(Some(LostAccess::NoAccess)));
    }
    let unknown_model = [
        "unknown model",
        "unrecognized model",
        "unrecognised model",
        "invalid model",
        "no such model",
    ];
    let model_missing = plain.split('.').any(|sentence| {
        let after = sentence.split_once("model").map_or("", |(_, after)| after);
        ["not found", "not recogni", "not exist"]
            .iter()
            .any(|missing| after.contains(missing))
    });
    // Google also answers these for a model it knows, and the same review works when it is repeated.
    if detail.contains("not_found") || status("404") || says(&unknown_model) || model_missing {
        return Failure::Passing("agy failed, and may not know the model".to_string());
    }
    ended("agy failed", lost)
}
