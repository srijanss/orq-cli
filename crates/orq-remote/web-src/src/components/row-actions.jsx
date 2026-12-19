import { cloneElement, useContext, useState } from "react";
import { Icon } from "../icons.jsx";
import { usePhone } from "../shell.jsx";
import { actionRequest, controlPath, jsonOrNull, runPath } from "../api.js";
import { preselect, readLaunchProfiles } from "../lib/launch.js";
import { RUN_ID } from "../lib/paths.js";
import { SET_ASIDE_QUESTION, acceptable, dirtyFiles, endingReasonOf } from "../lib/runs.js";
import { Confirm } from "./dialogs.jsx";
import { FloatingQuestion, MenuContext, MoreMenu, itemProps } from "./popups.jsx";
import { RunAction } from "./run-action.jsx";

const MODEL_ROLES = ["implementer", "reviewer"];

// The popup's Switch model on a paused run: it reads the profiles the launch picker offers, preselects the
// role's default, and asks with the picked role and profile before posting them. A refused read or switch
// shows the server's reason; the switch takes effect when the run resumes.
function ModelAction({ run, control }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState("");
  const [offer, setOffer] = useState(null);
  const [role, setRole] = useState("implementer");
  const [profile, setProfile] = useState("");
  const runPath = controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/model");
  const ask = async () => {
    setNote("");
    setPhase("checking");
    const { signedOut, reply, text } = await readLaunchProfiles(control);
    if (signedOut) return;
    if (reply !== null) {
      setOffer(reply);
      setRole("implementer");
      setProfile(preselect(reply, "implementer"));
      setPhase("asking");
      return;
    }
    setNote(text);
    setPhase("idle");
  };
  const pickRole = (picked) => {
    setRole(picked);
    setProfile(preselect(offer, picked));
  };
  const send = async () => {
    setPhase("sending");
    let text = "The model could not be switched.";
    try {
      const response = await actionRequest(runPath, control.token, { role, profile });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        setNote("The " + role + " of " + run.run_id + " continues on " + profile + " when it resumes.");
        setPhase("done");
        control.onDone();
        return;
      } else if (response.status === 403) text = "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const asked = "Switch the " + role + " of " + run.run_id + " to " + profile + "? It takes effect when the run resumes.";
  const inMenu = useContext(MenuContext);
  const phone = usePhone();
  const floating = inMenu !== null && !phone;
  const question = phase !== "asking" && phase !== "sending" ? null : (
        <Confirm question={asked} answer="Yes, switch model" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")}>
          <label>
            Role{" "}
            <select data-model-role="" value={role} onChange={(event) => pickRole(event.target.value)}>
              {MODEL_ROLES.map((name) => <option key={name} value={name}>{name}</option>)}
            </select>
          </label>
          <label>
            Profile{" "}
            <select data-model-profile="" value={profile} onChange={(event) => setProfile(event.target.value)}>
              {offer.profiles.map((name) => <option key={name} value={name}>{name}</option>)}
            </select>
          </label>
        </Confirm>
  );
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" {...itemProps(floating ? inMenu : null)} data-model="" onClick={ask}><Icon name="cpu" size={16} />Switch model</button> : null}
      {phase === "checking" ? <span role="status">Checking…</span> : null}
      {question !== null && floating ? <FloatingQuestion anchor={inMenu.anchor} busy={phase === "sending"} onClose={() => { if (phase !== "sending") setPhase("idle"); }}>{question}</FloatingQuestion> : question}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{note}</span> : null}
    </div>
  );
}

// A run that needs review whose worktree has no escalated review: the server refuses to review it again.
function cannotReviewAgain(run) {
  return run.state === "needs_review" && run.review_again_possible === false;
}

// A run waiting for design files resumes once they are added.
const RESUMABLE = ["paused", "failed", "blocked", "needs_review", "design_files_needed"];
const DISCARDABLE = ["paused", "failed", "blocked", "needs_review", "merged"];

