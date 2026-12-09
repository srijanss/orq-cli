// Draft with orq: the popup that starts a planning run, and the watch on that run.
import { useEffect, useState } from "react";
import { Icon } from "../icons.jsx";
import { actionRequest, get, jsonOrNull } from "../api.js";
import { navigate } from "../router.js";
import { parseOptions } from "../lib/agents.js";
import { API_PROJECTS, API_SETTINGS, API_TODO, runHref } from "../lib/paths.js";
import { ProjectChooser } from "./project-select.jsx";

// The harnesses orq can run read-only for a planning run, claude first; a planning run starts on claude with haiku.
const PLAN_HARNESSES = ["claude", "pi"];
const PLAN_MODEL = "haiku";

// The model a planning run starts on with `option`: claude's haiku when it offers it, else its first model.
function planModel(option) {
  return option.harness === "claude" && option.models.includes(PLAN_MODEL) ? PLAN_MODEL : option.models[0];
}

// How often a planning run that drafts a Todo idea is asked whether it has ended.
const PLAN_WATCH_MS = 5000;
// The planning runs being watched, by their address, each with what stops its watch.
const planWatches = new Map();

// Asks planning run `run` of `project` every few seconds whether it has ended, whatever page is open, and calls
// `onEnded` once when it has: its draft is saved by then, so its Todo item has left the list. A run the server no
// longer knows (or will not show) ends the watch quietly, a refused sign-in signs out, and a read that fails is
// tried again next time. A run already watched is not watched twice.
function watchPlanRun(project, run, token, onEnded) {
  const path = API_PROJECTS + "/" + encodeURIComponent(project) + "/runs/" + encodeURIComponent(run);
  if (planWatches.has(path)) return;
  let asking = false;
  let timer = null;
  const stop = () => {
    clearInterval(timer);
    planWatches.delete(path);
  };
  const ask = async () => {
    if (asking) return;
    asking = true;
    try {
      const response = await get(path, token, undefined);
      if (!planWatches.has(path)) return;
      if (response.status === 401) {
        stop();
        return;
      }
      if (response.status === 404 || response.status === 403) {
        stop();
        return;
      }
      const body = response.ok ? await jsonOrNull(response) : null;
      const shown = body !== null && typeof body === "object" && body.run !== null && typeof body.run === "object" ? body.run : null;
      const plan = shown !== null && shown.plan !== null && typeof shown.plan === "object" ? shown.plan : null;
      const state = plan !== null ? plan.state : shown !== null ? shown.state : null;
      if (planWatches.has(path) && typeof state === "string" && state !== "running") {
        stop();
        onEnded();
      }
    } catch (unreachable) {
      // Asked again next time.
    } finally {
      asking = false;
    }
  };
  timer = setInterval(ask, PLAN_WATCH_MS);
  planWatches.set(path, stop);
}

// Stops every planning run watch, as signing out does.
export function stopPlanWatches() {
  [...planWatches.values()].forEach((stop) => stop());
}

