// The Queue pages: a project's run queue and every project's queue on one page.
import { useState } from "react";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { actionRequest, controlPath, jsonOrNull } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { API_PROJECTS, RUN_ID, runHref, safeHttpsLink } from "../lib/paths.js";
import { parseProjects, projectLabel } from "../lib/projects.js";
import { Confirm } from "../components/dialogs.jsx";
import { Loaded } from "../components/loaded.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { ProjectSelect } from "../components/project-select.jsx";
import { Unpushed } from "../components/push.jsx";
import { OpenRun } from "../components/run-action.jsx";
import { useEveryProject } from "../components/use-every-project.js";

// The states a queue entry can be in (SPEC section 7); each wears the same status pill as a run in that
// state, with its own icon, so Next differs from Queued by more than colour. "No longer needed" is neutral.
const QUEUE_STATES = ["running", "paused", "review", "failed", "next", "queued", "waiting", "skipped"];

// A queue entry's state as a status pill that always shows its words. A state the page does not know
// shows as itself, neutral.
function QueueStateBadge({ state }) {
  const known = QUEUE_STATES.includes(state);
  return <StatusPill kind={known ? state : undefined} label={known ? undefined : String(state)} className="queue-state" data-queue-state={state} />;
}

// What a queue entry shows: a feature's start by its name, a group's by its members in order, a queued
// Resume or Accept by its label.
function queueName(entry) {
  if (Array.isArray(entry.members) && entry.members.length > 0) return entry.members.join(" + ");
  return typeof entry.label === "string" && entry.label !== "" && entry.kind !== "start" && entry.kind !== undefined ? entry.label : entry.feature;
}

function isQueue(queue) {
  const text = (value) => value === null || typeof value === "string";
  const wait = queue === null || typeof queue !== "object" ? null : queue.waiting_for_review ?? null;
  return queue !== null && typeof queue === "object" && text(queue.paused) && text(queue.held ?? null) && Array.isArray(queue.entries)
    && (wait === null || (typeof wait === "object" && typeof wait.feature === "string" && text(wait.mr_url ?? null)))
    && queue.entries.every((entry) => entry !== null && typeof entry === "object" && typeof entry.feature === "string" && typeof entry.state === "string" && entry.state !== "" && text(entry.run ?? null) && text(entry.reason ?? null) && text(entry.mr_url ?? null));
}

// "Waiting for COM-01's MR to merge" (or its review, with no MR) while the queue starts nothing more
// until a run it started is reviewed; null when it does not wait.
function QueueReviewWait({ queue }) {
  const wait = queue.waiting_for_review ?? null;
  if (wait === null) return null;
  return <p className="queue-waiting" data-queue-waiting-review><Icon name="clock" size={16} />{"Waiting for " + (typeof wait.label === "string" && !wait.label.startsWith("Start ") ? wait.label : wait.feature) + (typeof wait.mr_url === "string" ? "'s MR to merge" : "'s review")}</p>;
}

// Why the server is not starting the next entry, as it says it; only sent while something holds it.
function QueueHeld({ reason }) {
  return <p className="queue-waiting" data-queue-held><Icon name="clock" size={16} />{reason}</p>;
}

// What one queue entry's row holds, on a project's queue and on the all-projects one: its marker on the
// timeline with its position, toned by its state; then its name, on the next line its state badge,
// its MR and run links, whether its run was started by hand, and its reason under them (why it waits); and, when given, the controls that reorder and remove it.
// `rail` is the part of the rail down to the next entry (see queueRails), or null for the last entry.
function QueueEntryRow({ entry, position, projectId, controls, rail }) {
  return (
    <>
      <span className="queue-marker" data-queue-marker={entry.state} aria-hidden="true">{position}</span>
      {rail !== null ? <span className="queue-rail" data-queue-rail={rail} aria-hidden="true" /> : null}
      <div className="queue-entry-text">
        <span className="queue-feature">{queueName(entry)}</span>
        <div className="queue-entry-meta">
          <QueueStateBadge state={entry.state} />
          <QueueMr entry={entry} />
          {typeof entry.run === "string" ? <OpenRun projectId={projectId} run={entry.run} /> : null}
          {typeof entry.started_by_hand === "string" ? <span className="muted" data-queue-started-by-hand={entry.started_by_hand}>{"started by hand" + (entry.started_by_hand === "cli" ? " (CLI)" : entry.started_by_hand === "web" ? " (web)" : "")}</span> : null}
        </div>
        {typeof entry.reason === "string" && entry.reason !== "" ? <p className="queue-reason">{entry.reason}</p> : null}
      </div>
      {controls}
    </>
  );
}

