// The after-merge cleanup card on a run's page.
import { StatusPill } from "../badge.jsx";
import { SESSION, controlPath } from "../api.js";
import { RunAction } from "./run-action.jsx";

const CLEANUP_STATES = { done: "Done", pending: "Not done yet", skipped: "Skipped", failed: "Failed" };
const CLEANUP_PILLS = { done: ["check", "status-completed"], pending: ["clock", "status-pending"], skipped: ["close", "neutral"], failed: ["close", "status-failed"] };

// What is left to tidy once a run's MR merged, on its page: each step with its state and, when it did not
// finish, why. Clean up runs the steps that are left, after asking; the server takes it only from a passkey
// session, so signed in with the token the card says so instead.
export function CleanupCard({ run, control }) {
  const card = run.cleanup;
  if (card === null || typeof card !== "object" || !Array.isArray(card.steps)) return null;
  const target = typeof run.target_branch === "string" && run.target_branch !== "" ? run.target_branch : "the target";
  const labels = { complete_feature: "Mark " + run.feature + " completed", delete_worktree: "Delete the worktree", delete_branch: "Delete the branch", pull_target: "Fast-forward " + target };
  const steps = card.steps.filter((step) => step !== null && typeof step === "object" && typeof labels[step.step] === "string" && typeof CLEANUP_STATES[step.state] === "string");
  const left = steps.some((step) => step.state !== "done");
  const question = "Clean up " + run.run_id + "? Marks " + run.feature + " completed, deletes its worktree and branch if nothing on them would be lost, and fast-forwards " + target + ".";
  const path = control === null ? null : controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/cleanup");
  return (
    <div className="cleanup-card" data-cleanup>
      <strong>After the merge</strong>
      <ul className="cleanup-steps">
        {steps.map((step) => (
          <li key={step.step} className={"cleanup-step " + step.state} data-cleanup-step={step.step}>
            <span>{labels[step.step]}</span> <StatusPill label={CLEANUP_STATES[step.state]} icon={CLEANUP_PILLS[step.state][0]} tone={CLEANUP_PILLS[step.state][1]} />
            {typeof step.reason === "string" && step.reason !== "" ? <span className="muted">{" " + step.reason}</span> : null}
          </li>
        ))}
      </ul>
      {left && control !== null ? (
        control.token === SESSION
          ? <RunAction kind="run-cleanup" label="Clean up" tone="primary" icon="check" question={question} path={path} body={{ confirm: true }} token={control.token} onDone={control.onDone} done={() => "Clean up ran."} />
          : <p className="muted" data-cleanup-needs-passkey>Clean up needs a passkey sign-in.</p>
      ) : null}
    </div>
  );
}
