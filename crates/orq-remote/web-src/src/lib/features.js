import { isTextList } from "./replies.js";

// The ledger kinds a feature may have (orq_features::LEDGER_KINDS); an entry without one, or with one this page
// does not know, is tdd. Not the frontend/standard kind, which orq keeps apart from the ledger.
const LEDGER_KINDS = ["tdd", "refactor", "chore", "investigate"];

export function ledgerKindOf(kind) {
  return LEDGER_KINDS.includes(kind) ? kind : "tdd";
}

function isFeature(feature) {
  return feature !== null && typeof feature === "object" && typeof feature.name === "string" && typeof feature.status === "string" && (feature.description === null || typeof feature.description === "string") && isTextList(feature.depends_on);
}

export function parseFeatures(data) {
  return data && Array.isArray(data.features) && data.features.every(isFeature) ? { rows: data.features, actions: data.remote_actions === true, startBlocked: typeof data.start_blocked === "string" && data.start_blocked !== "" ? data.start_blocked : null, restartPending: data.restart_pending === true } : null;
}

// Each feature is a card that opens its own page. Search, state, stage and sort narrow the list;
// the newest activity comes first.
export const FEATURES_PER_PAGE = 10;
