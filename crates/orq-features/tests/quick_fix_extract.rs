//! A candidate drafted from an agent's output is never a quick fix on its own: the flag is the person's or
//! the drafter's separate judgement, so an extracted draft writes no `quickFix`, even if the output names one.

use orq_features::extract_candidates;

#[test]
fn an_extracted_candidate_is_not_a_quick_fix() {
    let out = r#"[{"featureName":"a","quickFix":true},{"featureName":"b"}]"#;

    let candidates = extract_candidates(out).unwrap();

    assert_eq!(candidates.len(), 2);
    for candidate in &candidates {
        assert!(!candidate.draft.quick_fix);
        assert!(!candidate.draft.to_json().contains("quickFix"));
    }
}
