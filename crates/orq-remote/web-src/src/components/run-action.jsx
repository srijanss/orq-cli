import { useContext, useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { actionRequest, get, jsonOrNull } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { usePhone } from "../shell.jsx";
import { RUN_ID } from "../lib/paths.js";
import { Confirm, toneClass } from "./dialogs.jsx";
import { FloatingQuestion, MenuContext, itemProps } from "./popups.jsx";

// With a check, the button first reads that path and asks question(reply), which says the question or null
// when the reply does not answer it; a refused check shows its reason and asks nothing. done(run, reply)
// says what happened.

// The link a start's confirmation carries to the new run's orchestration page, or nothing for an empty or
// unroutable run id.
// A start's confirmation with the server's warning about it, such as the run not seeing commits only the
// local target branch has, when the reply carries one.
export function withWarning(text, body) {
  return body !== null && typeof body.warning === "string" && body.warning !== "" ? text + " Warning: " + body.warning + "." : text;
}

export function OpenRun({ projectId, run }) {
  if (!RUN_ID.test(run)) return null;
  const href = "/projects/" + encodeURIComponent(projectId) + "/orchestrations/" + encodeURIComponent(run);
  return <a data-open-run={run} href={href} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>Open run</a>;
}

// Why a start would wait in the queue now rather than start, beside its button; nothing when it would start.
export function BlockedNote({ reason }) {
  return reason === null ? null : <span role="status" className="run-action-note muted" data-start-blocked>{reason}</span>;
}

// The reason a control's project refuses a run start now, or null.
export function blockedOf(control) {
  return control !== null && typeof control.startBlocked === "string" && control.startBlocked !== "" ? control.startBlocked : null;
}

// opensIn: the project whose orchestration page the run the action started is linked to, or null for an
// action that starts no run. blocked: why the button is disabled now, shown beside it, or null. waits: why
// the action would wait in the queue now, shown beside the button, which stays open; or null.
// float: in a run table's row on a wide screen, the question floats in a panel anchored to the button (see
// FloatingQuestion) so the row keeps its size; on a phone it opens in the row as everywhere else.
// With `answers`, its question carries a field for an answer the resumed session is given; a blank one is not sent.
// With a `decision` the run stopped at, the question shows it above the field, and a blank answer asks once more
// before the action is sent. detail: a sentence the question carries under it, or null. choices: answers the
// question offers as one click each, which puts that answer in the field. suggested: the answer the field opens
// with, marked as suggested, or null; it is sent only when the question is confirmed with it.
// offered: false once the page finds the action no longer available: an open question closes and no button is
// shown, while a sent action's result stays.
const REASK_DECISION = "Resume without answering? The session will stop at the same decision.";

export function RunAction({ kind, label, question, detail = null, path, check, token, onDone, done, tone, icon, asking = false, onCancel = null, opensIn = null, blocked = null, waits = null, blockedNote = true, float = false, body: sent = {}, answers = false, decision = null, choices = [], suggested = null, offered = true }) {
  const [phase, setPhase] = useState(asking && blocked === null ? "asking" : "idle");
  const inMenu = useContext(MenuContext);
  // Read on every render: MoreMenu drops its context on a phone, so a hook behind that test would come and go.
  const phone = usePhone();
  const floating = (float || inMenu !== null) && !phone;
  const button = useRef(null);
  // In a ⋯ menu the question floats at the ⋯ button, as the menu closes when it opens.
  const anchor = inMenu !== null ? inMenu.anchor : button;
  // A floating question closed by another one opening while its answer is being sent: only hidden, so the
  // action stays sending (its button disabled) until the answer arrives.
  const [hidden, setHidden] = useState(false);
  const [note, setNote] = useState("");
  const [run, setRun] = useState("");
  const [asked, setAsked] = useState(typeof question === "string" ? question : "");
  // Null until something is in the field: the suggestion when the question opens, or what was typed.
  const [answer, setAnswer] = useState(null);
  // The suggestion last put in the field.
  const filled = useRef(null);
  // A suggestion withdrawn or replaced while the question is open leaves the field: nobody has read the new one,
  // so it is offered when the question opens next. What the owner typed stays.
  useEffect(() => {
    if (filled.current === null || suggested === filled.current) return;
    if (answer === filled.current) setAnswer(null);
    filled.current = null;
  }, [suggested]);
  // Set once a blank answer to a decision was confirmed: the question asks again, and the next confirm sends.
  const [warned, setWarned] = useState(false);
  const field = answers ? (
    <>
      {decision !== null ? <p className="confirm-decision" data-decision>{decision}</p> : null}
      <label className="field">
        <span>{decision !== null ? "Your answer to the decision" : "Answer for the session (optional)"}</span>
        <textarea data-answer rows={decision !== null || suggested !== null ? 4 : 2} value={answer ?? ""} maxLength={8000} onChange={(event) => setAnswer(event.target.value)} />
      </label>
      {suggested !== null && answer === suggested ? <p className="field-hint muted" data-answer-suggested>Suggested by the advice. Change it or clear it as you like.</p> : null}
      {choices.map((choice) => (
        <button type="button" key={choice} className="link-button" data-answer-choice onClick={() => setAnswer(choice)}>{choice}</button>
      ))}
    </>
  ) : null;
  const posed = warned ? REASK_DECISION : asked;
  const confirm = () => {
    if (answers && decision !== null && !warned && (answer ?? "").trim() === "") {
      setWarned(true);
      return;
    }
    send();
  };
  const ask = async () => {
    setNote("");
    setHidden(false);
    setWarned(false);
    // What the owner typed, or cleared, stays. A suggestion they left as it was follows the advice of now.
    if (answer === null || answer === filled.current) {
      filled.current = suggested;
      setAnswer(suggested);
    }
    if (check === undefined) {
      setPhase("asking");
      return;
    }
    setPhase("checking");
    let text = "The run could not be checked.";
    try {
      const response = await get(check, token);
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      const posed = response.ok && body !== null ? question(body) : null;
      if (typeof posed === "string") {
        setAsked(posed);
        setPhase("asking");
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (!response.ok && body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const send = async () => {
    setPhase("sending");
    let text = "The action could not be completed.";
    const given = (answer ?? "").trim();
    const answered = given !== "";
    try {
      const response = await actionRequest(path, token, answered ? { ...sent, answer: given } : sent);
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        // Done for good: the control stays closed while the list is read again, so the same action cannot be sent twice.
        const started = body !== null && typeof body.run === "string" ? body.run : "";
        setNote(done(started, body ?? {}, answered));
        setRun(started);
        setPhase("done");
        onDone();
        return;
      } else if (response.status === 403) text = "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const cancel = () => (onCancel === null ? setPhase("idle") : onCancel());
  useEffect(() => {
    if (!offered && phase === "asking") cancel();
  }, [offered, phase]);
  if (floating) {
    // The button stays in its row while the question is open, so the row keeps its size.
    const open = phase === "asking" || phase === "sending";
    return (
      <div className="run-action">
        {phase !== "done" && offered ? <button type="button" ref={button} {...itemProps(inMenu, tone)} {...{ ["data-" + kind]: "" }} disabled={blocked !== null || phase === "checking" || phase === "sending"} aria-expanded={open ? "true" : "false"} title={blocked ?? waits ?? undefined} onClick={open ? cancel : ask}>{icon ? <Icon name={icon} size={16} /> : null}{label}</button> : null}
        {phase === "idle" && note === "" && blockedNote ? <BlockedNote reason={blocked ?? waits} /> : null}
        {phase === "checking" ? <span role="status" className="sr-only">Checking…</span> : null}
        {phase === "sending" ? <span role="status" className="sr-only">Sending…</span> : null}
        {open && !hidden ? (
          <FloatingQuestion anchor={anchor} busy={phase === "sending"} onClose={phase === "sending" ? () => setHidden(true) : cancel}>
            <Confirm question={posed} detail={detail} answer={"Yes, " + label.toLowerCase()} tone={tone} busy={phase === "sending"} onConfirm={confirm} onCancel={cancel}>{field}</Confirm>
          </FloatingQuestion>
        ) : null}
        {note !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{note}</span> : null}
        {phase === "done" && opensIn !== null ? <OpenRun projectId={opensIn} run={run} /> : null}
      </div>
    );
  }
  return (
    <div className="run-action">
      {phase === "idle" && offered ? <button type="button" className={toneClass(tone)} {...{ ["data-" + kind]: "" }} disabled={blocked !== null} title={blocked ?? waits ?? undefined} onClick={ask}>{icon ? <Icon name={icon} size={16} /> : null}{label}</button> : null}
      {phase === "idle" && note === "" && blockedNote ? <BlockedNote reason={blocked ?? waits} /> : null}
      {phase === "checking" ? <span role="status">Checking…</span> : null}
      {phase === "asking" || phase === "sending" ? <Confirm question={posed} detail={detail} answer={"Yes, " + label.toLowerCase()} tone={tone} busy={phase === "sending"} onConfirm={confirm} onCancel={cancel}>{field}</Confirm> : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{note}</span> : null}
      {phase === "done" && opensIn !== null ? <OpenRun projectId={opensIn} run={run} /> : null}
    </div>
  );
}