// The rail part below each entry, in order: "passed" from the top down to the last entry whose run started
// (running or paused), so the rail shows where the queue is, "ahead" after it, and null below the last
// entry, where the rail stops.
function queueRails(entries) {
  const running = entries.map((entry) => entry.state === "running" || entry.state === "paused").lastIndexOf(true);
  return entries.map((entry, index) => (index === entries.length - 1 ? null : index < running ? "passed" : "ahead"));
}

// A pause reason that names its run ("the run <run> ..."): the run id and what comes after it, or null.
const PAUSED_BY_RUN = /^the run (\S+)([\s\S]*)$/;

// A paused queue's banner at the top of its card, in the waiting colours: the pause icon, "Paused" and
// why, with the run it names linked to that run's page, and whatever action (Resume) is given beside it.
function QueuePausedBanner({ reason, projectId, children = null }) {
  const named = typeof projectId === "string" ? PAUSED_BY_RUN.exec(reason) : null;
  const run = named !== null && RUN_ID.test(named[1]) ? named[1] : null;
  const href = run === null ? null : runHref(projectId, run);
  return (
    <div className="banner waiting-banner queue-paused" data-queue-paused>
      <Icon name="pause" size={16} />
      {href === null ? (
        <p className="queue-paused-text">{"Paused: " + reason}</p>
      ) : (
        <p className="queue-paused-text">
          {"Paused: the run "}
          <a href={href} data-queue-paused-run={run} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{run}</a>
          {named[2]}
        </p>
      )}
      {children}
    </div>
  );
}

// The link to a queued run's MR, when it has one an https address points to.
function QueueMr({ entry }) {
  const href = typeof entry.mr_url === "string" ? safeHttpsLink(entry.mr_url) : null;
  if (href === null) return null;
  return (
    <a className="queue-mr" data-queue-mr href={href} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
      MR
      <Icon name="external" size={16} />
    </a>
  );
}

export function parseQueue(data) {
  return data && isQueue(data.queue) ? { queue: data.queue, actions: data.remote_actions === true } : null;
}

// The names in `order` with the one at `from` moved to `to`.
function moved(order, from, to) {
  const next = [...order];
  const [name] = next.splice(from, 1);
  next.splice(to, 0, name);
  return next;
}

// What Resume asks on a paused queue: the feature the server starts next (the entry it marks next), that
// nothing is queued, or, when no entry is next (each is running, failed or waiting), no promise of a start.
function resumeQuestion(entries) {
  if (entries.length === 0) return "Resume the queue? Nothing is queued yet.";
  const next = entries.find((entry) => entry.state === "next");
  return next === undefined ? "Resume the queue? The server starts the next feature when the project's limits and queue hours allow." : "Resume the queue? The server starts " + queueName(next) + " now.";
}

