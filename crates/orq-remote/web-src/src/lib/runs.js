export function isOrchestration(run) {
  const text = (value) => value === null || typeof value === "string";
  return run !== null && typeof run === "object" && typeof run.run_id === "string" && typeof run.feature === "string" && typeof run.state === "string" && text(run.stage) && text(run.started_at) && text(run.updated_at) && text(run.target_branch);
}

export function parseOrchestrations(data) {
  return data && Array.isArray(data.runs) && data.runs.every(isOrchestration) ? { rows: data.runs, actions: data.remote_actions === true } : null;
}

// How a completed run that was delivered without a review was delivered: pushed, or merged into its base.
export const DELIVERED ={ pushed: "Pushed", merged: "Merged locally" };

// A run waiting for design files may be accepted as it stands, as one waiting on a review decision.
export const ACCEPTABLE =["failed", "needs_review", "design_files_needed"];

// Whether Accept is offered for `run`: not for one that stopped for design files at the design_package stage,
// before the implementer ran, as nothing was built that an accept could deliver.
export function acceptable(run) {
  return ACCEPTABLE.includes(run.state) && !(run.state === "design_files_needed" && run.stage === "design_package");
}

export const SET_ASIDE_QUESTION ="Your changes to these files are stashed, the run is merged, and your changes are put back. If they conflict, they stay in the stash and orq tells you where.";

// The files a blocked run waits on because the checkout has uncommitted changes to them, or null when it
// waits on nothing of the kind.
export function dirtyFiles(run) {
  if (run.state !== "blocked" || !Array.isArray(run.dirty_files)) return null;
  const files = run.dirty_files.filter((file) => typeof file === "string");
  return files.length === 0 ? null : files;
}

// Why a blocked or failed run ended, as the server gives it, or null for any other run or a reason of another shape.
export function endingReasonOf(run) {
  if (!["blocked", "failed"].includes(run.state)) return null;
  return typeof run.ending_reason === "string" && run.ending_reason !== "" ? run.ending_reason : null;
}

