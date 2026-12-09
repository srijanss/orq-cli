// The review inbox page. The bearer token is typed in, held in one piece of state and sent as a
// header on each request. A copy is kept in this tab's sessionStorage only, so a refresh does not
// ask again and closing the tab forgets it; it goes nowhere else (no address, no other storage).
// Every string from the API is rendered as text.
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { Shell, usePhone } from "./shell.jsx";
import { StatusPill } from "./badge.jsx";
import { Icon } from "./icons.jsx";
import { Markdown } from "./markdown.jsx";
import { ThemeChoice, ThemeToggle } from "./theme.jsx";
import { UNREACHABLE, authStatus, passkeyBlocker, passkeysAvailable, signInWithPasskey, signOutOfSession } from "./passkey.js";
import { SESSION, actionRequest, controlPath, deleteRequest, get, jsonOrNull, whenSignedOut } from "./api.js";
import { applyUpdate, startWorker } from "./worker.js";
import { currentPath, isPlainLeftClick, migrateLegacyHash, navigate, openRootAtDashboard, subscribeToLocation } from "./router.js";
import { reportConnection } from "./lib/connection.js";
import { LINE_CURSOR, LOG_FILE, MARKED_LINE } from "./lib/logs.js";
import { API_PROJECTS, API_SETTINGS, RUN_ID, featureHref, runHref, safeHttpsLink } from "./lib/paths.js";
import { parseProjects, projectLabel } from "./lib/projects.js";
import { reasonOf } from "./lib/replies.js";
import { parseOrchestrations } from "./lib/runs.js";
import { spanText, validTime } from "./lib/time.js";
import { Confirm } from "./components/dialogs.jsx";
import { Loaded, NotFound } from "./components/loaded.jsx";
import { Moment, useClock } from "./components/moment.jsx";
import { PageHeader } from "./components/page-header.jsx";
import { ProjectSelect } from "./components/project-select.jsx";
import { Unpushed } from "./components/push.jsx";
import { OpenRun } from "./components/run-action.jsx";
import { RUN_STATES, RunState, shownState } from "./components/run-state.jsx";
import { SettingsHead } from "./components/settings.jsx";
import { StepDetail } from "./components/step-detail.jsx";
import { useEveryProject } from "./components/use-every-project.js";
import { stopPlanWatches } from "./components/draft-with-orq.jsx";
import { EnrolPasskey } from "./components/enrol-passkey.jsx";
import { ArchivedPage } from "./pages/archived.jsx";
import { AuditPage } from "./pages/audit.jsx";
import { Dashboard, TodosPage, parseDashboard, setLastProject, useTodo } from "./pages/dashboard.jsx";
import { AllFeaturesPage, FeaturesPage } from "./pages/features.jsx";
import { ProjectSettingsView, parseProjectSettings } from "./pages/project-settings.jsx";
import { API_REVIEWS, ReviewsPage } from "./pages/reviews.jsx";
import { parseTimeline, RunTimeline } from "./pages/run.jsx";
import { AllOrchestrationsPage, OrchestrationList, RunsFilterNote, runningBadge, runsFilter } from "./pages/runs.jsx";
import { PasskeysCard, RotateToken, SessionLimits, SessionsList, SettingsView, SignOutEverywhere, parseSettings } from "./pages/settings.jsx";
import { AllStatsPage, StatsPage } from "./pages/stats.jsx";

// One message for every failed sign-in, so it never says which part failed.
const SIGN_IN_FAILED = "Could not sign in. Check the token and try again.";

// Places the sidebar offers that have no page yet; they say so instead of showing the inbox.
const UNBUILT_DESTINATIONS = ["/projects"];

// A labelled time; nothing at all when the time is missing or odd.
function Stamp({ label, at }) {
  if (validTime(at) === null) return null;
  return (
    <p>
      {label} <Moment at={at} />
    </p>
  );
}

// The failure note is drawn by the sign-in card, so it stays when the card turns to the token.
function PasskeyButton({ onSignedIn, enrolled = true, onAskToken, setFailed }) {
  const go = async () => {
    if (!enrolled) {
      onAskToken();
      return;
    }
    setFailed(false);
    let ok = false;
    try {
      ok = await signInWithPasskey();
    } catch (cancelled) {
      ok = false;
    }
    if (ok) onSignedIn();
    else setFailed(true);
  };
  return (
    <div className="passkey-signin">
      <button type="button" className="primary-button"onClick={go}>
        <Icon name="passkey" size={20} />
        Sign in with a passkey
      </button>
    </div>
  );
}

function TokenPrompt({ message, onToken, passkeys = false, known = false, onPasskey, blocker = null, unreachable = false, onRetry }) {
  const field = useRef(null);
  const [asking, setAsking] = useState(false);
  const [passkeyFailed, setPasskeyFailed] = useState(false);
  const usable = known && blocker === null && passkeysAvailable();
  const submit = () => {
    const typed = field.current.value.trim();
    field.current.value = "";
    if (typed !== "") {
      onToken(typed);
    }
  };
  return (
    <div className="signin-page">
    <div className="signin card">
      <span className="brand">
        <Icon name="logo" size={28} />
        Orq
      </span>
      <div className="signin-divider" role="separator" />
      {unreachable ? (
        <>
          <p role="alert" className="error-text">Can't reach orq. Check that this device is connected to Tailscale, then try again.</p>
          <button type="button" className="primary-button"onClick={onRetry}>
            Retry
          </button>
          <ThemeToggle />
        </>
      ) : (
      <>
      {usable && !asking && (
        <>
          <PasskeyButton onSignedIn={onPasskey} enrolled={passkeys} onAskToken={() => setAsking(true)} setFailed={setPasskeyFailed} />
          <button type="button" className="secondary-button token-instead" onClick={() => setAsking(true)}>
            Use the access token instead
          </button>
        </>
      )}
      {usable && passkeyFailed && <p role="alert" className="error-text">Could not sign in with a passkey.</p>}
      {blocker !== null && <p role="status">{blocker}</p>}
      {(!usable || asking) && (
        <>
          <p>Sign in with token: paste the access token printed by orq serve.</p>
          <label>
            Access token
            <input ref={field} type="password" autoComplete="off" spellCheck={false} aria-label="Access token" onKeyDown={(event) => event.key === "Enter" && submit()} />
          </label>
          <button type="button" className="primary-button"onClick={submit}>
            Sign in
          </button>
        </>
      )}
      <p role="alert" className="error-text">{message}</p>
      <div className="alternatives" />
      <ThemeToggle />
      </>
      )}
    </div>
    </div>
  );
}

// The states a queue entry can be in (SPEC section 7); each wears the same status pill as a run in that
// state, with its own icon, so Next differs from Queued by more than colour. "No longer needed" is neutral.
const QUEUE_STATES = ["running", "paused", "review", "failed", "next", "queued", "waiting", "skipped"];

// A queue entry's state as a status pill that always shows its words. A state the page does not know
// shows as itself, neutral.
function QueueStateBadge({ state }) {
  const known = QUEUE_STATES.includes(state);
  return <StatusPill kind={known ? state : undefined} label={known ? undefined : String(state)} className="queue-state" data-queue-state={state} />;
}

// What a queue entry shows: a feature's start by its name, a queued Resume, Review again or Accept by its label.
function queueName(entry) {
  return typeof entry.label === "string" && entry.label !== "" && entry.kind !== "start" && entry.kind !== undefined ? entry.label : entry.feature;
}