// Draft with orq, as a popup: a Todo item's idea (with a project to choose) or a draft feature to improve (its
// project fixed), the harness and model that draft it, plus optional notes. Start begins a planning run and
// opens its page. A Todo idea's run is watched until it ends, then `onTodoChanged` reads the list again.
export function DraftWithOrqDialog({ projects = [], item = null, draft = null, token, onClose, onTodoChanged = null }) {
  const improving = draft !== null;
  const [target, setTarget] = useState(improving ? draft.project : "");
  const [notes, setNotes] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  // The harnesses offered here (null while they are read) and the one chosen with its model.
  const [options, setOptions] = useState(null);
  const [agent, setAgent] = useState(null);
  const choices = projects.filter((project) => project.available).sort((a, b) => a.name.localeCompare(b.name));
  useEffect(() => {
    const controller = new AbortController();
    (async () => {
      let listed = null;
      try {
        const response = await get(API_SETTINGS + "/options", token, controller.signal);
        if (response.status === 401) return;
        listed = response.ok ? parseOptions(await jsonOrNull(response)) : null;
      } catch (unreachable) {
        listed = null;
      }
      if (controller.signal.aborted) return;
      const offered = PLAN_HARNESSES.map((harness) => (listed || []).find((option) => option.harness === harness)).filter(Boolean);
      setOptions(offered);
      if (offered.length === 0) setNote("There are no harnesses to choose from.");
      else setAgent({ harness: offered[0].harness, model: planModel(offered[0]) });
    })();
    return () => controller.abort();
  }, []);
  const current = agent === null ? null : options.find((option) => option.harness === agent.harness);
  const pickHarness = (harness) => {
    const option = options.find((each) => each.harness === harness);
    if (option) setAgent({ harness, model: planModel(option) });
  };
  useEffect(() => {
    if (busy) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape" && !event.defaultPrevented) onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [busy]);
  const start = async () => {
    setBusy(true);
    setNote("");
    const path = improving
      ? API_PROJECTS + "/" + encodeURIComponent(draft.project) + "/features/" + encodeURIComponent(draft.name) + "/draft-with-claude"
      : API_TODO + "/" + item.id + "/draft-with-claude";
    const chosen = { harness: agent.harness, model: agent.model };
    const body = improving ? { notes, ...chosen } : { project: target, version: item.version, notes, ...chosen };
    let why = "The planning run could not be started.";
    try {
      const response = await actionRequest(path, token, body);
      if (response.status === 401) return;
      const reply = await jsonOrNull(response);
      if (response.ok && reply !== null && typeof reply.run === "string") {
        if (!improving && onTodoChanged !== null) watchPlanRun(target, reply.run, token, onTodoChanged);
        onClose();
        navigate(runHref(target, reply.run));
        return;
      }
      if (response.status === 403) why = "Not allowed.";
      else if (reply !== null && typeof reply.error === "string") why = reply.error;
    } catch (unreachable) {
      why = "The server could not be reached.";
    }
    setBusy(false);
    setNote(why);
  };
  const title = improving ? "Improve draft" : "Draft with orq";
  return (
    <div className="feature-modal" data-feature-modal data-plan-dialog>
      <div className="feature-modal-box" role="dialog" aria-modal="true" aria-labelledby="plan-title">
        <div className="feature-modal-head">
          <h2 id="plan-title">{title}</h2>
          <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={busy} onClick={onClose}><Icon name="close" size={18} /></button>
        </div>
        {improving ? (
          <p className="muted">{draft.project + " · " + draft.name}</p>
        ) : (
          <>
            <div className="field">
              <span className="field-label">Project</span>
              <ProjectChooser choices={choices} value={target} placeholder="Choose a project" disabled={busy} onChoose={setTarget} buttonProps={{ "data-plan-project": true }} />
            </div>
            <div className="plan-idea" data-plan-idea>
              <strong>{item.name}</strong>
              {item.description !== "" ? <p className="todo-item-description">{item.description}</p> : null}
            </div>
          </>
        )}
        {agent !== null ? (
          <>
            <label className="field">
              <span className="field-label">Harness</span>
              <select data-plan-harness value={agent.harness} disabled={busy} onChange={(event) => pickHarness(event.target.value)}>
                {options.map((option) => <option key={option.harness} value={option.harness}>{option.harness}</option>)}
              </select>
            </label>
            <label className="field">
              <span className="field-label">Model</span>
              <select data-plan-model value={agent.model} disabled={busy} onChange={(event) => setAgent({ ...agent, model: event.target.value })}>
                {current.models.map((model) => <option key={model} value={model}>{model}</option>)}
              </select>
            </label>
          </>
        ) : options === null ? <span role="status">Reading the harnesses…</span> : null}
        <label className="field field-wide"><span className="field-label">Notes (optional)</span><textarea data-plan-notes rows={4} value={notes} disabled={busy} onChange={(event) => setNotes(event.target.value)} /></label>
        <div className="feature-editor-actions">
          <button type="button" className="primary-button" data-plan-start disabled={busy || target === "" || agent === null} onClick={start}><Icon name="play" size={16} />Start</button>
          <button type="button" data-cancel disabled={busy} onClick={onClose}>Cancel</button>
        </div>
        {busy ? <span role="status">Starting…</span> : null}
        {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
      </div>
    </div>
  );
}
