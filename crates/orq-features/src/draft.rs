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

    /// Whether a session works a feature of this kind inside a TDD feature of the same name (`init_feature`
    /// under its own name): `tdd` and `refactor` do, `chore` and `investigate` open none. The one answer to that:
    /// the session ledger split in the pipeline, the resume wording and the closing of a feature a changed kind
    /// left open all ask it, so a kind added later, or one found to need the other treatment, is classified here
    /// (the match names every kind) plus its prompt wording.
    pub fn opens_tdd_feature(self) -> bool {
        match self {
            LedgerKind::Tdd | LedgerKind::Refactor => true,
            LedgerKind::Chore | LedgerKind::Investigate => false,
        }
    }

    /// Why a feature of this kind may not start a run yet, or `None` when a session can do it: every kind
    /// has a session now (an `investigate` feature runs on its own, never in a group).
    pub fn not_runnable_yet(self) -> Option<String> {
        match self {
            LedgerKind::Tdd
            | LedgerKind::Refactor
            | LedgerKind::Chore
            | LedgerKind::Investigate => None,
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
    /// A quick fix: written (as `quickFix`) only when true.
    pub quick_fix: bool,
    /// The implementer's thinking level for this feature's runs.
    pub effort: Option<String>,
    /// The implementer's model for this feature's runs.
    pub model: Option<String>,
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
        if self.quick_fix {
            fields.push(("quickFix", json!(true)));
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
        if let Some(effort) = &self.effort {
            fields.push(("effort", json!(effort)));
        }
        if let Some(model) = &self.model {
            fields.push(("model", json!(model)));
        }
        let body: Vec<String> = fields
            .iter()
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect();
        format!("{{{}}}", body.join(","))
    }
}