function isQueue(queue) {
  const text = (value) => value === null || typeof value === "string";
  const wait = queue === null || typeof queue !== "object" ? null : queue.waiting_for_review ?? null;
  return queue !== null && typeof queue === "object" && text(queue.paused) && Array.isArray(queue.entries)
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

// What one queue entry's row holds, on a project's queue and on the all-projects one: its marker on the
// timeline with its position, toned by its state; then its name, on the next line its state badge with
// its MR and run links, and its reason under them; and, when given, the controls that reorder and remove it.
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

function parseQueue(data) {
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
function QueueView({ data, control, projectId, push = null }) {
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
          {(queue.waiting_for_review ?? null) !== null ? <QueueReviewWait queue={queue} /> : <p className="muted">{queue.entries.length === 0 ? "Nothing is queued." : "The server starts the next feature when the project's limits and queue hours allow."}</p>}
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
function AllQueuesPage({ token, reloads, onRefresh }) {
  return (
    <Loaded key={API_PROJECTS} reloads={reloads} header={() => <PageHeader title="Queue" subtitle="The features each project's server starts in turn" onRefresh={onRefresh} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseProjects} draw={(projects) => (
      <>
        <ProjectSelect projects={projects} projectId={null} section="queue" />
        <AllQueues token={token} projects={projects.filter((project) => project.available !== false)} reloads={reloads} />
      </>
    )} />
  );
}


// What a project's address shows. Only the Reviews tab is built: its list and reports come from
// the project's own endpoints and stay under the project's address.
function ProjectPage({ token, projectId, projects, path: address, reloads, onRefresh }) {
  // Matched before the features: a feature named "archived" is at /features/archived, never here.
  if (/^\/projects\/[^/]+\/archived$/.test(address)) return <ArchivedPage token={token} projectId={projectId} reloads={reloads} onRefresh={onRefresh} />;
  const features = /^\/projects\/[^/]+(?:\/features(?:\/([^/]+))?)?$/.exec(address);
  if (features !== null) {
    let name = null;
    try {
      name = features[1] === undefined ? null : decodeURIComponent(features[1]);
    } catch (malformed) {
      return <NotFound />;
    }
    return <FeaturesPage token={token} projectId={projectId} projects={projects} name={name} reloads={reloads} onRefresh={onRefresh} />;
  }
  if (/^\/projects\/[^/]+\/settings$/.test(address)) {
    const settingsPath = "/api/projects/" + encodeURIComponent(projectId) + "/settings";
    return (
      <Loaded key={settingsPath} reloads={reloads} header={() => (
        <>
          <PageHeader title="Project settings" subtitle="How this project's runs work, over the machine defaults" onRefresh={onRefresh} actions />
          <ProjectSelect projects={projects} projectId={projectId} section="settings" />
        </>
      )} token={token} path={settingsPath} loading="Loading the project's settings…" parse={parseProjectSettings} draw={(settings) => <ProjectSettingsView settings={settings} path={settingsPath} token={token} projectId={projectId} onChanged={onRefresh} />} />
    );
  }
  if (/^\/projects\/[^/]+\/queue$/.test(address)) {
    const queuePath = "/api/projects/" + encodeURIComponent(projectId) + "/queue";
    return (
      <Loaded key={queuePath} reloads={reloads} header={() => (
        <>
          <PageHeader title="Queue" subtitle="The features the server starts in turn, when the project's limits allow" onRefresh={onRefresh} />
          <ProjectSelect projects={projects} projectId={projectId} section="queue" />
        </>
      )} token={token} path={queuePath} loading="Loading the queue…" parse={parseQueue} draw={(data) => <QueueView key={JSON.stringify(data.queue)} data={data} projectId={projectId} control={data.actions ? { token, projectId, onDone: onRefresh } : null} push={{ token, projectId }} />} />
    );
  }
  if (/^\/projects\/[^/]+\/stats$/.test(address)) {
    return <StatsPage token={token} projectId={projectId} projects={projects} reloads={reloads} onRefresh={onRefresh} />;
  }
  if (/^\/projects\/[^/]+\/orchestrations$/.test(address)) {
    const runsPath = "/api/projects/" + encodeURIComponent(projectId) + "/runs" + runsFilter();
    return (
      <>
        <Loaded key={runsPath} reloads={reloads} header={(state) => (
          <>
            <PageHeader title="Orchestrations" subtitle="Runs and pipeline executions for this project" badge={runningBadge(state.data?.rows)} onRefresh={onRefresh} />
            <ProjectSelect projects={projects} projectId={projectId} section="orchestrations" />
            <RunsFilterNote />
          </>
        )} token={token} path={runsPath} loading="Loading the runs…" parse={parseOrchestrations} draw={(data) => <OrchestrationList runs={data.rows} projectId={projectId} control={data.actions ? { token, projectId, onDone: onRefresh } : null} />} />
      </>
    );
  }
  // A run's page. Its tabs switch in place; a logs address (kept so older links still work) opens the
  // same page on its Logs tab, at that file and line if it names them.
  const logs = /^\/projects\/[^/]+\/orchestrations\/([^/]+)\/logs(?:\/([^/]+)(?:\/after\/([^/]+)(?:\/line\/([^/]+))?)?)?$/.exec(address);
  const timeline = logs !== null ? null : /^\/projects\/[^/]+\/orchestrations\/([^/]+)(?:\/after\/([^/]+))?$/.exec(address);
  if (logs !== null || timeline !== null) {
    let run = null;
    let cursor = null;
    let file = null;
    let line = null;
    let mark = null;
    try {
      if (logs !== null) {
        run = decodeURIComponent(logs[1]);
        file = logs[2] === undefined ? null : decodeURIComponent(logs[2]);
        line = logs[3] === undefined ? null : decodeURIComponent(logs[3]);
        mark = logs[4] === undefined ? null : decodeURIComponent(logs[4]);
      } else {
        run = decodeURIComponent(timeline[1]);
        cursor = timeline[2] === undefined ? null : decodeURIComponent(timeline[2]);
      }
    } catch (malformed) {
      return <NotFound />;
    }
    if (!RUN_ID.test(run) || (cursor !== null && !RUN_ID.test(cursor)) || (file !== null && !LOG_FILE.test(file)) || (line !== null && !LINE_CURSOR.test(line)) || (mark !== null && !MARKED_LINE.test(mark))) return <NotFound />;
    const listPath = "/projects/" + encodeURIComponent(projectId) + "/orchestrations";
    const runPath = listPath + "/" + encodeURIComponent(run);
    const apiRun = "/api/projects/" + encodeURIComponent(projectId) + "/runs/" + encodeURIComponent(run);
    const timelinePath = apiRun + (cursor === null ? "" : "/after/" + encodeURIComponent(cursor));
    const logsAt = { token, reloads, base: apiRun + "/logs", file, cursor: line, mark: mark === null ? null : Number(mark) };
    return (
      <>
        <Loaded key={timelinePath} reloads={reloads} header={(state) => (
          <>
            <PageHeader title="Run" subtitle={run} onRefresh={onRefresh} />
            <ProjectSelect projects={projects} projectId={projectId} section="orchestrations" />
          </>
        )} token={token} path={timelinePath} loading="Loading the run…" parse={parseTimeline} draw={(data) => <RunTimeline key={address} timeline={data} listPath={listPath} runPath={runPath} startTab={logs !== null ? "logs" : "timeline"} projectId={projectId} logs={logsAt} follow={{ token, cursor, base: apiRun }} control={data.remote_actions === true ? { token, projectId, onDone: onRefresh } : null} />} />
      </>
    );
  }
  const match = /^\/projects\/[^/]+\/reviews(?:\/([^/]*))?$/.exec(address);
  if (match === null) return <p>This page is not available yet.</p>;
  if (match[1] !== undefined && !RUN_ID.test(match[1])) return <NotFound />;
  return <ReviewsPage token={token} reloads={reloads} onRefresh={onRefresh} api={"/api/projects/" + encodeURIComponent(projectId) + "/reviews"} listPath={"/projects/" + encodeURIComponent(projectId) + "/reviews"} open={match[1]} projectId={projectId} projects={projects} />;
}

function SignedIn({ token, onSignOut = null, projectId = null, projects = null, todo = null, onTodoChanged = () => {} }) {
  const [reloads, setReloads] = useState(0);
  const hash = useSyncExternalStore(subscribeToLocation, currentPath);
  if (projectId !== null && projects !== null && !projects.some((project) => project.id === projectId)) {
    return <NotFound />;
  }
  if (projectId !== null) {
    return <ProjectPage token={token} projectId={projectId} projects={projects} path={hash} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  if (UNBUILT_DESTINATIONS.some((prefix) => hash === prefix || hash.startsWith(prefix + "/"))) {
    return <p>This page is not available yet.</p>;
  }
  if (hash === "/settings/audit") {
    return (
      <>
        <PageHeader title="Audit" subtitle="Recent remote actions, read only" back={{ path: "/settings", label: "Back to settings" }} onRefresh={() => setReloads(reloads + 1)} />
        <AuditPage reloads={reloads} token={token} />
      </>
    );
  }
  if (hash.startsWith("/settings/")) {
    return <NotFound />;
  }
  if (hash === "/settings") {
    return (
      <>
        <PageHeader title="Settings" subtitle="Global run settings" onRefresh={() => setReloads(reloads + 1)} />
        <div className="settings-page">
          {/* The passkeys are read before the settings; their card is placed lower by the stylesheet. */}
          <PasskeysCard onSignOut={onSignOut} />
          <Loaded key={API_SETTINGS} reloads={reloads} token={token} path={API_SETTINGS} loading="Loading the settings…" parse={parseSettings} draw={(settings) => <SettingsView settings={settings} reloads={reloads} token={token} onChanged={() => { setReloads(reloads + 1); window.dispatchEvent(new Event(SETTINGS_CHANGED)); }} />} />
          <section className="card settings-card settings-audit">
            <SettingsHead icon="doc">Activity</SettingsHead>
            <a className="settings-link" href="/settings/audit" onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate("/settings/audit"); } }}>
              Audit
              <span className="muted">Recent remote actions</span>
              <Icon name="chevronRight" size={18} />
            </a>
          </section>
          <section className="card settings-card settings-appearance">
            <SettingsHead icon="sun">Appearance</SettingsHead>
            <div className="settings-row">
              <span>Theme</span>
              <ThemeChoice />
            </div>
          </section>
          {onSignOut && (
            <section className="card settings-card settings-account">
              <SettingsHead icon="logout">Account</SettingsHead>
              <div className="settings-row">
                <span>Sign out of this browser</span>
                <button type="button" className="secondary-button" data-sign-out onClick={onSignOut}>
                  <Icon name="logout" size={16} />
                  Sign out
                </button>
              </div>
              {token === SESSION && <SignOutEverywhere onSignOut={onSignOut} />}
              {token === SESSION && <SessionLimits token={token} />}
              {token === SESSION && <SessionsList onSignOut={onSignOut} />}
              {token === SESSION && <RotateToken />}
            </section>
          )}
        </div>
      </>
    );
  }
  if (hash === "/dashboard" || hash === "/") {
    return (
      <>
        <Loaded key={API_PROJECTS} reloads={reloads} header={(state) => <PageHeader title="Dashboard" subtitle="Monitor Orq projects and orchestration activity" onRefresh={() => setReloads(reloads + 1)} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseDashboard} draw={({ projects, machine }) => <Dashboard projects={projects} machine={machine} token={token} todo={todo} onTodoChanged={onTodoChanged} />} />
      </>
    );
  }
  if (hash === "/todos") {
    return (
      <Loaded key={API_PROJECTS} reloads={reloads} header={() => <PageHeader title="Todos" subtitle="Ideas waiting for a project" onRefresh={() => { setReloads(reloads + 1); onTodoChanged(); }} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseDashboard} draw={({ projects }) => <TodosPage projects={projects} token={token} todo={todo} onTodoChanged={onTodoChanged} />} />
    );
  }
  if (hash === "/features") {
    return <AllFeaturesPage token={token} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  if (hash === "/queue") {
    return <AllQueuesPage token={token} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  if (hash === "/stats") {
    return <AllStatsPage token={token} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  if (hash === "/orchestrations") {
    return <AllOrchestrationsPage token={token} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  const review = /^\/reviews(?:\/([^/]*))?$/.exec(hash);
  if (review !== null && (review[1] === undefined || RUN_ID.test(review[1]))) {
    return <ReviewsPage token={token} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} api={API_REVIEWS} listPath="/reviews" open={review[1]} showProject />;
  }
  return <NotFound />;
}

// Which project the address names, and the list of projects the sidebar switches between. The list
// is read only inside a project, and a list that cannot be read just hides the switcher.
function Scoped({ token, onSignOut }) {
  const path = useSyncExternalStore(subscribeToLocation, currentPath);
  const [projects, setProjects] = useState(null);
  const match = /^\/projects\/([^/]+)/.exec(path);
  let named = null;
  try {
    named = match ? decodeURIComponent(match[1]) : null;
  } catch (malformed) {
    named = null;
  }
  const inProject = named !== null;
  useEffect(() => {
    if (!inProject) {
      // Leaving the project forgets its list, so the next visit is never judged by an old one.
      setProjects(null);
      return undefined;
    }
    let current = true;
    const controller = new AbortController();
    (async () => {
      try {
        const response = await get(API_PROJECTS, token, controller.signal);
        if (!current) return;
        if (response.status === 401) return;
        const list = response.ok ? parseProjects(await response.json()) : null;
        if (current) setProjects(list);
      } catch (failure) {
        if (current) setProjects(null);
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, inProject]);
  // Outside a project the sidebar dropdown loads the list the first time it is used, so a page
  // that never opens it asks for nothing extra.
  const [menuProjects, setMenuProjects] = useState(null);
  const menuAsked = useRef(false);
  const openSwitcher = () => {
    if (inProject || menuAsked.current) return;
    menuAsked.current = true;
    (async () => {
      try {
        const response = await get(API_PROJECTS, token, undefined);
        if (response.status === 401) return;
        setMenuProjects(response.ok ? parseProjects(await response.json()) : null);
      } catch (failure) {
        menuAsked.current = false;
      }
    })();
  };
  const known = projects !== null && projects.some((project) => project.id === named);
  useEffect(() => {
    if (known) setLastProject(named);
  }, [known, named]);
  // The Todo list, read once for the sidebar's count and the Dashboard and Todos pages; read again after an add,
  // move or delete, when a planning run that drafted a Todo idea ends (see watchPlanRun), and on coming to one of
  // those pages, as each page used to read it on its own. Signing out stops the planning run watches.
  useEffect(() => stopPlanWatches, []);
  const [todoReads, setTodoReads] = useState(0);
  const [seenPath, setSeenPath] = useState(path);
  if (seenPath !== path) {
    setSeenPath(path);
    if (path === "/" || path === "/dashboard" || path === "/todos") setTodoReads((n) => n + 1);
  }
  const todo = useTodo(token, todoReads);
  const todoChanged = () => setTodoReads((n) => n + 1);
  const todoCount = todo !== null && typeof todo === "object" ? todo.items.length : null;
  const [ask, setAsk] = useAskAddress(path);
  const toggle = { open: ask !== null, onToggle: () => setAsk(ask === null ? "" : null) };
  const panel = <AskPanel token={token} path={path} projectId={named} chat={ask} onChat={setAsk} onClose={() => setAsk(null)} />;
  return (
    <Shell projectId={projects === null || known ? named : null} projects={inProject ? projects : menuProjects} onOpenSwitcher={openSwitcher} onSignOut={onSignOut} ask={toggle} panel={panel} todoCount={todoCount}>
      <SignedIn token={token} onSignOut={onSignOut} projectId={named} projects={projects} todo={todo} onTodoChanged={todoChanged} />
    </Shell>
  );
}

// The Ask orq panel's state is in the address: no `ask` closed, `?ask=` the chat list, `?ask=<chat>` that chat.
// A page change drops the query (navigate), so it is written back after every move and the panel stays open.
const ASK_PARAM = "ask";
// Sent on the window when the global settings were changed, so the Ask orq panel reads them again.
const SETTINGS_CHANGED = "orq:settings-changed";
// Sent up to the Ask panel when its parts change size without a render of the conversation: the composer grew or
// shrank, or the panel was fitted to what the screen shows (a keyboard opened or closed).
const ASK_RESIZED = "orq:ask-resized";
const CHAT_ID = /^chat-[A-Za-z0-9_-]{1,64}$/;

function askFromAddress() {
  const value = new URLSearchParams(window.location.search).get(ASK_PARAM);
  if (value === null) return null;
  return CHAT_ID.test(value) ? value : "";
}

function useAskAddress(path) {
  const [ask, setAsk] = useState(askFromAddress);
  useEffect(() => {
    const askParams = new URLSearchParams(window.location.search);
    if (ask === null) askParams.delete(ASK_PARAM);
    else askParams.set(ASK_PARAM, ask);
    const query = askParams.toString();
    const next = window.location.pathname + (query === "" ? "" : "?" + query) + window.location.hash;
    if (next !== window.location.pathname + window.location.search + window.location.hash) window.history.replaceState(window.history.state, "", next);
  }, [ask, path]);
  return [ask, setAsk];
}

// The Ask orq panel: beside the page on desktop, a full-screen sheet on a phone. `chat` is "" for the
// project's chat list or the open chat's id.
function AskPanel({ token, path, projectId, chat, onChat, onClose }) {
  const [about, setAbout] = useState(null);
  // The context of the chat being begun, taken from the page when New chat was pressed, or null.
  const [drafting, setDrafting] = useState(null);
  const [picked, pick] = useAskProject(projectId === null && token === SESSION, token);
  const project = projectId !== null ? projectId : picked.id;
  // The settings are read again after a change on the Settings page, so setting the agent there unlocks the panel.
  const [settingsReads, setSettingsReads] = useState(0);
  useEffect(() => {
    const changed = () => setSettingsReads((reads) => reads + 1);
    window.addEventListener(SETTINGS_CHANGED, changed);
    return () => window.removeEventListener(SETTINGS_CHANGED, changed);
  }, []);
  // On a phone the panel fills what the screen shows (--ask-viewport-*), so an open keyboard keeps the composer just
  // above it; while the page is zoomed it fills the whole window.
  const panel = useRef(null);
  useEffect(() => {
    const viewport = window.visualViewport || null;
    const element = panel.current;
    if (viewport === null || element === null) return undefined;
    const fit = () => {
      if (Math.abs(viewport.scale - 1) > 0.01) {
        element.style.removeProperty("--ask-viewport-height");
        element.style.removeProperty("--ask-viewport-top");
      } else {
        element.style.setProperty("--ask-viewport-height", viewport.height + "px");
        element.style.setProperty("--ask-viewport-top", viewport.offsetTop + "px");
      }
      element.dispatchEvent(new Event(ASK_RESIZED));
    };
    fit();
    viewport.addEventListener("resize", fit);
    viewport.addEventListener("scroll", fit);
    return () => {
      viewport.removeEventListener("resize", fit);
      viewport.removeEventListener("scroll", fit);
    };
  }, []);
  const gate = askGate(useAskRead(API_SETTINGS, token, settingsReads).data);
  // A chat and a draft belong to the project they were opened in: moving to another project's page goes
  // to that project's chat list, and nothing of the last one is drawn or asked of the new one meanwhile.
  const [shown, setShown] = useState(project);
  const moved = project !== shown;
  const open = (chat !== "" || drafting !== null) && !moved && project !== null && token === SESSION;
  const openChat = (id) => {
    setDrafting(null);
    onChat(id);
  };
  useEffect(() => {
    if (!moved) return;
    setShown(project);
    openChat("");
  }, [moved]);
  return (
    <aside ref={panel} className="ask-panel" data-ask-panel aria-label="Ask orq">
      <div className="ask-head">
        {open ? (
          <button type="button" className="ask-back" data-ask-back aria-label="All chats" onClick={() => openChat("")}>
            <Icon name="arrowLeft" size={20} />
          </button>
        ) : null}
        <div className="ask-title">
          <h2>Ask orq</h2>
          {open && about !== null ? <p className="ask-about" data-ask-about>{about}</p> : null}
        </div>
        <button type="button" className="ask-close" data-ask-close aria-label="Close Ask orq" onClick={onClose}>
          <Icon name="close" size={20} />
        </button>
      </div>
      {token !== SESSION ? (
        // A chat's replies can quote the project's files, so only a passkey sign-in reads them.
        <p className="ask-reason" data-ask-passkey>Ask orq needs a passkey sign-in. Sign in with your passkey on this device to read and send chats.</p>
      ) : null}
      {token === SESSION && projectId === null && !open ? <AskProjectPicker picked={picked} onPick={pick} /> : null}
      {project === null || token !== SESSION ? null : drafting !== null && !moved ? (
        <AskDraft token={token} projectId={project} context={drafting} onAbout={setAbout} onOpened={openChat} gate={gate} />
      ) : open ? (
        <AskChat key={project + "\n" + chat} token={token} projectId={project} chatId={chat} onAbout={setAbout} onGone={() => openChat("")} gate={gate} />
      ) : (
        <AskChatList key={project} token={token} projectId={project} onOpen={openChat} onNew={() => setDrafting(projectId === null ? { kind: "project" } : pageContext(path))} gate={gate} />
      )}
    </aside>
  );
}

// Why nothing can be asked here, in place of New chat and the message box, or null: no Ask orq agent set.
function askGate(read) {
  const settings = read !== null && read.settings !== null && typeof read.settings === "object" ? read.settings : null;
  if (settings !== null && settings.remote_actions !== true) {
    return <p className="ask-reason" data-ask-remote-off>Remote actions are off in Settings, so orq can't be asked from here.</p>;
  }
  if (settings !== null && settings.ask_orq_agent === null) {
    return (
      <p className="ask-reason" data-ask-no-agent>
        Set the Ask orq agent in{" "}
        <a href="/settings" data-ask-settings onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate("/settings"); } }}>Settings</a>
        {" "}first.
      </p>
    );
  }
  return null;
}

// Outside a project the panel asks which one, and remembers the answer in this browser.
const ASK_PROJECT_KEY = "orq.ask.project";

function useAskProject(asking, token) {
  const [id, setId] = useState(() => {
    try {
      return localStorage.getItem(ASK_PROJECT_KEY);
    } catch (unavailable) {
      return null;
    }
  });
  const [projects, setProjects] = useState(null);
  useEffect(() => {
    if (!asking || projects !== null) return undefined;
    let current = true;
    (async () => {
      try {
        const response = await get(API_PROJECTS, token, undefined);
        const list = response.ok ? parseProjects(await jsonOrNull(response)) : null;
        if (current) setProjects(list === null ? [] : list);
      } catch (unreachable) {
        if (current) setProjects([]);
      }
    })();
    return () => {
      current = false;
    };
  }, [asking]);
  // A remembered project that is no longer listed is asked again.
  const known = id !== null && (projects === null || projects.some((project) => project.id === id)) ? id : null;
  const pick = (next) => {
    try {
      if (next === null) localStorage.removeItem(ASK_PROJECT_KEY);
      else localStorage.setItem(ASK_PROJECT_KEY, next);
    } catch (unavailable) {
      // Not remembered; it is still used now.
    }
    setId(next);
  };
  return [{ id: known, projects }, pick];
}

function AskProjectPicker({ picked, onPick }) {
  if (picked.id !== null) {
    return (
      <p className="ask-project" data-ask-picked>
        Project: <strong>{picked.id}</strong>
        <button type="button" className="text-button" data-ask-change-project onClick={() => onPick(null)}>Change</button>
      </p>
    );
  }
  if (picked.projects === null) return <p className="muted ask-project" role="status">Loading the projects…</p>;
  if (picked.projects.length === 0) return <p className="muted ask-project">No projects to ask about.</p>;
  return (
    <div className="ask-project ask-projects">
      <p>Which project is this about?</p>
      {picked.projects.map((project) => (
        <button type="button" key={project.id} data-ask-project={project.id} onClick={() => onPick(project.id)}>{projectLabel(project)}</button>
      ))}
    </div>
  );
}

// The context a new chat takes from the page at `path`: its run, its feature, the queue or the project.
function pageContext(path) {
  const named = (pattern) => {
    const match = pattern.exec(path);
    if (match === null) return null;
    try {
      const name = decodeURIComponent(match[1]);
      return name !== "" ? name : null;
    } catch (malformed) {
      return null;
    }
  };
  const run = named(/^\/projects\/[^/]+\/orchestrations\/([^/]+)/);
  if (run !== null && RUN_ID.test(run)) return { kind: "run", target: run };
  const feature = named(/^\/projects\/[^/]+\/features\/([^/]+)/);
  if (feature !== null) return { kind: "feature", target: feature };
  if (/^\/projects\/[^/]+\/queue$/.test(path)) return { kind: "queue" };
  return { kind: "project" };
}

// The header's words for a chat's context: "About run-… · feature", "About the queue", "About <project>".
function aboutText(context, projectId, feature = null) {
  if (context !== null && typeof context === "object") {
    if (context.kind === "run" && typeof context.target === "string") return "About " + context.target + (feature ? " · " + feature : "");
    if (context.kind === "feature" && typeof context.target === "string") return "About " + context.target;
    if (context.kind === "queue") return "About the queue";
  }
  return "About " + projectId;
}

const TROUBLED_RUNS = ["failed", "blocked", "needs_review", "design_files_needed"];

// The first message offered for a new chat about `context` (a run in `state`), or "".
function suggestedMessage(context, state) {
  if (context.kind === "run") {
    if (TROUBLED_RUNS.includes(state)) return "What happened, and what should I do?";
    return state === "running" ? "What is it doing now?" : "";
  }
  if (context.kind === "feature") return "What is the state of this feature?";
  return context.kind === "queue" ? "Why isn't the queue moving?" : "";
}

// Runs `start()` once for `slot`: a call while it runs, or after it gave a chat, gets the same answer; one that gave null or failed is tried again.
function askChatOnce(slot, start) {
  if (slot.current === null) {
    slot.current = start().then(
      (id) => {
        if (id === null) slot.current = null;
        return id;
      },
      (error) => {
        slot.current = null;
        throw error;
      },
    );
  }
  return slot.current;
}

// A chat not made yet: its context, a suggested first message, and Send, which makes the chat and opens it.
function AskDraft({ token, projectId, context, onAbout, onOpened, gate = null }) {
  const runPath = context.kind === "run" ? "/api/projects/" + encodeURIComponent(projectId) + "/runs/" + encodeURIComponent(context.target) : null;
  const { data } = useAskRead(runPath, token, 0);
  const run = data !== null && data.run !== null && typeof data.run === "object" ? data.run : null;
  const feature = run !== null && typeof run.feature === "string" ? run.feature : null;
  const suggestion = suggestedMessage(context, run !== null ? run.state : null);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  // The chat being made, or made: one promise shared by every action that needs it.
  const making = useRef(null);
  // A send still under way when the draft is left (another project, the list) opens nothing when it ends.
  const shown = useRef(true);
  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
    };
  }, []);
  useEffect(() => {
    onAbout(aboutText(context, projectId, feature));
  }, [projectId, context.kind, context.target, feature]);
  // Makes the chat, titled `title`, unless it is made or being made: its id, or null when it is not there.
  const make = (title) =>
    askChatOnce(making, async () => {
      const response = await actionRequest(chatsPath(projectId), token, { title, context });
      if (response.status === 401) return null;
      if (!response.ok) {
        setNote(await reasonOf(response, "The chat could not be made."));
        return null;
      }
      const body = await jsonOrNull(response);
      if (body === null || !isChat(body.chat)) {
        setNote("The chat could not be made.");
        return null;
      }
      return body.chat.id;
    });
  // A read tool from the tools menu, or an action's form, makes the chat titled with its plain name, runs `post` on
  // the chat's path and opens it. A chat that could not be made says why in the draft's note.
  const inNewChat = async (entries, tool, post) => {
    setNote("");
    let chat;
    try {
      const entry = entries.find((known) => known.tool === tool);
      chat = await make(entry === undefined ? tool : entry.title);
    } catch (unreachable) {
      return "The server could not be reached.";
    }
    if (chat === null) return "";
    const reason = await post(chatsPath(projectId, "/" + encodeURIComponent(chat)));
    if (reason === null && shown.current) onOpened(chat);
    return reason;
  };
  const runTool = (tool, args) => inNewChat(askTools(), tool, (chatPath) => postAskTool(chatPath, token, tool, args));
  const runAction = (tool, args) => inNewChat(askActions(), tool, (chatPath) => postAskAction(chatPath, token, tool, args));
  const send = async (text) => {
    setSending(true);
    setNote("");
    try {
      const chat = await make(text);
      if (chat === null) return false;
      const response = await actionRequest(chatsPath(projectId, "/" + encodeURIComponent(chat) + "/messages"), token, { text });
      if (response.status === 401) return false;
      if (!response.ok) {
        setNote(await reasonOf(response, "The message could not be sent."));
        return false;
      }
      if (shown.current) onOpened(chat);
      return true;
    } catch (unreachable) {
      setNote("The server could not be reached.");
      return false;
    } finally {
      setSending(false);
    }
  };
  return (
    <>
      <div className="ask-body" data-ask-draft />
      {gate !== null ? gate : <AskComposer initial={suggestion} sending={sending} note={note} onSend={send} token={token} projectId={projectId} onTool={runTool} onAction={runAction} />}
    </>
  );
}

function chatsPath(projectId, tail = "") {
  return "/api/projects/" + encodeURIComponent(projectId) + "/chats" + tail;
}

function isChat(chat) {
  return chat !== null && typeof chat === "object" && typeof chat.id === "string" && CHAT_ID.test(chat.id) && typeof chat.title === "string";
}

// What a chat is about, in words: the run or feature it names, the queue or the project.
function contextText(context) {
  if (context === null || typeof context !== "object") return "The project";
  if ((context.kind === "run" || context.kind === "feature") && typeof context.target === "string") return context.target;
  return context.kind === "queue" ? "The queue" : "The project";
}

// Reads `path` as JSON while `key` is unchanged: { data, failure } with a reason in failure.
function useAskRead(path, token, key) {
  const [state, setState] = useState({ data: null, failure: null });
  // What was read from one path is never shown for another; a re-read of the same path keeps it meanwhile.
  const read = useRef(path);
  useEffect(() => {
    if (read.current !== path) {
      read.current = path;
      setState({ data: null, failure: null });
    }
    if (path === null) return undefined;
    let current = true;
    const controller = new AbortController();
    (async () => {
      try {
        const response = await get(path, token, controller.signal);
        if (!current) return;
        if (response.status === 401) return;
        if (!response.ok) {
          const reason = await reasonOf(response, "The chats could not be read.");
          if (current) setState({ data: null, failure: reason });
          return;
        }
        const data = await jsonOrNull(response);
        if (current) setState({ data, failure: data === null ? "The chats could not be read." : null });
      } catch (failure) {
        if (current && !controller.signal.aborted) setState({ data: null, failure: "The server could not be reached." });
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [path, token, key]);
  return state;
}

function AskChatList({ token, projectId, onOpen, onNew, gate = null }) {
  const { data, failure } = useAskRead(chatsPath(projectId), token, 0);
  const chats = data !== null && Array.isArray(data.chats) ? data.chats.filter(isChat) : null;
  return (
    <div className="ask-body">
      {gate !== null ? gate : (
        <button type="button" className="primary-button ask-new-chat" data-ask-new onClick={onNew}>
          <Icon name="plus" size={16} />
          New chat
        </button>
      )}
      {failure !== null ? <p role="alert" className="ask-reason">{failure}</p> : null}
      {chats === null ? (failure === null ? <p className="muted" role="status">Loading the chats…</p> : null) : chats.length === 0 ? (
        <p className="muted">No chats yet.</p>
      ) : (
        <ul className="ask-chats" data-ask-chats>
          {chats.map((chat) => (
            <li key={chat.id}>
              <button type="button" data-ask-chat={chat.id} onClick={() => onOpen(chat.id)}>
                <span className="ask-chat-title">
                  {chat.running === true ? <span className="ask-running-dot" data-ask-running title="orq is working" /> : null}
                  {chat.title === "" ? "New chat" : chat.title}
                </span>
                <span className="ask-chat-meta">
                  {contextText(chat.context)}
                  {typeof chat.last_message_at === "string" ? <> · <Moment at={chat.last_message_at} /></> : null}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

// The words a tool call's closed line reads: "Read main.jsx" for a file tool, "Bash: <command>" otherwise.
const FILE_TOOLS = new Set(["Read", "Edit", "Write", "MultiEdit", "NotebookEdit"]);

function toolLabel(item) {
  const name = typeof item.name === "string" ? item.name : "Tool";
  const input = typeof item.input === "string" ? item.input : "";
  if (input === "") return name;
  if (FILE_TOOLS.has(name)) return name + " " + input.split("/").filter((part) => part !== "").pop();
  return name + ": " + input;
}

// Each server-sent event of `body` as { event, data }, comments left out.
async function* serverEvents(body) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, "\n");
    let end = buffer.indexOf("\n\n");
    while (end !== -1) {
      const block = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      end = buffer.indexOf("\n\n");
      let event = "message";
      const data = [];
      for (const line of block.split("\n")) {
        if (line.startsWith("event:")) event = line.slice(6).trim();
        else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
      }
      if (data.length > 0) yield { event, data: data.join("\n") };
    }
  }
}

const STREAM_RETRY_MS = 3000;

// Follows chat `path`'s stream while the chat is open: each item as it comes or changes (by its index), and
// whether a reply runs. A stream that ends is opened again; one the server refuses is not: a 401 signs out,
// any other refusal is told to `onStopped` with the server's reason.
function useChatStream(path, token, onItem, onRunning, onStopped) {
  useEffect(() => {
    const controller = new AbortController();
    let timer = null;
    const follow = async () => {
      try {
        const response = await get(path + "/stream", token, controller.signal);
        if (response.status === 401) return;
        if (!response.ok || response.body === null) {
          const reason = await reasonOf(response, "the server refused them.");
          if (!controller.signal.aborted) onStopped(reason);
          return;
        }
        for await (const { event, data } of serverEvents(response.body)) {
          let parsed = null;
          try {
            parsed = JSON.parse(data);
          } catch (unreadable) {
            parsed = null;
          }
          if (parsed === null || typeof parsed !== "object") continue;
          if (event === "item" && Number.isInteger(parsed.index) && parsed.index >= 0) onItem(parsed.index, parsed.item);
          if (event === "state" && typeof parsed.running === "boolean") onRunning(parsed.running);
        }
      } catch (broken) {
        if (controller.signal.aborted) return;
      }
      if (!controller.signal.aborted) timer = setTimeout(follow, STREAM_RETRY_MS);
    };
    follow();
    return () => {
      controller.abort();
      if (timer !== null) clearTimeout(timer);
    };
  }, [path, token]);
}

// How long orq has been working on the reply, since this page saw it start.
function Elapsed({ since }) {
  useClock();
  return <span className="ask-elapsed">{spanText(Math.max(0, Math.round((Date.now() - since) / 1000)))}</span>;
}

const TURN_ENDS = { failed: "Failed", stopped: "Stopped", interrupted: "Interrupted" };

// The items to draw, with a line after each turn that failed, was stopped or was interrupted, saying why.
function withTurnEnds(items) {
  const drawn = [];
  let turn = null;
  const close = () => {
    if (turn !== null && TURN_ENDS[turn.state] !== undefined) drawn.push({ type: "turn-end", state: turn.state, reason: typeof turn.reason === "string" ? turn.reason : "" });
  };
  items.forEach((item, at) => {
    if (item !== null && typeof item === "object" && item.type === "user") {
      close();
      turn = item;
    }
    drawn.push({ ...item, at });
  });
  close();
  return drawn;
}

// Keeps the conversation (the panel's only scroller) at its newest item each time `changes` change, unless the person
// scrolled up. A tool card, proposal card or refusal added once the chat is `ready` (first read) is followed only until
// its top reaches the top of the conversation (below its scroll-padding-top), so a tall one is seen from its start; it
// stays so until the person scrolls or sends another message.
function usePinnedToEnd(changes, ready = true) {
  const ref = useRef(null);
  const pinned = useRef(true);
  // Where this hook last put the conversation, so its own scroll is not taken for the person's.
  const shown = useRef(null);
  // The newest card and the number of the person's messages when last drawn; undefined until the chat is ready.
  const seen = useRef(undefined);
  // The card followed only as far as its top, or null.
  const held = useRef(null);
  // Takes a position this hook did not set for the person's own scroll.
  const look = (element) => {
    if (shown.current !== null && Math.abs(element.scrollTop - shown.current) <= 1) return;
    shown.current = null;
    held.current = null;
    pinned.current = element.scrollHeight - element.scrollTop - element.clientHeight <= 24;
  };
  // Puts a followed conversation at its end, or at the held card's top when that comes first.
  const follow = (element) => {
    if (held.current !== null && !held.current.isConnected) held.current = null;
    if (!pinned.current && held.current === null) return;
    let target = element.scrollHeight;
    if (held.current !== null) {
      const pad = parseFloat(getComputedStyle(element).scrollPaddingTop) || 0;
      const top = held.current.getBoundingClientRect().top - element.getBoundingClientRect().top - pad;
      target = Math.min(target, element.scrollTop + top);
    }
    element.scrollTop = target;
    shown.current = element.scrollTop;
  };
  useEffect(() => {
    const element = ref.current;
    if (element === null) return undefined;
    const scrolled = () => look(element);
    element.addEventListener("scroll", scrolled, { passive: true });
    // The conversation gets shorter as the composer grows or the keyboard opens: a followed one stays followed, and
    // that change is not the person scrolling. The panel says so at once (ASK_RESIZED); the observer catches the rest.
    const resized = () => {
      if (shown.current !== null) look(element);
      follow(element);
    };
    const panel = element.closest("[data-ask-panel]");
    if (panel !== null) panel.addEventListener(ASK_RESIZED, resized);
    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(resized) : null;
    if (observer !== null) observer.observe(element);
    return () => {
      element.removeEventListener("scroll", scrolled);
      if (panel !== null) panel.removeEventListener(ASK_RESIZED, resized);
      if (observer !== null) observer.disconnect();
    };
  }, []);
  useLayoutEffect(() => {
    const element = ref.current;
    if (element === null) return;
    // A scroll whose event has not come yet still counts.
    if (shown.current !== null) look(element);
    const cards = element.querySelectorAll("[data-ask-tool-card], [data-ask-proposal], [data-ask-refused]");
    const card = cards.length === 0 ? null : cards[cards.length - 1];
    const asked = element.querySelectorAll("[data-ask-item=user]").length;
    const was = seen.current;
    const following = pinned.current || held.current !== null;
    if (ready) seen.current = { card, asked };
    if (was !== undefined && asked !== was.asked) held.current = null;
    if (following && was !== undefined && card !== null && card !== was.card) held.current = card;
    follow(element);
  }, changes);
  return ref;
}

// Puts `item` at `index` in `list` itself, filling any gap before it with null.
function place(list, index, item) {
  while (list.length < index) list.push(null);
  list[index] = item;
}

// `items` with `item` at `index`, as a new list.
function placed(items, index, item) {
  const next = [...items];
  place(next, index, item);
  return next;
}

function AskChat({ token, projectId, chatId, onAbout, onGone, gate = null }) {
  const path = chatsPath(projectId, "/" + encodeURIComponent(chatId));
  const [reads, setReads] = useState(0);
  const { data, failure } = useAskRead(path, token, reads);
  const [sending, setSending] = useState(false);
  const [sendNote, setSendNote] = useState("");
  const [items, setItems] = useState([]);
  // Whether `items` hold the chat's first read yet: cards already in it are history, not new.
  const [read, setRead] = useState(false);
  const [running, setRunning] = useState(false);
  const [since, setSince] = useState(() => Date.now());
  const [stopping, setStopping] = useState("idle");
  const [stopNote, setStopNote] = useState("");
  // Why the live updates stopped, or "" while they follow the chat.
  const [streamNote, setStreamNote] = useState("");
  const [deleting, setDeleting] = useState("idle");
  const [deleteNote, setDeleteNote] = useState("");
  const chat = data !== null && isChat(data.chat) ? data.chat : null;
  const working = (next) => {
    setRunning((was) => {
      if (next && !was) setSince(Date.now());
      return next;
    });
  };
  // The read and the stream race: each stream event is numbered, and a read answers for the moment it was
  // asked, so what the stream said after that moment stays over the read's older answer.
  const heard = useRef({ count: 0, items: new Map(), running: null, runningAt: 0, readAt: 0 });
  useEffect(() => {
    heard.current.readAt = heard.current.count;
  }, [path, reads]);
  useEffect(() => {
    if (data === null) return;
    const stream = heard.current;
    // One copy of the read, with every newer streamed item put into it.
    const next = Array.isArray(data.items) ? [...data.items] : [];
    stream.items.forEach(({ item, at }, index) => {
      if (at > stream.readAt) place(next, index, item);
    });
    setItems(next);
    setRead(true);
    working(stream.runningAt > stream.readAt ? stream.running : data.running === true);
  }, [data]);
  useChatStream(path, token, (index, item) => {
    const stream = heard.current;
    stream.count += 1;
    stream.items.set(index, { item, at: stream.count });
    setItems((all) => placed(all, index, item));
  }, (running) => {
    const stream = heard.current;
    stream.count += 1;
    stream.running = running;
    stream.runningAt = stream.count;
    working(running);
  }, setStreamNote);
  useEffect(() => {
    onAbout(chat === null ? null : aboutText(chat.context, projectId));
  }, [chat === null ? null : chat.id]);
  const stop = async () => {
    setStopping("sending");
    setStopNote("");
    try {
      const response = await actionRequest(path + "/stop", token, {});
      if (response.status === 401) return;
      if (!response.ok) setStopNote(await reasonOf(response, "The reply could not be stopped."));
      else setReads((n) => n + 1);
    } catch (unreachable) {
      setStopNote("The server could not be reached.");
    }
    setStopping("idle");
  };
  const remove = async () => {
    setDeleting("sending");
    setDeleteNote("");
    try {
      const response = await deleteRequest(path, token, {});
      if (response.status === 401) return;
      if (response.ok) {
        onGone();
        return;
      }
      setDeleteNote(await reasonOf(response, "The chat could not be deleted."));
    } catch (unreachable) {
      setDeleteNote("The server could not be reached.");
    }
    setDeleting("idle");
  };
  // Sends a message; true when the server took it.
  const send = async (text) => {
    setSending(true);
    setSendNote("");
    try {
      const response = await actionRequest(path + "/messages", token, { text });
      if (response.status === 401) return false;
      if (!response.ok) {
        setSendNote(await reasonOf(response, "The message could not be sent."));
        return false;
      }
      setReads((n) => n + 1);
      return true;
    } catch (unreachable) {
      setSendNote("The server could not be reached.");
      return false;
    } finally {
      setSending(false);
    }
  };
  // Posts to the chat's route `tail` (a proposal's confirm or dismiss): null when the server took it,
  // otherwise what to say. A confirm takes the action as this person, with the passkey step-up it needs.
  const decide = async (tail, fallback) => {
    try {
      const response = await actionRequest(path + tail, token, {});
      if (response.status === 401) return null;
      const reason = response.ok ? null : await reasonOf(response, fallback);
      setReads((n) => n + 1);
      return reason;
    } catch (unreachable) {
      return "The server could not be reached.";
    }
  };
  // Taps a suggested chip: its proposal card (or its refusal, shown on the chip) comes with the next read.
  // null when there is nothing more to say, otherwise why the tap was not taken.
  const tapChip = async (chip) => {
    try {
      const response = await actionRequest(path + "/chips/" + encodeURIComponent(chip) + "/tap", token, {});
      if (response.status === 401) return null;
      const reason = response.ok || response.status === 422 ? null : await reasonOf(response, "The suggestion could not be proposed.");
      setReads((n) => n + 1);
      return reason;
    } catch (unreachable) {
      return "The server could not be reached.";
    }
  };
  const actions = { decide, tapChip, projectId };
  // Runs a read tool from the tools menu; its card shows on the next read.
  const runTool = async (tool, args) => {
    const reason = await postAskTool(path, token, tool, args);
    setReads((n) => n + 1);
    return reason;
  };
  // Proposes an action from its form; its card shows on the next read.
  const runAction = async (tool, args) => {
    const reason = await postAskAction(path, token, tool, args);
    setReads((n) => n + 1);
    return reason;
  };
  const conversation = usePinnedToEnd([items, running], read);
  const greyed = askGreyedChips(items);
  return (
    <>
      <div className="ask-body" data-ask-conversation ref={conversation}>
        {failure !== null ? <p role="alert" className="ask-reason">{failure}</p> : null}
        {withTurnEnds(items).map((item, at) => (
          <AskItem key={at} item={item} place={chatId + "\n" + item.at} actions={actions} greyed={greyed[item.at] === true} />
        ))}
        {running ? (
          <div className="ask-working" data-ask-working role="status">
            <span>orq is working · <Elapsed since={since} /></span>
            {stopping === "idle" ? <button type="button" className="danger-button" data-ask-stop onClick={() => setStopping("asking")}><Icon name="stop" size={16} />Stop</button> : null}
          </div>
        ) : null}
        {running && stopping !== "idle" ? (
          <Confirm question="Stop orq's reply?" detail="What it has done so far stays." answer="Yes, stop" tone="danger" busy={stopping === "sending"} onConfirm={stop} onCancel={() => setStopping("idle")} />
        ) : null}
        {stopNote !== "" ? <p role="alert" className="ask-reason">{stopNote}</p> : null}
        {streamNote !== "" ? <p role="status" className="ask-reason" data-ask-stream-note>{"Live updates stopped: " + streamNote}</p> : null}
        {chat !== null ? (
          <div className="ask-chat-actions">
            {deleting === "idle" ? <button type="button" className="danger-button" data-ask-delete onClick={() => setDeleting("asking")}>Delete chat</button> : null}
            {deleting !== "idle" ? (
              <Confirm question="Delete this chat?" detail="Its messages go too." answer="Yes, delete" tone="danger" busy={deleting === "sending"} onConfirm={remove} onCancel={() => setDeleting("idle")} />
            ) : null}
            {deleteNote !== "" ? <p role="alert" className="ask-reason">{deleteNote}</p> : null}
          </div>
        ) : null}
      </div>
      {gate !== null ? gate : <AskComposer sending={sending} note={sendNote} onSend={send} busy={running ? "orq is working on a reply. Wait for it, or stop it." : null} token={token} projectId={projectId} onTool={runTool} onAction={runAction} />}
    </>
  );
}

// The message box: a text area and Send. `busy` is why it can't be used now, or null.
// On desktop Enter sends and Shift+Enter is a new line; on a phone Enter is a new line and the button sends.
// The box grows with its text up to 8 lines (its max-height), then scrolls.
// The Tools button beside it opens the tools menu; `onTool(tool, arguments)` runs a read tool, true when it ran.
// An action picked there opens its form above the box; `onAction(tool, arguments)` proposes it: null once its card is
// in the chat, otherwise what to say.
function AskComposer({ sending, note, onSend, busy = null, initial = "", token = null, projectId = null, onTool = null, onAction = null }) {
  const [text, setText] = useState(initial);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [toolNote, setToolNote] = useState("");
  // The action whose form is open, or null.
  const [action, setAction] = useState(null);
  // A `/` typed first opens the menu narrowed to what follows it, until Escape closes it for that text.
  const [slashClosed, setSlashClosed] = useState(false);
  const typedQuery = onTool === null || slashClosed ? null : askToolsQuery(text);
  const query = typedQuery !== null ? typedQuery : toolsOpen ? "" : null;
  // The Tools button: a menu closed from inside it gives the focus back here (`refocus`).
  const tools = useRef(null);
  const closeTools = (refocus = false) => {
    setToolsOpen(false);
    setSlashClosed(true);
    if (refocus === true && tools.current !== null) tools.current.focus();
  };
  // A tool or action picked in the menu that holds the focus closes it: the focus goes back to the Tools button first,
  // so it is not left on the page once the menu is gone.
  const refocusFromMenu = () => {
    const own = wrap.current === null ? null : wrap.current.querySelector("[data-ask-tools-menu]");
    if (own !== null && own.contains(document.activeElement) && tools.current !== null) tools.current.focus();
  };
  const runTool = async (tool, args) => {
    refocusFromMenu();
    // The `/` and what followed it named the tool; they are not a message.
    if (typedQuery !== null) setText("");
    setToolsOpen(false);
    setToolNote("");
    if (onTool === null) return;
    const reason = await onTool(tool, args);
    if (reason !== null) setToolNote(reason);
  };
  const openAction = (entry) => {
    refocusFromMenu();
    if (typedQuery !== null) setText("");
    setToolsOpen(false);
    setToolNote("");
    setAction(entry);
  };
  // A suggestion that comes later fills the box only while the person hasn't typed in it.
  const typed = useRef(false);
  useEffect(() => {
    if (!typed.current) setText(initial);
  }, [initial]);
  const phone = usePhone();
  const box = useRef(null);
  // The composer and its menu: a press outside it closes the tools menu.
  const wrap = useRef(null);
  useLayoutEffect(() => {
    const area = box.current;
    if (area === null) return;
    const was = area.style.height;
    area.style.height = "auto";
    area.style.height = area.scrollHeight + (area.offsetHeight - area.clientHeight) + "px";
    if (area.style.height !== was) area.dispatchEvent(new Event(ASK_RESIZED, { bubbles: true }));
  }, [text]);
  const submit = async () => {
    if (text.trim() === "" || sending || busy !== null) return;
    if (await onSend(text)) setText("");
  };
  const key = (event) => {
    if (event.key !== "Enter" || event.shiftKey || phone || event.nativeEvent.isComposing) return;
    event.preventDefault();
    submit();
  };
  // The tools menu and an action's form open above the composer row, never taller than the room between the panel's
  // head and the row (--ask-room, less a small gap), measured when one opens, as the box grows and on resize.
  const row = useRef(null);
  const raised = query !== null || (action !== null && onAction !== null);
  useLayoutEffect(() => {
    if (!raised) return undefined;
    const measure = () => {
      const own = wrap.current;
      const panel = own === null ? null : own.closest("[data-ask-panel]");
      const head = panel === null ? null : panel.querySelector(".ask-head");
      if (own === null || row.current === null || head === null) return;
      const room = row.current.getBoundingClientRect().top - head.getBoundingClientRect().bottom - 12;
      own.style.setProperty("--ask-room", Math.max(0, Math.floor(room)) + "px");
    };
    measure();
    const viewport = window.visualViewport || null;
    window.addEventListener("resize", measure);
    if (viewport !== null) viewport.addEventListener("resize", measure);
    return () => {
      window.removeEventListener("resize", measure);
      if (viewport !== null) viewport.removeEventListener("resize", measure);
    };
  }, [raised, text]);
  return (
    <div ref={wrap} className="ask-composer-wrap">
      {note !== "" ? <p role="alert" className="ask-reason">{note}</p> : null}
      {toolNote !== "" ? <p role="alert" className="ask-reason" data-ask-tool-note>{toolNote}</p> : null}
      {busy !== null ? <p className="ask-reason" data-ask-box-reason>{busy}</p> : null}
      <div className="ask-composer-anchor">
        {action !== null && onAction !== null ? (
          <div className="ask-raised ask-action-sheet" data-ask-action-sheet>
            <AskActionForm key={action.tool} entry={action} token={token} projectId={projectId} onSubmit={onAction} onClose={() => setAction(null)} />
          </div>
        ) : null}
        {query !== null ? <AskToolsMenu token={token} projectId={projectId} query={query} onRun={runTool} onClose={closeTools} area={wrap} input={box} focusMenu={typedQuery === null} onAction={onAction === null ? null : openAction} /> : null}
        <div ref={row} className="ask-composer" data-ask-composer>
          <button ref={tools} type="button" data-ask-tools-button aria-haspopup="listbox" aria-expanded={query !== null ? "true" : "false"} disabled={onTool === null} onClick={() => { if (query !== null) closeTools(); else setToolsOpen(true); }}><Icon name="sliders" size={16} />Tools</button>
          <textarea ref={box} data-ask-input aria-label="Message orq" rows={1} value={text} disabled={sending || busy !== null} onKeyDown={key} onChange={(event) => { typed.current = true; setSlashClosed(false); setText(event.target.value); }} />
          <button type="button" className="primary-button" data-ask-send disabled={sending || busy !== null || text.trim() === ""} onClick={submit}>Send</button>
        </div>
      </div>
    </div>
  );
}

// The read tools the composer's tools menu offers, in its groups and order: each one's name on the server, its plain
// name, and the argument it asks for first ("run" or "feature"), or null when it runs at once. The proposal tools are
// the menu's Actions group, `askActions()`, which open a form instead.
function askTools() {
  return [
    { group: "Status", tool: "queue_list", title: "Queue", needs: null },
    { group: "Status", tool: "server_status", title: "Server status", needs: null },
    { group: "Status", tool: "mcp_versions", title: "MCP versions", needs: null },
    { group: "Status", tool: "list_features", title: "Features", needs: null },
    { group: "Status", tool: "get_feature", title: "Feature", needs: "feature" },
    { group: "Todos", tool: "list_todos", title: "Todos", needs: null },
    { group: "Runs", tool: "list_runs", title: "Runs", needs: null },
    { group: "Runs", tool: "get_run", title: "Run", needs: "run" },
    { group: "Runs", tool: "explain_run", title: "Explain run", needs: "run" },
    { group: "Runs", tool: "run_setup", title: "Run setup", needs: "run" },
    { group: "Review", tool: "list_review_findings", title: "Review findings", needs: "run" },
    { group: "Review", tool: "reviews_waiting", title: "Reviews waiting", needs: null },
    { group: "Storage", tool: "storage_status", title: "Storage", needs: null },
  ];
}

// The proposal tools the tools menu's Actions group offers, in the server's order: each one's name on the server, its
// plain name and the fields its form asks for, each with its `kind` ("run" or "feature", picked from the project's;
// "text", "long", "list" of names, or "flag") and whether it is `required`. A submitted form makes the same proposal
// card the agent would, which still waits for Confirm.
function askActions() {
  const field = (name, label, kind, required = true) => ({ name, label, kind, required });
  const run = field("run", "Run", "run");
  const branch = field("branch", "Branch", "text");
  return [
    { group: "Actions", tool: "propose_run_resume", title: "Resume run", fields: [run, field("answer", "Answer", "long")] },
    { group: "Actions", tool: "propose_queue_add", title: "Add to queue", fields: [field("features", "Features", "list")] },
    { group: "Actions", tool: "propose_run_stop", title: "Stop run", fields: [run] },
    { group: "Actions", tool: "propose_queue_remove", title: "Remove from queue", fields: [field("feature", "Feature", "feature")] },
    { group: "Actions", tool: "propose_queue_pause", title: "Pause queue", fields: [] },
    { group: "Actions", tool: "propose_queue_resume", title: "Resume queue", fields: [] },
    {
      group: "Actions",
      tool: "propose_draft",
      title: "New draft",
      fields: [
        field("name", "Name", "text"),
        field("description", "Description", "long"),
        field("dependsOn", "Depends on", "list", false),
        field("targetFiles", "Target files", "list", false),
        field("testFile", "Test file", "text", false),
        field("parallelizable", "Parallelizable", "flag", false),
      ],
    },
    { group: "Actions", tool: "propose_approve", title: "Approve drafts", fields: [field("features", "Drafts", "list"), field("queue", "Also add them to the queue", "flag", false)] },
    { group: "Actions", tool: "propose_ledger_remove", title: "Remove from ledger", fields: [field("feature", "Feature", "feature")] },
    { group: "Actions", tool: "propose_worktree_remove", title: "Remove worktree", fields: [branch] },
    { group: "Actions", tool: "propose_worktree_clean", title: "Clean worktree", fields: [branch] },
    { group: "Actions", tool: "propose_mcp_sync", title: "Sync MCP", fields: [field("mcp", "MCP server", "text")] },
  ];
}

// The actions whose plain name or server name holds `query`, in the menu's order; all of them for "".
function askActionsShown(query) {
  const wanted = query.trim().toLowerCase();
  return askActions().filter((entry) => wanted === "" || entry.title.toLowerCase().includes(wanted) || entry.tool.includes(wanted));
}

// The arguments action `entry`'s form sends for the `values` typed in it: texts trimmed, a list split at commas and
// new lines, a flag only when ticked, and an optional field left empty not sent. `missing` names the first required
// field left empty, and then there are no arguments.
function askActionArguments(entry, values) {
  const args = {};
  for (const field of entry.fields) {
    const value = values[field.name];
    if (field.kind === "flag") {
      if (value === true) args[field.name] = true;
      continue;
    }
    const text = typeof value === "string" ? value.trim() : "";
    const given = field.kind === "list" ? text.split(/[,\n]/).map((part) => part.trim()).filter((part) => part !== "") : text;
    if (given.length === 0) {
      if (field.required) return { arguments: null, missing: field.label };
      continue;
    }
    args[field.name] = given;
  }
  return { arguments: args, missing: null };
}

// What follows a `/` typed first in the message box, which opens the tools menu narrowed to it; null for any other
// text (a `/` later in a message, or a message going on past a space), which is plain text.
function askToolsQuery(text) {
  const typed = /^\/(\S*)$/.exec(text);
  return typed === null ? null : typed[1];
}

// The tools whose plain name or server name holds `query`, in the menu's order; all of them for "".
function askToolsShown(query) {
  const wanted = query.trim().toLowerCase();
  return askTools().filter((entry) => wanted === "" || entry.title.toLowerCase().includes(wanted) || entry.tool.includes(wanted));
}

// What a key pressed while the tools menu is open does to it: "close", "down", "up" or "pick", or null when the key
// is not the menu's. Only keys pressed inside one of `owners`, the message box and the menu itself (a missing one is
// null), are: Escape or Enter in another dialog or on another control, the composer's Send and Tools buttons too,
// stays theirs.
function askMenuKey(event, owners) {
  if (!owners.some((owner) => owner !== null && owner.contains(event.target))) return null;
  if (event.key === "Escape") return "close";
  if (event.key === "ArrowDown") return "down";
  if (event.key === "ArrowUp") return "up";
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) return "pick";
  return null;
}

// The tools menu above the composer: the read tools by group, then the Actions group, narrowed by `query`. Up and
// Down move, Enter picks and Escape closes, for keys pressed in the message box `input` holds or in the menu itself
// (they are taken first, so the message box under them keeps its text); a press outside the composer `area` holds
// closes the menu. With `focusMenu` (opened from the Tools button) the menu takes the focus, and Escape in it asks
// `onClose(true)` to give the focus back. A tool that needs a run or a feature asks for it here, in the same list;
// one that doesn't runs at once through `onRun(tool, arguments)`. An action opens its form through `onAction(entry)`;
// without `onAction` no action is listed.
function AskToolsMenu({ token, projectId, query, onRun, onClose, area = null, input = null, focusMenu = false, onAction = null }) {
  const tools = [...askToolsShown(query), ...(onAction === null ? [] : askActionsShown(query))];
  // The tool waiting for its argument, or null while the tools are listed.
  const [asking, setAsking] = useState(null);
  const [active, setActive] = useState(0);
  const menu = useRef(null);
  useEffect(() => {
    setAsking(null);
    setActive(0);
  }, [query]);
  useEffect(() => {
    if (focusMenu && menu.current !== null) menu.current.focus();
  }, []);
  const pick = (entry) => {
    setActive(0);
    if (entry.fields !== undefined) onAction(entry);
    else if (entry.needs === null) onRun(entry.tool, {});
    else setAsking(entry);
  };
  useEffect(() => {
    const onKeyDown = (event) => {
      const action = askMenuKey(event, [input === null ? null : input.current, menu.current]);
      if (action === null) return;
      event.preventDefault();
      event.stopPropagation();
      // The options shown now: the tools, or the runs or features a picker lists.
      const options = menu.current === null ? [] : [...menu.current.querySelectorAll("[role=option]")];
      if (action === "close") onClose(menu.current !== null && menu.current.contains(event.target));
      else if (action === "pick") {
        if (options[active] !== undefined) options[active].click();
      } else {
        const last = Math.max(options.length - 1, 0);
        setActive((at) => (action === "down" ? Math.min(at + 1, last) : Math.max(at - 1, 0)));
      }
    };
    // A press anywhere outside the composer closes the menu.
    const onPointerDown = (event) => {
      const own = area === null ? null : area.current;
      if (own !== null && !own.contains(event.target)) onClose();
    };
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  });
  // The option picked with the keys scrolls into view inside the menu (the first one shows the menu's top too).
  useEffect(() => {
    const list = menu.current;
    if (list === null) return;
    const option = list.querySelectorAll("[role=option]")[active];
    if (option === undefined) return;
    if (active === 0) {
      list.scrollTop = 0;
      return;
    }
    const box = list.getBoundingClientRect();
    const spot = option.getBoundingClientRect();
    if (spot.top < box.top) list.scrollTop -= box.top - spot.top;
    else if (spot.bottom > box.bottom) list.scrollTop += spot.bottom - box.bottom;
  }, [active, asking]);
  const choose = (name) => (argument) => onRun(asking.tool, { [name]: argument });
  return (
    <div ref={menu} className="project-list dropdown-list ask-raised" data-ask-tools-menu tabIndex={-1}>
      {asking !== null && asking.needs === "run" ? <AskRunPicker token={token} projectId={projectId} title={asking.title} active={active} onActive={setActive} onPick={choose("run")} /> : null}
      {asking !== null && asking.needs === "feature" ? <AskFeaturePicker token={token} projectId={projectId} title={asking.title} active={active} onActive={setActive} onPick={choose("name")} /> : null}
      {asking === null ? (
        <ul role="listbox" aria-label="Tools" style={{ margin: 0, padding: 0, listStyle: "none" }}>
          {tools.length === 0 ? <li role="presentation" className="ask-chat-meta">No tool matches.</li> : null}
          {tools.map((entry, at) => (
            <li key={entry.tool} role="presentation">
              {at === 0 || tools[at - 1].group !== entry.group ? <p className="ask-chat-meta" data-ask-tools-group>{entry.group}</p> : null}
              <button type="button" role="option" tabIndex={-1} data-ask-tool={entry.tool} aria-selected={at === active ? "true" : "false"} onMouseEnter={() => setActive(at)} onClick={() => pick(entry)}>{entry.title}</button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

// `runs` with the failed and blocked ones first, each part in the order given.
function askRunsFirst(runs) {
  const troubled = (run) => run.state === "failed" || run.state === "blocked";
  return [...runs.filter(troubled), ...runs.filter((run) => !troubled(run))];
}

// Reads `path` for the pickers while `path` is unchanged: the rows `pickRows(body)` gives, null while reading, or
// a reason in `failure`.
function useAskPickerRows(path, token, pickRows) {
  const [state, setState] = useState({ rows: null, failure: null });
  useEffect(() => {
    let current = true;
    const controller = new AbortController();
    setState({ rows: null, failure: null });
    (async () => {
      try {
        const response = await get(path, token, controller.signal);
        if (!current || response.status === 401) return;
        const body = response.ok ? await jsonOrNull(response) : null;
        if (!current) return;
        const rows = body === null ? null : pickRows(body);
        setState(rows === null ? { rows: null, failure: "The list could not be read." } : { rows, failure: null });
      } catch (unreachable) {
        if (current && !controller.signal.aborted) setState({ rows: null, failure: "The server could not be reached." });
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [path, token]);
  return state;
}

// The rows a picker lists, each a button the tools menu's keys move over.
function AskPickerRows({ title, label, rows, failure, active, onActive, onPick, empty, data }) {
  return (
    <ul role="listbox" aria-label={label} style={{ margin: 0, padding: 0, listStyle: "none" }} {...data}>
      <li role="presentation"><p className="ask-chat-meta">{title}: {label}</p></li>
      {failure !== null ? <li role="presentation" className="ask-reason">{failure}</li> : null}
      {failure === null && rows === null ? <li role="presentation" className="ask-chat-meta">Reading…</li> : null}
      {rows !== null && rows.length === 0 ? <li role="presentation" className="ask-chat-meta">{empty}</li> : null}
      {(rows || []).map((row, at) => (
        <li key={row.id} role="presentation">
          <button type="button" role="option" tabIndex={-1} data-ask-picker-choice={row.id} aria-selected={at === active ? "true" : "false"} onMouseEnter={() => onActive(at)} onClick={() => onPick(row.id)}>{row.label}</button>
        </li>
      ))}
    </ul>
  );
}

// The rows a run picker lists for the project's runs `body`, the failed and blocked ones first; null when it holds
// no runs list.
function askRunRows(body) {
  if (!Array.isArray(body.runs)) return null;
  const runs = body.runs.filter((run) => run !== null && typeof run === "object" && typeof run.run_id === "string");
  return askRunsFirst(runs).map((run) => ({
    id: run.run_id,
    label: (typeof run.feature === "string" && run.feature !== "" ? run.feature + " · " : "") + run.run_id + (typeof run.state === "string" ? " · " + run.state : ""),
  }));
}

// The rows a feature picker lists for the project's features `body`; null when it holds no features list.
function askFeatureRows(body) {
  if (!Array.isArray(body.features)) return null;
  return body.features
    .filter((feature) => feature !== null && typeof feature === "object" && typeof feature.name === "string")
    .map((feature) => ({ id: feature.name, label: feature.name + (typeof feature.status === "string" ? " · " + feature.status : "") }));
}

// Asks which run a tool is for: the project's recent runs, the failed and blocked ones first.
function AskRunPicker({ token, projectId, title, active, onActive, onPick }) {
  const { rows, failure } = useAskPickerRows("/api/projects/" + encodeURIComponent(projectId) + "/runs?limit=20", token, askRunRows);
  return <AskPickerRows title={title} label="Which run?" rows={rows} failure={failure} active={active} onActive={onActive} onPick={onPick} empty="This project has no runs." data={{ "data-ask-run-picker": "" }} />;
}

// Asks which feature a tool is for: the project's features, as its ledger lists them.
function AskFeaturePicker({ token, projectId, title, active, onActive, onPick }) {
  const { rows, failure } = useAskPickerRows("/api/projects/" + encodeURIComponent(projectId) + "/features", token, askFeatureRows);
  return <AskPickerRows title={title} label="Which feature?" rows={rows} failure={failure} active={active} onActive={onActive} onPick={onPick} empty="This project has no features." data={{ "data-ask-feature-picker": "" }} />;
}

// The form of action `entry` (a proposal tool) above the message box: its fields, then Propose, which makes the same
// proposal card the agent would through `onSubmit(tool, arguments)`, and Cancel. A proposal refused when it is made
// shows its refusal here and stores nothing; one made closes the form, its card waiting in the chat for Confirm.
function AskActionForm({ entry, token, projectId, onSubmit, onClose }) {
  const [values, setValues] = useState({});
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const set = (name) => (value) => setValues((was) => ({ ...was, [name]: value }));
  const submit = async () => {
    if (sending) return;
    const made = askActionArguments(entry, values);
    if (made.arguments === null) {
      setNote(made.missing + " is needed.");
      return;
    }
    setSending(true);
    setNote("");
    const reason = await onSubmit(entry.tool, made.arguments);
    setSending(false);
    if (reason === null) onClose();
    else setNote(reason);
  };
  const wide = { display: "block", width: "100%", boxSizing: "border-box" };
  const input = (field) => {
    const value = values[field.name];
    const text = typeof value === "string" ? value : "";
    const typed = (event) => set(field.name)(event.target.value);
    if (field.kind === "run") return <AskActionRun token={token} projectId={projectId} field={field} value={text} onChange={set(field.name)} />;
    if (field.kind === "feature") return <AskActionFeature token={token} projectId={projectId} field={field} value={text} onChange={set(field.name)} />;
    if (field.kind === "long") return <textarea data-ask-action-field={field.name} rows={4} style={wide} value={text} onChange={typed} />;
    if (field.kind === "flag") return <input type="checkbox" data-ask-action-field={field.name} checked={value === true} onChange={(event) => set(field.name)(event.target.checked)} />;
    return <input type="text" data-ask-action-field={field.name} style={wide} value={text} placeholder={field.kind === "list" ? "Names, separated by commas" : ""} onChange={typed} />;
  };
  return (
    <div className="ask-refused ask-proposal" data-ask-action-form={entry.tool}>
      <p className="ask-refused-what">
        <strong>{entry.title}</strong>
      </p>
      <p className="ask-chat-meta">Propose makes a card in the chat; nothing happens until you confirm it.</p>
      {entry.fields.map((field) => (
        <label key={field.name} style={{ display: "block", marginBottom: "0.5rem" }}>
          <span className="ask-chat-meta">{field.label + (field.required ? "" : " (optional)")}</span>
          {input(field)}
        </label>
      ))}
      {note !== "" ? <p role="alert" className="ask-reason" data-ask-action-refusal>{note}</p> : null}
      <div className="ask-refused-actions">
        <button type="button" className="primary-button" data-ask-action-submit disabled={sending} onClick={submit}>Propose</button>
        <button type="button" data-ask-action-cancel disabled={sending} onClick={onClose}>Cancel</button>
      </div>
    </div>
  );
}

// A choice of an action's form among rows read from `path` (`pickRows(body)` gives them), as a select.
function AskActionChoice({ token, path, pickRows, field, value, onChange, empty }) {
  const { rows, failure } = useAskPickerRows(path, token, pickRows);
  if (failure !== null) return <p className="ask-reason">{failure}</p>;
  if (rows === null) return <p className="ask-chat-meta">Reading…</p>;
  if (rows.length === 0) return <p className="ask-chat-meta">{empty}</p>;
  return (
    <select data-ask-action-field={field.name} value={value} onChange={(event) => onChange(event.target.value)}>
      <option value="">Choose…</option>
      {rows.map((row) => (
        <option key={row.id} value={row.id}>
          {row.label}
        </option>
      ))}
    </select>
  );
}

// The run picker of an action's form: the project's recent runs, the failed and blocked ones first.
function AskActionRun({ token, projectId, field, value, onChange }) {
  return <AskActionChoice token={token} path={"/api/projects/" + encodeURIComponent(projectId) + "/runs?limit=20"} pickRows={askRunRows} field={field} value={value} onChange={onChange} empty="This project has no runs." />;
}

// The feature picker of an action's form: the project's features, as its ledger lists them.
function AskActionFeature({ token, projectId, field, value, onChange }) {
  return <AskActionChoice token={token} path={"/api/projects/" + encodeURIComponent(projectId) + "/features"} pickRows={askFeatureRows} field={field} value={value} onChange={onChange} empty="This project has no features." />;
}

// Starts proposal tool `tool` with `args` on the chat at `chatPath`, as an action's form does: null once its card is in
// the chat, otherwise what to say (the refusal made when it was proposed, or "" when the sign-in is gone).
async function postAskAction(chatPath, token, tool, args) {
  try {
    const response = await actionRequest(chatPath + "/actions/" + encodeURIComponent(tool), token, { arguments: args });
    if (response.status === 401) return "";
    return response.ok ? null : await reasonOf(response, "The action could not be proposed.");
  } catch (unreachable) {
    return "The server could not be reached.";
  }
}

// Runs read tool `tool` with `args` on the chat at `chatPath`: null once it ran (its card is in the chat), otherwise
// what to say ("" when the sign-in is gone and the page asks for it anyway).
async function postAskTool(chatPath, token, tool, args) {
  try {
    const response = await actionRequest(chatPath + "/tools/" + encodeURIComponent(tool), token, { arguments: args });
    if (response.status === 401) return "";
    return response.ok ? null : await reasonOf(response, "The tool could not be run.");
  } catch (unreachable) {
    return "The server could not be reached.";
  }
}

// A call orq was not allowed to make: highlighted, with the refusal's own words. Nothing allows it: a chat's
// tools are the `orq` server's alone.
function AskRefused({ item }) {
  const result = typeof item.result === "string" ? item.result : "";
  return (
    <div className="ask-refused" data-ask-refused>
      <p className="ask-refused-what">
        <strong>Refused:</strong> {toolLabel(item)}
      </p>
      {result !== "" ? <p className="ask-reason" data-ask-refusal>{result}</p> : null}
    </div>
  );
}

// The Todo item a chat's call created or edited, as a small card that opens the Todo page.
function AskTodoCard({ todo }) {
  if (todo === null || typeof todo !== "object" || !Number.isInteger(todo.id) || typeof todo.name !== "string") return null;
  return (
    <a className="ask-todo-card" href="/todos" data-ask-todo-card={todo.id} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate("/todos"); } }}>
      <Icon name="listChecks" size={16} />
      <span>{todo.name}</span>
    </a>
  );
}

const PROPOSAL_STATES = {
  waiting: "Waiting for you to confirm",
  confirming: "Confirming…",
  done: "Done",
  refused: "Refused",
  dismissed: "Dismissed",
};

// An action orq proposed (a queue or run change), in plain words, for the person to confirm or dismiss.
// A resume shows the full answer the run will get. Only a waiting card offers Confirm and Dismiss; a done
// one shows the outcome (a resume's new run as a link), a refused one the endpoint's reason.
function AskProposalCard({ item, actions }) {
  const [busy, setBusy] = useState(null);
  const [note, setNote] = useState("");
  const outcome = item.outcome !== null && typeof item.outcome === "object" ? item.outcome : {};
  const features = Array.isArray(item.features) ? item.features.filter((name) => typeof name === "string") : [];
  const names = (list) => (Array.isArray(list) ? list.filter((name) => typeof name === "string").join(", ") : "");
  // A proposed draft's other fields, each shown only when given.
  const draftFields = [
    ["Depends on", names(item.depends_on)],
    ["Target files", names(item.target_files)],
    ["Test file", typeof item.test_file === "string" ? item.test_file : ""],
    ["Parallelizable", typeof item.parallelizable === "boolean" ? (item.parallelizable ? "yes" : "no") : ""],
  ].filter(([, value]) => value !== "");
  // An MCP sync's per-project lines: the projects it changes, those a pin keeps back, and each one's result.
  const lines = (list) =>
    Array.isArray(list) ? list.filter((line) => line !== null && typeof line === "object" && typeof line.project === "string") : [];
  const text = (value) => (typeof value === "string" ? value : "");
  const mcpProjects = lines(item.projects);
  const mcpReported = lines(item.reported);
  const mcpOutcome = lines(outcome.projects);
  const decide = async (tail, fallback) => {
    setBusy(tail);
    setNote("");
    const reason = await actions.decide("/proposals/" + encodeURIComponent(item.id) + tail, fallback);
    if (reason !== null) setNote(reason);
    setBusy(null);
  };
  return (
    <div className="ask-refused ask-proposal" data-ask-proposal={item.id} data-ask-proposal-state={item.state}>
      <p className="ask-refused-what">
        <strong>orq proposes:</strong> {typeof item.summary === "string" ? item.summary : ""}
      </p>
      {features.length > 0 ? <p className="ask-chat-meta">{features.join(", ")}</p> : null}
      {typeof item.answer === "string" ? <pre className="ask-tool-body" data-ask-proposal-answer>{item.answer}</pre> : null}
      {typeof item.description === "string" ? <pre className="ask-tool-body" data-ask-proposal-description>{item.description}</pre> : null}
      {draftFields.length > 0 ? (
        <ul className="ask-chat-meta" data-ask-proposal-fields>
          {draftFields.map(([label, value]) => <li key={label}>{label}: {value}</li>)}
        </ul>
      ) : null}
      {typeof item.backup === "string" ? <p className="ask-chat-meta" data-ask-proposal-backup>Backup of the ledger: <code>{item.backup}</code></p> : null}
      {typeof item.size === "string" ? (
        <p className="ask-chat-meta" data-ask-proposal-size>
          {item.kind === "worktree_clean" ? "Frees " + item.size + (names(item.folders) !== "" ? " (" + names(item.folders) + ")" : "") : "Size on disk: " + item.size}
        </p>
      ) : null}
      {mcpProjects.length > 0 ? (
        <ul className="ask-chat-meta" data-ask-proposal-mcp-projects>
          {mcpProjects.map((line) => <li key={line.project}>{line.project}: {text(line.from) || "not locked"} → {text(line.to)}</li>)}
        </ul>
      ) : null}
      {mcpReported.length > 0 ? (
        <ul className="ask-chat-meta" data-ask-proposal-mcp-reported>
          {mcpReported.map((line) => <li key={line.project}>Not synced, {line.project}: {text(line.why)}</li>)}
        </ul>
      ) : null}
      <p className="ask-chat-meta" data-ask-proposal-status>{PROPOSAL_STATES[item.state] || item.state}</p>
      {mcpOutcome.length > 0 ? (
        <ul data-ask-proposal-mcp-outcome>
          {mcpOutcome.map((line) => (
            <li key={line.project} data-ask-proposal-mcp-state={text(line.state)}>
              {line.state === "synced"
                ? line.project + ": synced to " + text(line.to) + (typeof line.worktrees === "number" ? ", " + line.worktrees + " worktree(s) updated" : "") +
                  (names(line.worktrees_not_updated) !== "" ? "; not updated: " + names(line.worktrees_not_updated) : "")
                :line.project + ": not synced, " + text(line.error)}
            </li>
          ))}
        </ul>
      ) : null}
      {item.state === "done" && typeof outcome.run === "string" ? (
        <p>
          New run:{" "}
          <a href={runHref(actions.projectId, outcome.run)} data-ask-proposal-run onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(runHref(actions.projectId, outcome.run)); } }}>{outcome.run}</a>
        </p>
      ) : null}
      {item.state === "done" && typeof outcome.freed === "string" ? (
        <p data-ask-proposal-freed>
          Freed {outcome.freed}
          {typeof outcome.free_disk_gb === "number" ? "; the disk now has " + outcome.free_disk_gb + " GB free" : ""}
        </p>
      ) : null}
      {item.state === "refused" && typeof outcome.error === "string" ? <p role="alert" className="ask-reason">{outcome.error}</p> : null}
      {item.state === "waiting" ? (
        <div className="ask-refused-actions">
          <button type="button" className="primary-button" data-ask-proposal-confirm disabled={busy !== null} onClick={() => decide("/confirm", "The proposal could not be confirmed.")}>Confirm</button>
          <button type="button" data-ask-proposal-dismiss disabled={busy !== null} onClick={() => decide("/dismiss", "The proposal could not be dismissed.")}>Dismiss</button>
        </div>
      ) : null}
      {note !== "" ? <p role="alert" className="ask-reason">{note}</p> : null}
    </div>
  );
}

// A read tool's answer as a short page: a list of blocks of plain data built from the result, rendered as React
// elements in the Markdown component's look. A value from the result is always text, so a name, a branch or an
// error can never add a link, a heading or emphasis; only a feature's description, which is Markdown elsewhere
// in the app, goes through the Markdown component. An answer no page knows (an unknown tool, a changed shape)
// shows as the generic view: keys as labels, nested objects and lists as nested lists. The card's "Show raw"
// toggle still shows the JSON.
//
// A block is {summary: parts}, {h: text}, {p: parts}, {note: text}, {list: [{parts, children?: blocks}]},
// {table: {head: [text], rows: [[parts]]}} or {markdown: text}. A part is a text, or {code}, {label},
// {run, text?, project?} (a link to the run's page), {feature} (a link to the feature's page), {time} (its age,
// the exact time on hover) or {runState} (the app's pill).

const askObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
// A list of objects, or null when it is not one: a list with any other member is a shape the page does not know,
// so the card shows the generic view rather than dropping what it holds.
const askRows = (value) => (Array.isArray(value) && value.every(askObject) ? value : null);

// A list a page can do without: none when missing; a list of something else is a shape the page does not know.
function askSomeRows(value) {
  if (value === null || value === undefined) return [];
  const rows = askRows(value);
  if (rows === null) throw new Error("not a list of objects");
  return rows;
}
const askText = (value) => (typeof value === "string" ? value : typeof value === "number" || typeof value === "boolean" ? String(value) : "");
const askItem = (parts, children = null) => ({ parts: Array.isArray(parts) ? parts : [parts], children });

// A size in bytes in MB or GB (decimal, as the disk's free space is given); `fallback` when it is not a number.
function askSize(bytes, fallback = "") {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return askText(fallback);
  if (bytes >= 1e9) return (bytes / 1e9).toFixed(1) + " GB";
  return (bytes >= 1e6 ? String(Math.round(bytes / 1e6)) : (bytes / 1e6).toFixed(1)) + " MB";
}

// The notes an answer gives of what was cut or could not be read, each as a quiet line.
function askNotes(answer) {
  const notes = Array.isArray(answer.cut) ? answer.cut.filter((note) => typeof note === "string" && note !== "") : [];
  if (typeof answer.note === "string" && answer.note !== "") notes.push(answer.note);
  return notes.map((note) => ({ note }));
}

// "2 runs", "1 run": a count with its noun.
const askCount = (count, noun, nouns = noun + "s") => count + " " + (count === 1 ? noun : nouns);

// A state or status as plain words: "in_progress" is "in progress".
const askWords = (value) => askText(value).replace(/_/g, " ");

// The non-empty texts of a list a page can do without: none when missing; a list holding anything but texts and
// numbers is a shape the page does not know.
function askTexts(value) {
  if (value === null || value === undefined) return [];
  if (!Array.isArray(value) || !value.every((entry) => typeof entry === "string" || typeof entry === "number")) throw new Error("not a list of texts");
  return value.map(askText).filter((text) => text !== "");
}

// How long something took, from milliseconds: "5 s", "1 min", "2 min 5 s"; "" when not a number.
function askDuration(ms) {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "";
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return seconds + " s";
  const rest = seconds % 60;
  return Math.floor(seconds / 60) + " min" + (rest > 0 ? " " + rest + " s" : "");
}

// "10 passed, 0 failed in 5 s": a test run's counts.
function askTestCounts(call) {
  const took = askDuration(call.durationMs);
  return (typeof call.passed === "number" ? call.passed : 0) + " passed, " + (typeof call.failed === "number" ? call.failed : 0) + " failed" + (took !== "" ? " in " + took : "");
}

// A labelled item, "Label: value", or nothing when the value is empty.
function askField(label, value) {
  const parts = Array.isArray(value) ? value : [value];
  if (parts.every((part) => part === "" || part === null || part === undefined)) return [];
  return [askItem([{ label: label + ": " }, ...parts])];
}

// A step and its attempt: "gate (attempt 2)".
const askStep = (row) => askText(row.step) + (typeof row.attempt === "number" ? " (attempt " + row.attempt + ")" : "");

const ASK_SEVERITIES = ["critical", "high", "medium", "low"];

const ASK_TOOL_PAGES = {
  list_runs(answer) {
    const runs = askRows(answer.runs);
    if (runs === null) return null;
    if (runs.length === 0) return [{ summary: ["No runs."] }];
    const running = runs.filter((run) => run.state === "running").length;
    return [
      { summary: [askCount(runs.length, "run") + ", " + running + " running."] },
      {
        table: {
          head: ["Run", "Feature", "State", "Step", "Why it ended"],
          rows: runs.map((run) => [[{ run: run.run_id }], [{ feature: run.feature }], [{ runState: run.state }], [askText(run.stage)], [askText(run.reason)]]),
        },
      },
    ];
  },
  storage_status(answer) {
    const worktrees = askRows(answer.worktrees);
    if (worktrees === null) return null;
    const free = typeof answer.free_disk_gb === "number" ? answer.free_disk_gb + " GB free" : "Free space is not known";
    const minimum = typeof answer.machine_min_free_disk_gb === "number" ? " (machine minimum " + answer.machine_min_free_disk_gb + " GB)" : "";
    const blocks = [{ summary: [free + minimum] }];
    if (worktrees.length === 0) {
      blocks.push({ p: ["No worktrees are kept."] });
    } else {
      const yesNo = (value, yes, no) => (value === true ? yes : value === false ? no : "not known");
      blocks.push({ h: "Kept worktrees" });
      blocks.push({
        table: {
          head: ["Branch", "Run", "Size", "Merged", "Uncommitted changes", "Ended"],
          rows: worktrees.map((worktree) => [
            [{ run: worktree.run, text: askText(worktree.branch) }],
            [{ run: worktree.run }],
            [askSize(worktree.bytes, worktree.size)],
            [yesNo(worktree.merged, "merged", "not merged")],
            [yesNo(worktree.uncommitted, "yes", "none")],
            [askText(worktree.ending)],
          ]),
        },
      });
      const total = worktrees.reduce((sum, worktree) => sum + (typeof worktree.bytes === "number" && worktree.bytes > 0 ? worktree.bytes : 0), 0);
      const all = worktrees.length === 1 ? "the 1 kept worktree" : "all " + worktrees.length + " kept worktrees";
      blocks.push({ p: [askSize(total) + " could be freed by removing " + all + "."] });
    }
    const minimums = askSomeRows(answer.projects).filter((project) => typeof project.min_free_disk_gb === "number");
    if (minimums.length > 0) {
      blocks.push({ h: "Projects' minimums" });
      blocks.push({ list: minimums.map((project) => askItem((askText(project.name) || askText(project.id)) + ": " + project.min_free_disk_gb + " GB")) });
    }
    return blocks.concat(askNotes(answer));
  },
  get_run(answer) {
    const run = askObject(answer.run) ? answer.run : null;
    if (run === null) return null;
    const why = askText(run.ending_reason) || askText(run.reason);
    const at = askText(run.stage) !== "" ? " at " + askText(run.stage) : "";
    return [
      { summary: ["Run of ", { feature: run.feature }, ", " + askWords(run.state) + at + (why !== "" ? ": " + why : "") + "."] },
      {
        list: [
          ...askField("Run", { run: run.run_id }),
          ...askField("State", askText(run.state) !== "" ? { runState: run.state } : ""),
          ...askField("Step", askText(run.stage)),
          ...askField("Target branch", askText(run.target_branch)),
          ...askField("Delivery", askWords(run.delivery)),
          ...askField("Ending", askWords(run.ending)),
          ...askField("Why it ended", why),
          ...askField("Started", validTime(run.started_at) !== null ? { time: run.started_at } : ""),
          ...askField("Updated", validTime(run.updated_at) !== null ? { time: run.updated_at } : ""),
        ],
      },
    ];
  },
  explain_run(answer) {
    const run = askObject(answer.run) ? answer.run : null;
    if (run === null) return null;
    const state = askText(run.state) === "running" ? " is running" : " " + askWords(run.state);
    const reason = askText(run.reason);
    const blocks = [{ summary: [{ feature: run.feature }, state + (askText(run.step) !== "" ? " at " + askText(run.step) : "") + (reason !== "" ? ": " + reason : "") + "."] }];
    const chain = askSomeRows(run.chain);
    if (chain.length > 1) {
      blocks.push({ h: "Chain" });
      blocks.push({ list: chain.map((link) => askItem([{ run: link.run_id }, " · " + askWords(link.state) + (link.this_run === true ? " (this run)" : "")])) });
    }
    const steps = askObject(answer.steps) ? answer.steps : {};
    const notes = askTexts(steps.setup_notes);
    if (notes.length > 0) {
      blocks.push({ h: "Setup notes" });
      blocks.push({ list: notes.map((note) => askItem(note)) });
    }
    const done = askSomeRows(steps.steps);
    if (done.length > 0) {
      blocks.push({ h: "Steps" });
      blocks.push({
        list: done.map((step) => {
          const why = askText(step.reason);
          const parts = [askStep(step) + ": " + askWords(step.outcome) + (why !== "" ? " — " + why : "")];
          if (validTime(step.at) !== null) parts.push(" · ", { time: step.at });
          return askItem(parts);
        }),
      });
    }
    const tests = askObject(answer.run_tests) ? answer.run_tests : {};
    const calls = askSomeRows(tests.calls);
    if (calls.length > 0) {
      blocks.push({ h: "Test runs" });
      blocks.push({
        list: calls.map((call) => {
          const scope = askText(call.regressionScope) || askText(call.testFile);
          const error = askText(call.error);
          return askItem([askStep(call) + ": ", ...(scope !== "" ? [{ code: scope }, " — "] : []), askTestCounts(call) + (error !== "" ? " — " + error : "")]);
        }),
      });
    }
    const missing = askTexts(tests.missing);
    if (missing.length > 0) blocks.push({ note: "No test log for: " + missing.join(", ") });
    const rounds = askSomeRows(askObject(answer.reviews) ? answer.reviews.rounds : null);
    if (rounds.length > 0) {
      blocks.push({ h: "Review rounds" });
      blocks.push({ list: rounds.map((round) => askItem("Round " + askText(round.round) + ": " + (askWords(round.decision) || "no decision"))) });
    }
    const gate = askObject(answer.gate) ? answer.gate : null;
    if (gate !== null) {
      const failing = askTexts(gate.failing_tests);
      const more = typeof gate.failing_tests_more === "number" && gate.failing_tests_more > 0 ? gate.failing_tests_more : 0;
      blocks.push({ h: "Gate" });
      blocks.push({
        list: [
          ...askField("Why", askText(gate.reason)),
          ...failing.map((test) => askItem([{ label: "Failed: " }, { code: test }])),
          ...(more > 0 ? [askItem("and " + more + " more failed")] : []),
        ],
      });
    }
    return blocks.concat(askNotes(answer));
  },
  run_setup(answer) {
    const runs = askRows(answer.runs);
    if (runs === null) return null;
    if (runs.length === 0) return [{ summary: ["No run to show."] }].concat(askNotes(answer));
    const notes = runs.reduce((count, run) => count + askTexts(run.setup_notes).length, 0);
    const blocks = [{ summary: [askCount(runs.length, "run") + ", " + askCount(notes, "setup note") + "."] }];
    runs.forEach((run) => {
      if (runs.length > 1) blocks.push({ h: askText(run.run_id) });
      const servers = run.mcp_servers === null || run.mcp_servers === undefined ? null : askSomeRows(run.mcp_servers);
      const closing = askSomeRows(run.closing_run_tests);
      const missing = askTexts(run.missing_transcripts);
      blocks.push({
        list: [
          ...askTexts(run.setup_notes).map((note) => askItem([{ label: "Setup note: " }, note])),
          ...askField("Missing transcripts", missing.join(", ")),
          servers === null
            ? askItem([{ label: "MCP servers: " }, "not recorded"])
            : askItem(
                [{ label: "MCP servers" + (servers.length === 0 ? ": " : "") }, servers.length === 0 ? "none" : ""],
                servers.length === 0 ? null : [{ list: servers.map((server) => askItem(askText(server.name) + " " + askText(server.version) + (askText(server.source) !== "" ? " (" + askText(server.source) + ")" : ""))) }],
              ),
          ...(closing.length === 0
            ? []
            : [askItem([{ label: "Closing test runs" }], [{ list: closing.map((call) => askItem([askText(call.step) + ": ", ...(askText(call.regressionScope) !== "" ? [{ code: call.regressionScope }, " — "] : []), askTestCounts(call)])) }])]),
        ],
      });
    });
    return blocks.concat(askNotes(answer));
  },
  server_status(answer) {
    const running = askText(answer.running);
    const installed = askText(answer.installed);
    if (running === "") return null;
    const summary = answer.newer_installed === true
      ? "Running " + running + "; " + installed + " is installed" + (answer.restart_waiting === true ? " and waits for a restart." : ".")
      : "Running " + running + ", the installed version.";
    const blocks = [
      { summary: [summary] },
      { list: [...askField("Restart", askText(answer.restart)), ...askField("Running", running), ...askField("Installed", installed)] },
    ];
    const active = askSomeRows(answer.active_runs);
    if (active.length > 0) {
      blocks.push({ h: "Active runs" });
      blocks.push({ list: active.map((run) => askItem([askText(run.project) + ": ", { run: run.run, project: run.project }, " — " + askText(run.feature) + (askText(run.step) !== "" ? ", " + askText(run.step) : "")])) });
    }
    if (typeof answer.active_runs_unreadable === "string" && answer.active_runs_unreadable !== "") blocks.push({ note: answer.active_runs_unreadable });
    return blocks.concat(askNotes(answer));
  },
  list_review_findings(answer) {
    const rounds = askRows(answer.rounds);
    if (rounds === null) return null;
    const findings = rounds.flatMap((round) => askSomeRows(round.findings).map((finding) => ({ finding, round: round.round })));
    const open = findings.filter(({ finding }) => finding.state === "open").length;
    if (findings.length === 0) return [{ summary: [rounds.length === 0 ? "No review rounds." : "No findings in " + askCount(rounds.length, "round") + "."] }].concat(askNotes(answer));
    const blocks = [{ summary: [askCount(findings.length, "finding") + " in " + askCount(rounds.length, "round") + ", " + open + " open."] }];
    const severities = [...ASK_SEVERITIES];
    findings.forEach(({ finding }) => {
      const severity = askText(finding.severity);
      if (!severities.includes(severity)) severities.push(severity);
    });
    severities.forEach((severity) => {
      const group = findings.filter(({ finding }) => askText(finding.severity) === severity);
      if (group.length === 0) return;
      blocks.push({ h: severity === "" ? "No severity" : severity.charAt(0).toUpperCase() + severity.slice(1) });
      blocks.push({
        list: group.map(({ finding, round }) => {
          const file = askText(finding.file);
          const place = file !== "" && typeof finding.line === "number" ? file + ":" + finding.line : file;
          return askItem([askText(finding.title) || askText(finding.id), ...(place !== "" ? [" — ", { code: place }] : []), " — " + askWords(finding.state) + (rounds.length > 1 ? " (round " + askText(round) + ")" : "")]);
        }),
      });
    });
    rounds.forEach((round) => {
      if (typeof round.findings_more === "number" && round.findings_more > 0) blocks.push({ note: "Round " + askText(round.round) + " has " + askCount(round.findings_more, "more finding") + "." });
    });
    return blocks.concat(askNotes(answer));
  },
  mcp_versions(answer) {
    const projects = askRows(answer.projects);
    if (projects === null) return null;
    if (projects.length === 0) return [{ summary: ["No project to show."] }].concat(askNotes(answer));
    // A version check that did not come back (a project with an error or no MCP list, an MCP whose locked or newest
    // version is not known) is said as such: only a check that succeeded everywhere says every MCP is current.
    const unreadable = (project) => askText(project.error) !== "" || !Array.isArray(project.mcps);
    const unknown = (mcp) => askText(mcp.locked) === "" || askText(mcp.newest) === "";
    const behind = (mcp) => !unknown(mcp) && mcp.locked !== mcp.newest;
    const readable = projects.filter((project) => !unreadable(project));
    const mcpsOf = (filter) => readable.reduce((sum, project) => sum + askSomeRows(project.mcps).filter(filter).length, 0);
    const count = mcpsOf(behind);
    const unknowns = mcpsOf(unknown);
    const unread = projects.length - readable.length;
    const said = [];
    if (count > 0) said.push(count === 1 ? "1 MCP is not on its newest version" : count + " MCPs are not on their newest version");
    if (unread > 0) said.push(askCount(unread, "project") + " could not be read");
    if (unknowns > 0) said.push(unknowns === 1 ? "1 MCP has an unknown version" : unknowns + " MCPs have an unknown version");
    const blocks = [{ summary: [askCount(projects.length, "project") + "; " + (said.length === 0 ? "every MCP is on its newest version" : said.join("; ")) + "."] }];
    // Projects that could not be read come first, then each project's MCPs not known to be on their newest version.
    const ordered = [...projects.filter(unreadable), ...readable];
    ordered.forEach((project) => {
      blocks.push({ h: askText(project.project) });
      if (unreadable(project)) {
        blocks.push({ list: askField("Could not be read", askText(project.error) || "no MCP list") });
        return;
      }
      const mcps = askSomeRows(project.mcps);
      const problem = (mcp) => unknown(mcp) || behind(mcp);
      const sorted = [...mcps.filter(problem), ...mcps.filter((mcp) => !problem(mcp))];
      const worktrees = askSomeRows(project.worktrees);
      blocks.push({
        list: [
          ...sorted.map((mcp) => {
            const pin = askText(mcp.pin);
            const accepts = mcp.pin_accepts_newest === false ? ", which does not accept the newest" : "";
            return askItem(askText(mcp.name) + ": locked " + (askText(mcp.locked) || "not known") + ", newest " + (askText(mcp.newest) || "not known") + (pin !== "" ? " (pin " + pin + accepts + ")" : ""));
          }),
          ...(worktrees.length === 0
            ? []
            : [askItem([{ label: "Worktrees" }], [{ list: worktrees.map((worktree) => askItem(askText(worktree.branch) + ": " + askSomeRows(worktree.mcps).map((mcp) => askText(mcp.name) + " " + askText(mcp.locked)).join(", "))) }])]),
        ],
      });
    });
    return blocks.concat(askNotes(answer));
  },
  queue_list(answer) {
    const queue = askObject(answer.queue) ? answer.queue : null;
    const entries = queue === null ? null : askRows(queue.entries);
    if (entries === null) return null;
    const paused = askText(queue.paused) !== "" ? "Paused: " + askText(queue.paused) + ". " : "";
    if (entries.length === 0) return [{ summary: [paused + "The queue is empty."] }];
    const running = entries.filter((entry) => entry.state === "running").length;
    return [
      { summary: [paused + askCount(entries.length, "feature") + " in the queue, " + running + " running."] },
      { table: { head: ["Feature", "State", "Run"], rows: entries.map((entry) => [[{ feature: entry.feature }], [{ runState: entry.state }], askText(entry.run) !== "" ? [{ run: entry.run }] : []]) } },
    ];
  },
  list_features(answer) {
    const features = askRows(answer.features);
    if (features === null) return null;
    if (features.length === 0) return [{ summary: ["No features."] }];
    const statuses = [];
    features.forEach((feature) => {
      const status = askWords(feature.status) || "no status";
      const seen = statuses.find((entry) => entry.status === status);
      if (seen) seen.count += 1;
      else statuses.push({ status, count: 1 });
    });
    return [
      { summary: [askCount(features.length, "feature") + ": " + statuses.map((entry) => entry.count + " " + entry.status).join(", ") + "."] },
      {
        list: features.map((feature) => {
          const after = askTexts(feature.depends_on);
          const description = askText(feature.description);
          return askItem([{ feature: feature.name }, " · " + askWords(feature.status) + (after.length > 0 ? " (after " + after.join(", ") + ")" : "")], description.trim() !== "" ? [{ markdown: description }] : null);
        }),
      },
    ];
  },
  get_feature(answer) {
    const feature = askObject(answer.feature) ? answer.feature : null;
    if (feature === null) return null;
    const kind = askText(feature.kind);
    const description = askText(feature.description);
    const after = askTexts(feature.depends_on);
    const targets = askTexts(feature.targetFiles);
    const blocks = [{ summary: [{ feature: feature.name }, " — " + (askWords(feature.status) || "no status") + (kind !== "" ? ", " + kind : "")] }];
    if (description.trim() !== "") blocks.push({ h: "Description" }, { markdown: description });
    blocks.push({
      list: [
        ...askField("Depends on", after.length > 0 ? after.join(", ") : "nothing"),
        ...askField("Test file", askText(feature.testFile) !== "" ? { code: feature.testFile } : ""),
        ...askField("Target files", targets.flatMap((file, at) => (at === 0 ? [{ code: file }] : [", ", { code: file }]))),
      ],
    });
    return blocks;
  },
  reviews_waiting(answer) {
    const reviews = askRows(answer.reviews);
    if (reviews === null) return null;
    if (reviews.length === 0) return [{ summary: ["No review is waiting."] }];
    return [
      { summary: [askCount(reviews.length, "review") + " waiting."] },
      { table: { head: ["Run", "Feature", "Status"], rows: reviews.map((review) => [[{ run: review.run_id }], [{ feature: review.feature }], [askWords(review.status)]]) } },
    ];
  },
  list_todos(answer) {
    const todos = askRows(answer.todos);
    if (todos === null) return null;
    if (todos.length === 0) return [{ summary: ["No todos."] }];
    return [
      { summary: [askCount(todos.length, "todo") + "."] },
      { list: todos.map((todo) => askItem([askText(todo.name), ...(validTime(todo.updated_at) !== null ? [" · ", { time: todo.updated_at }] : [])])) },
    ];
  },
};

// How deep the generic view goes into nested values before it stops with "…".
const ASK_GENERIC_DEPTH = 6;

// A plain value as words: a text as it is, a number, yes or no, or "none".
function askScalar(value) {
  if (value === null || value === undefined) return "none";
  if (typeof value === "boolean") return value ? "yes" : "no";
  return askText(value);
}

// An answer no page knows, as a list: each key a label with its value, a nested object or list as a nested list.
function askGenericItems(value, depth) {
  const entries = Array.isArray(value) ? value.map((entry, at) => [at + 1 + ".", entry]) : Object.entries(value);
  return entries.map(([label, entry]) => {
    if (entry === null || typeof entry !== "object") return askItem([{ label: label + ": " }, askScalar(entry)]);
    if (depth >= ASK_GENERIC_DEPTH) return askItem([{ label: label + ": " }, "…"]);
    const items = askGenericItems(entry, depth + 1);
    return items.length === 0 ? askItem([{ label: label + ": " }, "none"]) : askItem([{ label }], [{ list: items }]);
  });
}

function askGenericPage(result) {
  if (result === null || typeof result !== "object") {
    const shown = result === undefined ? "" : askScalar(result);
    return [{ summary: [shown !== "" ? shown : "The answer is empty."] }];
  }
  const items = askGenericItems(result, 0);
  if (items.length === 0) return [{ summary: ["The answer is empty."] }];
  const count = Array.isArray(result) ? askCount(items.length, "entry", "entries") : askCount(items.length, "field");
  return [{ summary: [count + ", as the tool gave them."] }, { list: items }];
}

// The page of read tool `tool`'s `result`: its own page when one knows its shape, the generic view otherwise.
function askToolPage(tool, result) {
  if (typeof tool === "string" && Object.hasOwn(ASK_TOOL_PAGES, tool) && askObject(result)) {
    try {
      const page = ASK_TOOL_PAGES[tool](result);
      if (Array.isArray(page)) return page;
    } catch (unexpected) {
      // A shape the page did not expect shows as the generic view.
    }
  }
  return askGenericPage(result);
}

// How many rows a page shows: a line for each paragraph, heading, list item and table row.
function askPageRows(blocks) {
  return blocks.reduce((rows, block) => {
    if (Array.isArray(block.list)) return rows + block.list.reduce((items, item) => items + 1 + (Array.isArray(item.children) ? askPageRows(item.children) : 0), 0);
    if (askObject(block.table)) return rows + block.table.rows.length + 1;
    if (typeof block.markdown === "string") return rows + block.markdown.split("\n").filter((line) => line.trim() !== "").length;
    return rows + 1;
  }, 0);
}

// A link to a page of the app: a plain left click opens it in the app, a modified one is left to the browser.
function AskAppLink({ href, children, ...rest }) {
  return <a href={href} {...rest} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{children}</a>;
}

function AskPart({ part, projectId }) {
  if (typeof part === "string") return part;
  if (!askObject(part)) return null;
  if (part.code !== undefined) return <code>{askText(part.code)}</code>;
  if (part.label !== undefined) return <span className="ask-tool-label">{askText(part.label)}</span>;
  if (part.run !== undefined) {
    const id = askText(part.run);
    const shown = typeof part.text === "string" && part.text !== "" ? part.text : id;
    if (shown === "") return null;
    // A run of another project (the server's active runs) links to that project's page of it.
    const project = typeof part.project === "string" && part.project !== "" ? part.project : projectId;
    if (!RUN_ID.test(id) || typeof project !== "string" || !RUN_ID.test(project)) return <code>{shown}</code>;
    return <AskAppLink href={runHref(project, id)} data-ask-tool-run={id}>{shown}</AskAppLink>;
  }
  if (part.time !== undefined) return validTime(part.time) !== null ? <Moment at={part.time} /> : askText(part.time);
  if (part.feature !== undefined) {
    const name = askText(part.feature);
    if (name === "" || typeof projectId !== "string") return name;
    return <AskAppLink href={featureHref(projectId, name)} data-ask-tool-feature={name}>{name}</AskAppLink>;
  }
  if (part.runState !== undefined) {
    // A state the app has a pill for shows as that pill, any other as its plain words.
    const state = askText(part.runState);
    return Object.hasOwn(RUN_STATES, shownState(state)) ? <RunState state={state} /> : state;
  }
  return null;
}

function AskParts({ parts, projectId }) {
  return parts.map((part, at) => <Fragment key={at}><AskPart part={part} projectId={projectId} /></Fragment>);
}

function AskBlocks({ blocks, projectId }) {
  return blocks.map((block, at) => {
    if (Array.isArray(block.summary)) return <p key={at} className="ask-tool-summary" data-ask-tool-summary><AskParts parts={block.summary} projectId={projectId} /></p>;
    if (typeof block.h === "string") return <h4 key={at}>{block.h}</h4>;
    if (Array.isArray(block.p)) return <p key={at}><AskParts parts={block.p} projectId={projectId} /></p>;
    if (typeof block.note === "string") return <p key={at} className="ask-chat-meta">{block.note}</p>;
    if (typeof block.markdown === "string") return <Markdown key={at} text={block.markdown} />;
    if (Array.isArray(block.list)) {
      return (
        <ul key={at}>
          {block.list.map((item, index) => (
            <li key={index}>
              <AskParts parts={item.parts} projectId={projectId} />
              {Array.isArray(item.children) ? <AskBlocks blocks={item.children} projectId={projectId} /> : null}
            </li>
          ))}
        </ul>
      );
    }
    if (askObject(block.table)) {
      return (
        <div key={at} className="ask-tool-table">
          <table>
            <thead>
              <tr>{block.table.head.map((name) => <th key={name} scope="col">{name}</th>)}</tr>
            </thead>
            <tbody>
              {block.table.rows.map((row, index) => (
                <tr key={index}>{row.map((cell, column) => <td key={column}><AskParts parts={cell} projectId={projectId} /></td>)}</tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }
    return null;
  });
}

// A read tool the person ran from the tools menu: its plain name and arguments, and its answer as a short page,
// closed when long.
function AskToolCard({ item, place, projectId }) {
  const args = item.arguments !== null && typeof item.arguments === "object" ? Object.entries(item.arguments) : [];
  const shown = args.map(([name, value]) => name + ": " + (typeof value === "string" ? value : JSON.stringify(value))).join(", ");
  const page = useMemo(() => askToolPage(item.tool, item.result), [item.tool, item.result]);
  const label = (typeof item.title === "string" ? item.title : "Tool") + (shown !== "" ? " (" + shown + ")" : "");
  // The answer as the tool gave it, for copying or debugging; hidden until asked for.
  const [raw, setRaw] = useState(false);
  return (
    <div className="ask-item ask-tool" data-ask-tool-card={typeof item.tool === "string" ? item.tool : ""}>
      <StepDetail place={place} kind="ask-tool-card" label={label} startOpen={askPageRows(page) <= 12}>
        <div className="markdown ask-tool-page" data-ask-tool-card-body>
          <AskBlocks blocks={page} projectId={projectId} />
        </div>
        <button type="button" className="ask-tool-raw-toggle" data-ask-tool-raw-toggle aria-pressed={raw ? "true" : "false"} onClick={() => setRaw(!raw)}>
          {raw ? "Hide raw" : "Show raw"}
        </button>
        {raw ? <pre className="ask-tool-body" data-ask-tool-raw>{JSON.stringify(item.result, null, 2) ?? ""}</pre> : null}
      </StepDetail>
    </div>
  );
}

// For each chat item, whether it is a reply's chips that are greyed: the server says they are no longer current,
// or a newer message is already in the chat (so they grey at once, before the server's next read).
function askGreyedChips(items) {
  const greyed = items.map(() => false);
  let newer = false;
  for (let at = items.length - 1; at >= 0; at -= 1) {
    const item = items[at];
    if (item === null || typeof item !== "object") continue;
    if (item.type === "user") newer = true;
    if (item.type === "chips") greyed[at] = newer || item.current === false;
  }
  return greyed;
}

const CHIP_STATES = { proposing: "Proposing…", proposed: "Proposed" };

// The actions orq suggested at the end of a reply, as chips. Tapping one makes its proposal card (it never
// confirms); a chip whose proposal was refused shows the refusal in place of the card. Greyed chips stay
// shown but cannot be tapped. A chip still proposing can be tapped: it may be one whose tap stopped part way,
// which the server settles (a tap still running is refused).
function AskChips({ item, greyed, actions }) {
  const [busy, setBusy] = useState(null);
  const [note, setNote] = useState("");
  const chips = Array.isArray(item.chips) ? item.chips.filter((chip) => chip !== null && typeof chip === "object" && typeof chip.id === "string") : [];
  if (chips.length === 0) return null;
  const tap = async (chip) => {
    setBusy(chip.id);
    setNote("");
    const reason = await actions.tapChip(chip.id);
    if (reason !== null) setNote(reason);
    setBusy(null);
  };
  return (
    <div className="ask-item ask-chips" data-ask-chips data-ask-chips-greyed={greyed ? "true" : "false"}>
      {chips.map((chip) => (
        <div key={chip.id} className="ask-chip-line">
          <button
            type="button"
            className="ask-chip"
            data-ask-chip={chip.id}
            data-ask-chip-state={typeof chip.state === "string" ? chip.state : ""}
            disabled={greyed || busy !== null || chip.state === "proposed"}
            onClick={() => tap(chip)}
          >
            {typeof chip.label === "string" ? chip.label : ""}
            {CHIP_STATES[chip.state] !== undefined ? " · " + CHIP_STATES[chip.state] : ""}
          </button>
          {chip.state === "refused" && typeof chip.refusal === "string" && chip.refusal !== "" ? (
            <p role="alert" className="ask-reason" data-ask-chip-refusal>{chip.refusal}</p>
          ) : null}
        </div>
      ))}
      {note !== "" ? <p role="alert" className="ask-reason">{note}</p> : null}
    </div>
  );
}

function AskItem({ item, place, actions, greyed = false }) {
  if (item === null || typeof item !== "object") return null;
  if (item.type === "chips") return <AskChips item={item} greyed={greyed} actions={actions} />;
  if (item.type === "tool_card") return <AskToolCard item={item} place={place} projectId={actions !== null && typeof actions === "object" ? actions.projectId : undefined} />;
  if (item.type === "tool" && item.status === "refused") return <AskRefused item={item} />;
  if (item.type === "proposal") return <AskProposalCard item={item} actions={actions} />;
  if (item.type === "turn-end") {
    return (
      <p className="ask-item ask-turn-end" data-ask-turn-end>
        {TURN_ENDS[item.state]}
        {item.reason !== "" ? ": " + item.reason : ""}
      </p>
    );
  }
  if (item.type === "user") {
    return <div className="ask-item ask-user" data-ask-item="user">{typeof item.text === "string" ? item.text : ""}</div>;
  }
  if (item.type === "assistant") {
    return (
      <div className="ask-item ask-assistant" data-ask-item="assistant">
        <Markdown text={typeof item.text === "string" ? item.text : ""} />
      </div>
    );
  }
  if (item.type === "tool") {
    return (
      <div className="ask-item ask-tool" data-ask-item="tool">
        <StepDetail place={place} kind="ask-tool" label={toolLabel(item)}>
          <pre className="ask-tool-body" data-ask-tool-body>
            {(typeof item.input === "string" ? item.input : "") + (typeof item.result === "string" && item.result !== "" ? "\n\n" + item.result : "")}
          </pre>
        </StepDetail>
        <AskTodoCard todo={item.todo} />
      </div>
    );
  }
  if (item.type === "result") {
    const seconds = Number.isFinite(item.duration_ms) ? Math.max(1, Math.round(item.duration_ms / 1000)) : null;
    return (
      <p className="ask-item ask-turn-end" data-ask-turn-end>
        {seconds === null ? "Done" : "Done in " + spanText(seconds)}
        {typeof item.error === "string" && item.error !== "" ? " — " + item.error : ""}
      </p>
    );
  }
  return null;
}

// Storage can be missing or refuse to work (private windows, blocked site data); the page then
// simply keeps the token for this page view alone.
const TOKEN_KEY = "orq.token";

function keptToken() {
  try {
    const kept = window.sessionStorage.getItem(TOKEN_KEY);
    return typeof kept === "string" && kept !== "" ? kept : null;
  } catch (unavailable) {
    return null;
  }
}

function keepToken(token) {
  try {
    if (token === null) window.sessionStorage.removeItem(TOKEN_KEY);
    else window.sessionStorage.setItem(TOKEN_KEY, token);
  } catch (unavailable) {
    // nothing to keep it in
  }
}

// How often the sign-in page asks again while the server cannot be reached.
const RETRY_MS = 15000;

function App() {
  const [token, setTokenState] = useState(keptToken);
  const [status, setStatus] = useState(null);
  // The sign-in state a 401 already signed out of: later 401s for it (several reads refused at once) change nothing.
  const ended = useRef(undefined);
  const setToken = (next) => {
    if (next !== null) ended.current = undefined;
    keepToken(next);
    setTokenState(next);
  };
  const [message, setMessage] = useState("");
  // Only the answer to the latest request counts: an older one that ends late (a timeout after a newer
  // request already got through) would otherwise undo it.
  const latest = useRef(0);
  const refresh = () => {
    latest.current += 1;
    const mine = latest.current;
    return authStatus().then((next) => {
      if (mine === latest.current) setStatus(next);
    });
  };
  useEffect(() => {
    refresh();
  }, []);
  // While nobody is signed in and the server cannot be reached, try again once the device is back online,
  // when the page is shown again, and every RETRY_MS while it stays visible.
  const waiting = status === UNREACHABLE && token === null;
  useEffect(() => {
    if (!waiting) return undefined;
    const visible = () => document.visibilityState === "visible";
    const shown = () => visible() && refresh();
    const timer = setInterval(shown, RETRY_MS);
    window.addEventListener("online", refresh);
    document.addEventListener("visibilitychange", shown);
    return () => {
      clearInterval(timer);
      window.removeEventListener("online", refresh);
      document.removeEventListener("visibilitychange", shown);
    };
  }, [waiting]);
  // The server's answer when it gave one; null while unknown, without passkey support, or unreachable.
  const reply = status !== null && typeof status === "object" ? status : null;
  const session = reply !== null && reply.signed_in === true;
  const active = session && token === null ? SESSION : token;
  // A 401 to any request signs out here, through the api.js helpers; one for a sign-in already left is ignored.
  whenSignedOut((refused) => {
    if (active === null || refused !== active || ended.current === status) return;
    ended.current = status;
    reportConnection(null);
    setToken(null);
    setMessage(SIGN_IN_FAILED);
    refresh();
  });
  if (active === null) {
    return <main><TokenPrompt message={message} onToken={setToken} passkeys={reply !== null && reply.passkeys} known={reply !== null} onPasskey={refresh} blocker={reply !== null ? passkeyBlocker() : null} unreachable={status === UNREACHABLE} onRetry={refresh} /></main>;
  }
  const signOut = () => {
    reportConnection(null);
    setMessage("");
    setToken(null);
    if (session) signOutOfSession().then(refresh);
  };
  const first = typeof active === "string" && reply !== null && reply.passkeys === false && passkeysAvailable();
  const blocker = reply !== null ? passkeyBlocker() : null;
  return (
    <>
      {first && <EnrolPasskey token={active} onDone={refresh} />}
      {blocker !== null && <p className="passkey-blocker" role="status">{blocker}</p>}
      <Scoped token={active} onSignOut={signOut} />
    </>
  );
}

migrateLegacyHash();
openRootAtDashboard();
// A new release is offered, never forced: the page reloads into it only when the person asks.
// It floats over the page, taking no place in its layout: a scrim and a modal card holding Reload.
function UpdateBanner() {
  const [waiting, setWaiting] = useState(null);
  const [open, setOpen] = useState(true);
  const reload = useRef(null);
  const fab = useRef(null);
  const card = useRef(null);
  const before = useRef(null);
  useEffect(() => startWorker(window, setWaiting), []);
  useEffect(() => {
    if (waiting === null) return;
    if (open) {
      const at = document.activeElement;
      before.current = at !== null && at !== document.body ? at : null;
      if (reload.current !== null) reload.current.focus();
      const onKey = (e) => {
        if (e.key === "Escape") setOpen(false);
        if (e.key !== "Tab" || card.current === null) return;
        const buttons = card.current.querySelectorAll("button");
        const first = buttons[0];
        const last = buttons[buttons.length - 1];
        const at = document.activeElement;
        if (at === (e.shiftKey ? first : last) || !card.current.contains(at)) {
          e.preventDefault();
          (e.shiftKey ? last : first).focus();
        }
      };
      document.addEventListener("keydown", onKey);
      return () => document.removeEventListener("keydown", onKey);
    }
    const back = before.current;
    if (back !== null && back.isConnected) back.focus();
    else if (fab.current !== null) fab.current.focus();
  }, [waiting, open]);
  if (waiting === null) return null;
  if (!open) {
    return (
      <button type="button" className="update-fab" ref={fab} data-update-fab aria-label="Update available: reload" onClick={() => setOpen(true)}>
        <Icon name="refresh" />
        <span className="update-dot" />
      </button>
    );
  }
  return (
    <>
      <p className="sr-only" aria-live="polite">Update available</p>
      <div className="update-scrim" onClick={() => setOpen(false)} />
      <div className="update-card" ref={card} role="dialog" aria-modal="true" aria-labelledby="update-title">
        <Icon name="refresh" />
        <div className="update-text">
          <strong id="update-title">Update available</strong>
          <span className="muted">A new version of orq is ready.</span>
        </div>
        <div className="update-buttons">
          <button type="button" className="primary-button" ref={reload} data-update-reload onClick={() => applyUpdate(window, waiting)}>Reload</button>
          <button type="button" className="update-later" data-update-later onClick={() => setOpen(false)}>Later</button>
        </div>
      </div>
    </>
  );
}

createRoot(document.getElementById("app")).render(<><UpdateBanner /><App /></>);
