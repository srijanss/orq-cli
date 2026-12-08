import { StatusPill } from "../badge.jsx";
import { isPlainLeftClick, navigate } from "../router.js";
import { featureHref } from "../lib/paths.js";

export const FEATURE_GROUPS = ["draft", "pending", "in_progress", "awaiting_delivery", "completed", "abandoned"];

// A feature built on a run's branch, waiting for the run to deliver it: its chip and its word in the state filter.
export const AWAITING_DELIVERY = { label: "Built, awaiting delivery", filter: "Awaiting delivery", icon: "check", tone: "status-waiting" };

// A run's feature as a link to its page: a plain left click opens it in the app, a modified one is left to the browser.
export function FeatureLink({ projectId, name, className = undefined, children }) {
  const href = featureHref(projectId, name);
  return <a className={className} data-run-feature href={href} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{children}</a>;
}

// A feature's state in words ("In progress", not "in_progress"); a state the page does not know is
// itself in sentence case, neutral.
export function FeatureState({ status }) {
  if (status === "awaiting_delivery") return <StatusPill label={AWAITING_DELIVERY.label} icon={AWAITING_DELIVERY.icon} tone={AWAITING_DELIVERY.tone} className="feature-awaiting-delivery" data-feature-state={status} />;
  const known = FEATURE_GROUPS.includes(status);
  return <StatusPill kind={known ? status : String(status ?? "")} tone={known ? undefined : "neutral"} icon={known ? undefined : "flag"} data-feature-state={known ? status : "other"} />;
}
