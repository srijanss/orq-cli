import { StatusPill } from "../badge.jsx";

export const RUN_STATES = { running: "Running", accepting: "Accepting", completed: "Completed", failed: "Failed", blocked: "Blocked", needs_review: "Needs review", pause_requested: "Pause requested", paused: "Paused", resumed: "Resumed", design_files_needed: "Design files needed" };

// The state a run is shown, filtered and grouped in. A run merged by hand finished like a completed
// one, so it is Completed; how it was delivered is said beside the pill, never in it.
export function shownState(state) {
  return state === "merged" ? "completed" : state;
}

// A run's state as a coloured pill. A state the page does not know is "Unknown", never a success.
const RUN_ICONS = { running: "play", accepting: "clock", completed: "check", failed: "close", blocked: "close", needs_review: "doc", pause_requested: "clock", paused: "clock", resumed: "rotate", design_files_needed: "doc" };

export function RunState({ state }) {
  const shown = shownState(state);
  const known = Object.hasOwn(RUN_STATES, shown);
  // The run-<state> class is a hook for layout and tests only; the pill's look comes from its tone.
  return <StatusPill kind={known ? shown : undefined} label={known ? RUN_STATES[shown] : "Unknown"} icon={known ? RUN_ICONS[shown] : "flag"} className={"run-state run-" + (known ? shown : "unknown")} />;
}
