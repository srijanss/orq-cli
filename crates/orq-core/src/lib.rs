pub mod ask_orq;
pub mod ask_orq_tools;
mod es256;
pub mod naming;
pub mod no_merge;
pub mod ownership;
pub mod passkey_challenge;
pub mod passkey_confirm;
pub mod passkey_enroll;
pub mod passkey_login;
pub mod passkey_register;
pub mod passkey_routes;
pub mod passkey_store;
pub mod project_settings;
pub mod provider_observation;
pub mod prune;
pub mod redact;
pub mod remote_audit;
pub mod remote_inbox;
pub mod remote_settings;
pub mod retention;
pub mod review_inbox;
pub mod review_input;
pub mod review_intelligence;
pub mod review_lifecycle;
pub mod review_report;
pub mod review_summary;
pub mod run;
pub mod session;
pub mod stage;
pub mod storage;
pub mod store;
pub mod test_timing;

/// Status of a feature in a project's `.tdd-features.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureStatus {
    Draft,
    Pending,
    InProgress,
    /// Built by a session of a run and waiting for that run to deliver it (`awaiting_delivery`): the
    /// entry's `heldOn` names the run's branch and `heldBy` the run. Only a run sets it; delivery makes
    /// it `completed`, a discard or a run that built nothing `pending` again.
    AwaitingDelivery,
    Completed,
    Abandoned,
}

/// A status change Orq's policy does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IllegalTransition {
    pub from: FeatureStatus,
    pub to: FeatureStatus,
}

pub fn check_transition(from: FeatureStatus, to: FeatureStatus) -> Result<(), IllegalTransition> {
    match (from, to) {
        (FeatureStatus::Draft, FeatureStatus::Pending) => Ok(()),
        _ => Err(IllegalTransition { from, to }),
    }
}