// Pause and Stop on a running run, Stop on one asked to pause, Resume on a paused, failed or blocked one or one
// waiting for design files (Accept too once something was built), and
// Review again on one that needs review, when the server allows actions. Resume asks the server where the run
// would continue before asking. Discard on the runs Resume is on and Clear on a merged one first ask what the
// branch would lose. Accept on a failed or needs_review run asks first; its tests then run on the server, so the
// result shows as the run's state once they finish. Switch model on a paused run picks a role and a profile.
// Set aside my changes and merge, on a run blocked by uncommitted changes to its files, asks first.
// The run's row and its detail header show the same ones. In a row (menu) the first stays in sight, Pause or
// Resume, and the rest sit behind a ⋯ button; on a phone the CSS shows them all in the row instead.
// What a resume's done note says: whether an answer went with it (null for a Review again, which takes none),
// then the run that carries on, when the server named one.
export function resumedNote(next, answered) {
  const how = answered === null ? "Resumed" : answered ? "Resumed with your answer" : "Resumed without an answer";
  return next === "" ? how + "." : how + " as run " + next + ".";
}

// The decision a blocked run stopped at, as its ending reason "needs a decision: ..." says it, or null.
function decisionOf(run) {
  const reason = endingReasonOf(run);
  return run.state === "blocked" && reason !== null && reason.startsWith("needs a decision:") ? reason : null;
}

