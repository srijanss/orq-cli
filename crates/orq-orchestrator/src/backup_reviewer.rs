//! When a reviewer lost its access to its model, and the project's backup reviewer takes over.

use serde_json::{json, Value};

use crate::delivery_review::{DeliveryReviewer, ReviewerAnswer};

/// How a reviewer lost the access to its model: another try of the same one does not help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostAccess {
    UsageLimit,
    RateLimit,
    Billing,
    NoAccess,
}

impl LostAccess {
    fn words(self) -> &'static str {
        match self {
            LostAccess::UsageLimit => "reached its usage limit",
            LostAccess::RateLimit => "reached its rate limit",
            LostAccess::Billing => "has a problem with its billing",
            LostAccess::NoAccess => "has no access to its model",
        }
    }
}

/// An agent of a delivery review with what it is called, or why it cannot be started.
pub struct NamedReviewer {
    pub harness: String,
    pub model: String,
    pub agent: Result<Box<dyn DeliveryReviewer>, String>,
}

impl NamedReviewer {
    fn name(&self) -> String {
        format!("{} ({})", self.harness, self.model)
    }

    fn answer(&mut self, asked: Asked, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        let agent = self.agent.as_mut().map_err(|why| why.clone())?;
        match asked {
            Asked::Review => agent.review(prompt),
            Asked::SecondLook => agent.second_look(prompt),
        }
    }
}

#[derive(Clone, Copy)]
enum Asked {
    Review,
    SecondLook,
}

/// The agents of a delivery review: the run's reviewer, a second one that looks at what it says to fix
/// now, and the run's backup reviewer, which does the work of one that lost its access.
pub struct DeliveryAgents {
    reviewer: NamedReviewer,
    second: NamedReviewer,
    backup: Option<NamedReviewer>,
    /// Why the backup does the review, once it does: the reviewer is not asked again.
    moved: Option<String>,
    answered_by: Option<Value>,
}

impl DeliveryAgents {
    pub fn new(
        reviewer: NamedReviewer,
        second: NamedReviewer,
        backup: Option<NamedReviewer>,
    ) -> Self {
        DeliveryAgents {
            reviewer,
            second,
            backup,
            moved: None,
            answered_by: None,
        }
    }

    fn ask(&mut self, asked: Asked, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.answered_by = None;
        let first = match asked {
            Asked::Review => &mut self.reviewer,
            Asked::SecondLook => &mut self.second,
        };
        let moved = match (asked, &self.moved) {
            (Asked::Review, Some(why)) => why.clone(),
            _ => {
                let failure = match first.answer(asked, prompt) {
                    Ok(answer) => {
                        self.answered_by = Some(
                            json!({"harness": first.harness, "model": first.model, "backup": false}),
                        );
                        return Ok(answer);
                    }
                    Err(failure) => failure,
                };
                let Some(lost) = failure.lost_access else {
                    return Err(failure);
                };
                // The second agent can be the backup itself.
                let other = |b: &NamedReviewer| b.name() != first.name();
                if !self.backup.as_ref().is_some_and(other) {
                    return Err(failure);
                }
                format!("{} {}", first.name(), lost.words())
            }
        };
        let Some(backup) = &mut self.backup else {
            return Err(moved.into());
        };
        if matches!(asked, Asked::Review) {
            self.moved = Some(moved.clone());
        }
        match backup.answer(asked, prompt) {
            Ok(answer) => {
                self.answered_by = Some(json!({"harness": backup.harness, "model": backup.model,
                    "backup": true, "why": moved}));
                Ok(answer)
            }
            Err(failure) => {
                let name = backup.name();
                Err(format!("{moved}, and its backup {name} failed too: {failure}").into())
            }
        }
    }
}

impl DeliveryReviewer for DeliveryAgents {
    fn reviews(&mut self, commit: &str) {
        let agents = [&mut self.reviewer, &mut self.second];
        for named in agents.into_iter().chain(&mut self.backup) {
            if let Ok(agent) = &mut named.agent {
                agent.reviews(commit);
            }
        }
    }

    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.ask(Asked::Review, prompt)
    }

    fn second_look(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.ask(Asked::SecondLook, prompt)
    }

    fn answered_by(&self) -> Option<Value> {
        self.answered_by.clone()
    }
}

/// Why a reviewer gave no answer, in orq's own words: the provider's can hold a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFailure {
    pub why: String,
    pub lost_access: Option<LostAccess>,
}

impl From<String> for ReviewFailure {
    fn from(why: String) -> Self {
        ReviewFailure {
            why,
            lost_access: None,
        }
    }
}

impl From<&str> for ReviewFailure {
    fn from(why: &str) -> Self {
        why.to_string().into()
    }
}

impl std::fmt::Display for ReviewFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// The access that is lost by what a provider or its harness `said` of a failure, if that is the reason.
pub(crate) fn lost_access(said: &str) -> Option<LostAccess> {
    // RESOURCE_EXHAUSTED, usage-limit and the like.
    let plain = said.to_lowercase().replace(['_', '-'], " ");
    let says = |phrases: &[&str]| phrases.iter().any(|phrase| plain.contains(phrase));
    let words: Vec<&str> = plain
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    // A number is a status at the start, or after a word that says it is one.
    let status = |code: &str| {
        let named = |at: usize| ["status", "code", "http", "error"].contains(&words[at - 1]);
        (0..words.len()).any(|at| words[at] == code && (at == 0 || named(at)))
    };
    let quota = plain.replace("disk quota", "").contains("quota");
    let hit = plain
        .split_once("hit your")
        .is_some_and(|(_, after)| after.contains("limit"));
    let used_up = ["resource exhausted", "resourceexhausted", "usage limit"];
    if quota || hit || says(&used_up) {
        return Some(LostAccess::UsageLimit);
    }
    let unpaid = [
        "billing",
        "payment required",
        "credit balance",
        "insufficient credit",
        "insufficient balance",
        "insufficient funds",
        "out of credits",
    ];
    if status("402") || says(&unpaid) {
        return Some(LostAccess::Billing);
    }
    if status("429") || says(&["rate limit", "too many requests"]) {
        return Some(LostAccess::RateLimit);
    }
    let refused = [
        "not signed in",
        "not logged in",
        "please sign in",
        "please log in",
        "unauthenticated",
        "unauthorized",
        "invalid api key",
        "no api key",
        "token has expired",
        "token expired",
    ];
    (status("401") || status("403") || says(&refused)).then_some(LostAccess::NoAccess)
}
