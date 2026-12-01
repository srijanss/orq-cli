use serde_json::{json, Value};

/// How a feature's work is done, as its ledger entry's `kind` says: `tdd` when it has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LedgerKind {
    #[default]
    Tdd,
    Refactor,
    Chore,
    Investigate,
}

impl LedgerKind {
    /// The kind as written in `.tdd-features.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            LedgerKind::Tdd => "tdd",
            LedgerKind::Refactor => "refactor",
            LedgerKind::Chore => "chore",
            LedgerKind::Investigate => "investigate",
        }
    }

    /// The kind `text` names; `None` for any other text.
    pub fn parse(text: &str) -> Option<Self> {
        [
            LedgerKind::Tdd,
            LedgerKind::Refactor,
            LedgerKind::Chore,
            LedgerKind::Investigate,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == text)
    }

    /// Why a feature of this kind may not start a run yet, or `None` when a session can do it: `tdd`,
    /// `refactor` and `chore` have a session; `investigate` waits for its own draft.
    pub fn not_runnable_yet(self) -> Option<String> {
        match self {
            LedgerKind::Tdd | LedgerKind::Refactor | LedgerKind::Chore => None,
            LedgerKind::Investigate => Some(format!("its kind {} is not supported yet: only tdd, refactor and chore features can start a run", self.as_str())),
        }
    }
}

/// The words a refused kind is told with.
pub const LEDGER_KINDS: &str = "tdd, refactor, chore or investigate";

/// A new feature as the user describes it: only a name is required, and only
/// the fields given are ever written, so a draft never gains default content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeatureDraft {
    pub feature_name: String,
    pub description: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub parallelizable: Option<bool>,
    pub test_file: Option<String>,
    pub target_files: Option<Vec<String>>,
    pub kind: Option<LedgerKind>,
}

impl FeatureDraft {
    pub fn new(feature_name: impl Into<String>) -> Self {
        FeatureDraft {
            feature_name: feature_name.into(),
            ..Default::default()
        }
    }

    /// The entry as compact JSON, with status `draft`, in ledger key order.
    pub fn to_json(&self) -> String {
        let mut fields: Vec<(&str, Value)> = vec![("featureName", json!(self.feature_name))];
        if let Some(description) = &self.description {
            fields.push(("description", json!(description)));
        }
        if let Some(depends_on) = &self.depends_on {
            fields.push(("dependsOn", json!(depends_on)));
        }
        fields.push(("status", json!("draft")));
        if let Some(kind) = self.kind {
            fields.push(("kind", json!(kind.as_str())));
        }
        if let Some(test_file) = &self.test_file {
            fields.push(("testFile", json!(test_file)));
        }
        if let Some(target_files) = &self.target_files {
            fields.push(("targetFiles", json!(target_files)));
        }
        if let Some(parallelizable) = self.parallelizable {
            fields.push(("parallelizable", json!(parallelizable)));
        }
        let body: Vec<String> = fields
            .iter()
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect();
        format!("{{{}}}", body.join(","))
    }
}