// A project's run queue in the order it starts: each entry's state, why it waits, and its run. With
// remote actions on it pauses, resumes and removes after asking, and reorders by drag or by ↑/↓; each
// change shows the queue the server answers with.
export function QueueView({ data, control, projectId, push = null }) {
  const [queue, setQueue] = useState(data.queue);
  const [phase, setPhase] = useState("idle");
  const [removing, setRemoving] = useState(null);
  const [resuming, setResuming] = useState(false);
  const [note, setNote] = useState("");
  const [dragged, setDragged] = useState(null);
  const [over, setOver] = useState(null);
  const busy = phase === "sending";
  const endDrag = () => { setDragged(null); setOver(null); };
  const change = async (tail, body) => {
    setPhase("sending");
    setNote("");
    let text = "The queue could not be changed.";
    try {
      const response = await actionRequest(controlPath(control, "queue/" + tail), control.token, body);
      if (response.status === 401) return;
      const reply = await jsonOrNull(response);
      if (response.ok) {
        if (reply !== null && isQueue(reply.queue)) setQueue(reply.queue);
        setPhase("idle");
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (reply !== null && typeof reply.error === "string") text = reply.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  // Pulls the project's target again after a merge left it behind; the warning is what the pull answers.
  const pull = async () => {
    setPhase("sending");
    setNote("");
    let text = "The target could not be pulled.";
    try {
      const response = await actionRequest(controlPath(control, "pull"), control.token, {});
      if (response.status === 401) return;
      const reply = await jsonOrNull(response);
      if (response.ok && reply !== null) {
        const warning = typeof reply.target_pull_warning === "string" ? reply.target_pull_warning : null;
        setQueue({ ...queue, target_pull_warning: warning });
        setNote(warning === null && typeof reply.message === "string" ? reply.message : "");
        setPhase("idle");
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (reply !== null && typeof reply.error === "string") text = reply.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const pullWarning = typeof queue.target_pull_warning === "string" ? queue.target_pull_warning : null;
  const names = queue.entries.map((entry) => entry.feature);
  const rails = queueRails(queue.entries);
  const reorder = (from, to) => {
    if (to < 0 || to >= names.length || to === from) return;
    change("reorder", { order: moved(names, from, to) });
  };
  return (
    <section className="card queue-section" data-queue-section>
      {pullWarning !== null ? (
        <div className="queue-pull-warning" role="note" data-target-pull-warning>
          <p className="error-text"><Icon name="alert" size={16} />{pullWarning}</p>
          {control !== null ? <button type="button" data-target-pull-retry disabled={busy} onClick={pull}><Icon name="rotate" size={16} />Retry</button> : null}
        </div>
      ) : null}
      <Unpushed unpushed={queue.unpushed ?? null} subjects push={push} />
      {queue.paused !== null ? (
        <QueuePausedBanner reason={queue.paused} projectId={projectId}>
          {control === null ? null : resuming ? (
            <Confirm question={resumeQuestion(queue.entries)} answer="Resume" tone="primary" busy={busy} onConfirm={() => { setResuming(false); change("resume", {}); }} onCancel={() => setResuming(false)} />
          ) : (
            <button type="button" className="primary-button" data-queue-resume disabled={busy} onClick={() => { setNote(""); setResuming(true); }}><Icon name="play" size={16} />Resume</button>
          )}
        </QueuePausedBanner>
      ) : (
        <div className="queue-head">
          {(queue.waiting_for_review ?? null) !== null ? <QueueReviewWait queue={queue} /> : typeof queue.held === "string" ? <QueueHeld reason={queue.held} /> : <p className="muted">{queue.entries.length === 0 ? "Nothing is queued." : "The server starts the next feature when the project's limits and queue hours allow."}</p>}
          {control !== null ? <button type="button" data-queue-pause disabled={busy} onClick={() => change("pause", {})}><Icon name="pause" size={16} />Pause</button> : null}
        </div>
      )}
      {queue.entries.length > 0 ? (
        <ol className="queue-list">
          {queue.entries.map((entry, index) => {
            const dropping = dragged !== null && over === index && over !== dragged;
            return (
              <li key={entry.feature} className={"queue-entry" + (dragged === index ? " dragging" : "") + (dropping ? " drop-target" : "")} data-queue-entry={entry.feature} draggable={control !== null && !busy}
                onDragStart={(event) => { setDragged(index); if (event.dataTransfer) event.dataTransfer.effectAllowed = "move"; }}
                onDragOver={(event) => { if (dragged !== null) { event.preventDefault(); if (over !== index) setOver(index); } }}
                onDrop={(event) => { event.preventDefault(); if (dragged !== null) reorder(dragged, index); endDrag(); }}
                onDragEnd={endDrag}>
                <QueueEntryRow entry={entry} position={index + 1} projectId={projectId} rail={rails[index]} controls={control === null ? null : removing !== null && removing.feature === entry.feature ? (
                  <div className="queue-controls queue-confirm">
                    <Confirm question={"Remove " + queueName(entry) + " from the queue?"} detail="A run it already started goes on." answer="Yes, remove" tone="danger" busy={busy} onConfirm={() => { setRemoving(null); change("remove", { feature: entry.feature }); }} onCancel={() => setRemoving(null)} />
                  </div>
                ) : (
                  <span className="queue-controls">
                    <button type="button" className="icon-button" data-queue-up aria-label={"Move " + queueName(entry) + " up"} disabled={busy || index === 0} onClick={() => reorder(index, index - 1)}><Icon name="arrowUp" size={16} /></button>
                    <button type="button" className="icon-button" data-queue-down aria-label={"Move " + queueName(entry) + " down"} disabled={busy || index === names.length - 1} onClick={() => reorder(index, index + 1)}><Icon name="arrowDown" size={16} /></button>
                    <button type="button" className="icon-button" data-queue-remove aria-label={"Remove " + queueName(entry)} disabled={busy} onClick={() => { setNote(""); setRemoving(entry); }}><Icon name="trash" size={16} /></button>
                  </span>
                )} />
                {/* Dragged down, the entry lands after the one it is over; dragged up, before it. */}
                {dropping ? <span className="queue-drop" data-queue-drop={index < dragged ? "before" : "after"} aria-hidden="true" /> : null}
              </li>
            );
          })}
        </ol>
      ) : null}
      {busy ? <span role="status">Sending…</span> : null}
      {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
    </section>
  );
}

// Every readable project's run queue, one group per project in project order: the projects with something
// queued or paused, and those whose queue could not be read. Only shown here; each group links to its
// project's queue page, where it is reordered, removed from and paused, so no order across projects is implied.
function AllQueues({ token, projects, reloads }) {
  const state = useEveryProject({ token, projects, reloads, part: "queue", parse: parseQueue, toRows: (parsed, project) => [{ projectId: project.id, queue: parsed.queue }] });
  if (state.loading) {
    return (
      <div className="skeleton" role="status" aria-busy="true">
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="sr-only">Loading the queues…</span>
      </div>
    );
  }
  const groups = projects.flatMap((project) => {
    if (state.failed.includes(project.id)) return [{ project, queue: null }];
    const row = state.rows.find((candidate) => candidate.projectId === project.id);
    return row !== undefined && (row.queue.entries.length > 0 || row.queue.paused !== null) ? [{ project, queue: row.queue }] : [];
  });
  if (groups.length === 0) {
    return <p className="card muted queue-empty" data-queue-empty>Nothing is queued. Queue pending features from a project's Features page.</p>;
  }
  return groups.map(({ project, queue }) => <QueueGroup key={project.id} project={project} queue={queue} />);
}

// The entries still waiting to start (next, queued, or waiting on another), as "2 queued"; with none waiting,
// how many entries the group lists, so a running, failed or in-review entry is never counted as queued.
const QUEUE_WAITING = ["next", "queued", "waiting"];
function queueGroupCount(entries) {
  const waiting = entries.filter((entry) => QUEUE_WAITING.includes(entry.state)).length;
  if (waiting > 0) return waiting + " queued";
  return entries.length === 1 ? "1 entry" : entries.length + " entries";
}

// One project's queue on the all-projects page, read-only; a null queue is one that could not be read.
function QueueGroup({ project, queue }) {
  const href = "/projects/" + encodeURIComponent(project.id) + "/queue";
  return (
    <section className="card queue-section queue-group" data-queue-group={project.id}>
      <div className="queue-group-head">
        <a className="queue-group-name" href={href} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>
          <Icon name="folder" />
          <span className="queue-group-title">{projectLabel(project)}</span>
          <Icon name="chevronRight" />
        </a>
        {queue !== null ? <span className="muted queue-group-count">{queueGroupCount(queue.entries)}</span> : null}
      </div>
      {queue === null ? <p className="error-text" data-queue-group-error>The queue could not be read.</p> : null}
      {queue !== null && queue.paused !== null ? <QueuePausedBanner reason={queue.paused} projectId={project.id} /> : null}
      {queue !== null && queue.paused === null ? <QueueReviewWait queue={queue} /> : null}
      {queue !== null && typeof queue.held === "string" ? <QueueHeld reason={queue.held} /> : null}
      {queue !== null && queue.entries.length > 0 ? (
        <ol className="queue-list">
          {queueRails(queue.entries).map((rail, index) => (
            <li key={queue.entries[index].feature} className="queue-entry" data-queue-entry={queue.entries[index].feature}>
              <QueueEntryRow entry={queue.entries[index]} position={index + 1} projectId={project.id} rail={rail} controls={null} />
            </li>
          ))}
        </ol>
      ) : null}
    </section>
  );
}

// The Queue page across every project: the header, the project picker, and each project's queue.
export function AllQueuesPage({ token, reloads, onRefresh }) {
  return (
    <Loaded key={API_PROJECTS} reloads={reloads} header={() => <PageHeader title="Queue" subtitle="The features each project's server starts in turn" onRefresh={onRefresh} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseProjects} draw={(projects) => (
      <>
        <ProjectSelect projects={projects} projectId={null} section="queue" />
        <AllQueues token={token} projects={projects.filter((project) => project.available !== false)} reloads={reloads} />
      </>
    )} />
  );
}
