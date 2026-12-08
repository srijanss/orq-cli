import { useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { SESSION, actionRequest, get, jsonOrNull, pushTargetPath } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { RUN_ID } from "../lib/paths.js";
import { isCount } from "../lib/projects.js";
import { useTabInside } from "./dialogs.jsx";

// The commits on a project's target its remote does not have: how many, and the newest subjects. Given
// `push` ({token, projectId}), a GitHub project's line offers Push <target>; any other
// project's says to deliver by MR review instead, and one with neither forge to push from the machine. Once the push is done the line gives way to what it did,
// until a refresh brings other commits not pushed (another target tip): then those, with their own Push,
// come back. A refresh with nothing waiting ends the note.
export function Unpushed({ unpushed, subjects = false, push = null }) {
  const [pushed, setPushed] = useState(null);
  const waiting = unpushed !== null && typeof unpushed === "object" && typeof unpushed.message === "string";
  useEffect(() => {
    if (!waiting) setPushed(null);
  }, [waiting]);
  if (!waiting) return null;
  const shown = typeof unpushed.sha === "string" ? unpushed.sha : JSON.stringify([unpushed.target, unpushed.count, unpushed.message, unpushed.subjects]);
  if (pushed !== null && pushed.of === shown) return <p className="run-action-note" role="status" data-push-done>{pushed.text}</p>;
  const listed = subjects && Array.isArray(unpushed.subjects) ? unpushed.subjects.filter((subject) => typeof subject === "string") : [];
  const target = typeof unpushed.target === "string" && unpushed.target !== "" ? unpushed.target : null;
  return (
    <div className="unpushed" role="note" data-unpushed>
      {listed.length > 0 ? (
        <details className="unpushed-details" data-unpushed-details>
          <summary className="unpushed-warning"><Icon name="alert" size={16} /><span>{unpushed.message}</span><Icon name="chevronDown" size={16} /></summary>
          <ul className="unpushed-subjects">{listed.map((subject, at) => <li key={at}>{subject}</li>)}</ul>
        </details>
      ) : <p className="unpushed-warning"><Icon name="alert" size={16} /><span>{unpushed.message}</span></p>}
      {push === null || target === null ? null : unpushed.provider === "github"
        ? <PushTarget key={shown} target={target} push={push} onPushed={(text) => setPushed({ text, of: shown })} />
        : unpushed.provider === "gitlab" ? <p className="muted" data-push-gitlab>GitLab: deliver by MR review</p>
        : <p className="muted" data-push-elsewhere>No GitHub or GitLab remote: push from the machine</p>}
    </div>
  );
}

// Most commits a push confirmation lists before "and N more".
const PUSH_LISTED = 50;

// Push <target>: reads what a push would send and why it may not, then asks with the remote, the branch, the
// range and each commit (its run, or not from orq), and sends the commit it showed. Only a passkey session
// may push, so signed in with the token the button is off and says so.
function PushTarget({ target, push, onPushed }) {
  const [phase, setPhase] = useState("idle");
  const [state, setState] = useState(null);
  const [note, setNote] = useState("");
  const path = pushTargetPath(push.projectId);
  const session = push.token === SESSION;
  const ask = async () => {
    setNote("");
    setPhase("checking");
    try {
      const response = await get(path, push.token);
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok && body !== null && typeof body === "object") {
        setState(body);
        setPhase("asking");
        return;
      }
      setNote(body !== null && typeof body.error === "string" ? body.error : "The push could not be checked.");
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setPhase("idle");
  };
  const send = async () => {
    setPhase("sending");
    let text = "The push could not be completed.";
    try {
      const response = await actionRequest(path, push.token, { sha: state.sha });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok && body !== null && isCount(body.count)) {
        onPushed("Pushed " + body.count + (body.count === 1 ? " commit" : " commits") + " to " + state.remote + "/" + target + ".");
        return;
      }
      if (response.status === 403) text = body !== null && typeof body.error === "string" ? body.error : "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("asking");
  };
  const cancel = () => {
    setPhase("idle");
    setState(null);
    setNote("");
  };
  const open = (phase === "asking" || phase === "sending") && state !== null;
  const busy = phase === "sending";
  useEffect(() => {
    if (!open || busy) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape" && !event.defaultPrevented) cancel();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [open, busy]);
  // Opening moves the focus to Cancel, Tab stays inside the popup, and closing gives it back to Push.
  const box = useRef(null);
  const button = useRef(null);
  const wasOpen = useRef(false);
  useEffect(() => {
    if (open && !wasOpen.current) {
      const cancelButton = box.current === null ? null : box.current.querySelector("[data-cancel]");
      if (cancelButton !== null) cancelButton.focus();
    } else if (!open && wasOpen.current && button.current !== null && button.current.isConnected) {
      button.current.focus();
    }
    wasOpen.current = open;
  }, [open]);
  // Sending turns off the focused Push N commits: the focus moves to the popup rather than the page.
  useEffect(() => {
    if (!busy || box.current === null) return;
    const at = document.activeElement;
    if (at === null || !box.current.contains(at) || at.disabled) box.current.focus();
  }, [busy]);
  useTabInside(box, open);
  const error =note !== "" ? <span role="status" className="run-action-note error-text" data-push-error>{note}</span> : null;
  // The confirmation is a popup over the page, so the card or line the button sits in keeps its size.
  return (
    <div className="push-target">
      <button type="button" className="primary-button" ref={button} data-push-target disabled={!session || phase !== "idle"} onClick={ask}>{phase === "checking" ? <span className="spinner" aria-hidden="true" data-push-checking /> : <Icon name="arrowUp" size={16} />}{"Push " + target}</button>
      {session ? null : <p className="muted" data-push-needs-passkey>Pushing needs a passkey sign-in.</p>}
      {phase === "checking" ? <span role="status" className="sr-only">Checking…</span> : null}
      {open ? (
        <div className="feature-modal" data-push-modal onClick={(event) => { if (event.target === event.currentTarget && !busy) cancel(); }}>
          <div className="feature-modal-box" ref={box} tabIndex={-1} role="dialog" aria-modal="true" aria-label={"Push " + target}>
            <div className="feature-modal-head">
              <h2>{"Push " + target}</h2>
              <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={busy} onClick={cancel}><Icon name="close" size={18} /></button>
            </div>
            <PushConfirm state={state} target={target} projectId={push.projectId} busy={busy} onConfirm={send} onCancel={cancel} />
            {error}
          </div>
        </div>
      ) : error}
    </div>
  );
}

// What a push would send, and Push N commits; or why it is off, with only Cancel.
function PushConfirm({ state, target, projectId, busy, onConfirm, onCancel }) {
  const remote = typeof state.remote === "string" && state.remote !== "" ? state.remote : "origin";
  const commits = Array.isArray(state.commits) ? state.commits.filter((commit) => commit !== null && typeof commit === "object" && typeof commit.short === "string" && typeof commit.subject === "string") : [];
  const shown = commits.slice(0, PUSH_LISTED);
  const more = (isCount(state.more) ? state.more : 0) + (commits.length - shown.length);
  const reason = state.remote_actions !== true ? "Remote actions are off on this server." : typeof state.reason === "string" && state.reason !== "" ? state.reason : typeof state.sha !== "string" || shown.length === 0 ? "Nothing is waiting to be pushed." : null;
  const count = isCount(state.count) ? state.count : commits.length;
  const commitCount = count + (count === 1 ? " commit" : " commits");
  const runHref = (run) => "/projects/" + encodeURIComponent(projectId) + "/orchestrations/" + encodeURIComponent(run);
  return (
    <div className="confirm push-confirm" role="group" aria-label={"Push " + target + " to " + remote} data-push-confirm>
      <p className="confirm-question">{"Push " + target + " to " + remote + "/" + target + "?"}</p>
      <p className="muted">{"Remote: " + remote + ", branch: " + target + ", range: " + remote + "/" + target + ".." + target}</p>
      {shown.length > 0 ? (
        <ul className="push-commits">
          {shown.map((commit, at) => (
            <li key={at} data-push-commit>
              <code>{commit.short}</code>
              <span>{" " + commit.subject + " "}</span>
              {typeof commit.run === "string" && RUN_ID.test(commit.run)
                ? <a href={runHref(commit.run)} data-push-commit-run onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); onCancel(); navigate(runHref(commit.run)); } }}>{commit.run}</a>
                : <em className="muted">not from orq</em>}
            </li>
          ))}
          {more > 0 ? <li className="muted">{"and " + more + " more"}</li> : null}
        </ul>
      ) : null}
      {reason !== null ? <p className="error-text" role="note" data-push-reason>{reason}</p> : null}
      <div className="confirm-actions">
        {reason === null ? (
          <button type="button" className="primary-button" data-push-send disabled={busy} aria-busy={busy} onClick={onConfirm}>
            {busy ? <><span className="spinner" aria-hidden="true" data-push-sending />Pushing…</> : "Push " + commitCount}
          </button>
        ) : null}
        <button type="button" data-cancel disabled={busy} onClick={onCancel}>Cancel</button>
        {busy ? <span role="status">{"Pushing " + commitCount + " to " + remote + "/" + target + "…"}</span> : null}
      </div>
    </div>
  );
}