export function RowActions({ run, control, menu = false }) {
  if (control === null || !RUN_ID.test(run.run_id)) return null;
  // Its tests are running in the worktree: nothing may change the run under them, so nothing is offered.
  if (run.state === "accepting") return <span className="run-actions muted" data-accept-busy>{"Accept, Review again, Resume and Discard wait: an accept is running"}</span>;
  const pause = run.state === "running" ? <RunAction kind="pause" label="Pause" icon="pause" question={"Pause " + run.run_id + "?"} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/pause")} token={control.token} onDone={control.onDone} done={() => "Pause requested."} /> : null;
  // A run that needs review with no escalated review cannot be reviewed again: it takes an accept or discard.
  const noReviewAgain = cannotReviewAgain(run);
  const resume = RESUMABLE.includes(run.state) && !noReviewAgain ? <RunAction kind="resume" tone="primary" icon="rotate" answers={run.state !== "needs_review"} decision={decisionOf(run)} label={run.state === "needs_review" ? "Review again" : "Resume"} question={(reply) => (typeof reply.next === "string" ? "Resume " + run.run_id + " from " + reply.next + "?" : null)} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/resume")} check={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/resume-check")} token={control.token} onDone={control.onDone} done={(next, reply, answered) => resumedNote(next, run.state === "needs_review" ? null : answered)} /> : null;
  const stop = run.state === "running" || run.state === "pause_requested" ? <RunAction kind="stop" label="Stop" tone="danger" icon="stop" question={"Stop " + run.run_id + "?" + (run.kind === "plan" ? " Claude stops drafting." : " Its process ends and it can be resumed later.")} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/stop")} token={control.token} onDone={control.onDone} done={() => "Stopped."} /> : null;
  // A Draft with orq run has no worktree or branch to pause, resume, accept or discard: it can only be stopped.
  if (run.kind === "plan") return stop === null ? null : <span className="run-actions">{stop}</span>;
  const discard = DISCARDABLE.includes(run.state) ? <RunAction kind="discard" tone="danger" icon="trash" label={run.state === "merged" ? "Clear" : "Discard"} question={(reply) => discardQuestion(run, reply)} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/discard")} check={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/discard-warning")} token={control.token} onDone={control.onDone} done={(gone, reply) => discardDone(gone || run.run_id, reply)} /> : null;
  // A merge-local run that passes its accept is merged into its target; any other is marked review ready.
  const target = typeof run.target_branch === "string" && run.target_branch !== "" ? run.target_branch : "main";
  const merges = run.delivery === "merge_local";
  const acceptQuestion = merges ? "Accept " + run.run_id + "? Its tests run in its worktree; if they pass it is merged into " + target + "." : "Accept " + run.run_id + "? The tests run in its worktree; if they pass it is marked review ready.";
  const acceptDone = (accepted) => "Accepting " + (accepted || run.run_id) + ": its tests are running. " + (merges ? "It is merged into " + target + " when they pass." : "It shows as review ready when they pass.");
  const accept = acceptable(run) ? <RunAction kind="accept" label="Accept" tone="primary" icon="check" question={acceptQuestion} path={runPath(control, run.run_id, "accept")} token={control.token} onDone={control.onDone} done={acceptDone} /> : null;
  // A merge-local run accepted before an accept merged such a run: the accept route merges it now.
  const mergeAccepted = run.state === "completed" && run.merge_pending === true ? <RunAction kind="merge-accepted" label={"Merge into " + target} tone="primary" icon="check" question={"Merge " + run.run_id + " into " + target + "? Its tests passed when it was accepted; they run again only if " + target + " moved since."} path={runPath(control, run.run_id, "accept")} token={control.token} onDone={control.onDone} done={() => "Merging " + run.run_id + " into " + target + "."} /> : null;
  // A failed run whose commits after its last review no review saw may be reviewed again from there.
  const reviewAgain = run.state === "failed" && run.reviewable_again === true ? <RunAction kind="review-again" label="Review again" icon="rotate" question={"Review " + run.run_id + " again? A session reviews the commits after its last review and fixes what that review finds."} path={runPath(control, run.run_id, "review-again")} token={control.token} onDone={control.onDone} done={(next) => (next === "" ? "Reviewing again." : "Reviewing again as run " + next + ".")} /> : null;
  const queued = (kind, action, label, title, answers = false) => <RunAction kind={kind} label={label} icon="clock" answers={answers} question={"Queue " + title + " " + run.run_id + "? It starts when the project's limits and queue hours allow."} path={controlPath(control, "queue")} body={{ action, run: run.run_id }} token={control.token} onDone={control.onDone} done={() => "Queued " + title + " " + run.run_id + "."} />;
  const queueResume = !RESUMABLE.includes(run.state) || noReviewAgain ? null : run.state === "needs_review" ? queued("queue-run-review-again", "review_again", "Queue review again", "Review again") : queued("queue-run-resume", "resume", "Queue resume", "Resume", true);
  const queueAccept = acceptable(run) ? queued("queue-run-accept", "accept", "Queue accept", "Accept") : null;
  const model = run.state === "paused" ? <ModelAction run={run} control={control} /> : null;
  const setAside = dirtyFiles(run) === null ? null : <RunAction kind="merge-set-aside" label="Set aside my changes and merge" icon="check" question={SET_ASIDE_QUESTION} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/merge-set-aside")} token={control.token} onDone={control.onDone} done={(next) => (next === "" ? "Merging." : "Merging as run " + next + ".")} />;
  if (pause === null && resume === null && stop === null && discard === null && accept === null && mergeAccepted === null && model === null && setAside === null) return null;
  const lead = [pause, resume, reviewAgain];
  const all = [...lead, setAside, mergeAccepted, model, stop, accept, queueResume, queueAccept, discard].filter((action) => action !== null);
  if (menu && all[0].type === RunAction) all[0] = cloneElement(all[0], { float: true });
  if (!menu || all.length === 1) return <span className="run-actions">{all}</span>;
  return <span className="run-actions">{all[0]}<MoreMenu label={"More actions for " + run.run_id}>{all.slice(1)}</MoreMenu></span>;
}

// The popup's question before Discard, with what the branch would lose when the server says, or before Clear.
function discardQuestion(run, reply) {
  if (typeof reply.warning !== "string") return null;
  if (run.state === "merged") return "Clear " + run.run_id + "? Its work is on the target; its features stay, its record and logs go.";
  if (reply.warning === "") return "Discard " + run.run_id + "? Logs, a clean worktree and its branch go; uncommitted work is kept.";
  return "Discard " + run.run_id + "? Logs and a clean worktree go, and " + reply.warning + "; uncommitted work is kept.";
}

// "Discarded {run}." or "Cleared {run}.", then the server's note on what went and what is pending again.
function discardDone(run, reply) {
  const note = typeof reply.note === "string" ? reply.note.trim() : "";
  return (reply.cleared === true ? "Cleared " : "Discarded ") + run + "." + (note === "" ? "" : " " + note);
}

