// The Features pages: one project's ledger, one feature, and every project's ledger.
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { usePhone } from "../shell.jsx";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { Markdown } from "../markdown.jsx";
import { actionRequest, controlPath, get, jsonOrNull, todoSend } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { FEATURES_PER_PAGE, ledgerKindOf, parseFeatures } from "../lib/features.js";
import { preselect, readLaunchProfiles } from "../lib/launch.js";
import { API_PROJECTS, RUN_ID, featureHref, runHref } from "../lib/paths.js";
import { parseProjects, projectLabel, startBlockedOf } from "../lib/projects.js";
import { parseOrchestrations } from "../lib/runs.js";
import { validTime, whenOf } from "../lib/time.js";
import { pillWord, sentenceWord } from "../lib/words.js";
import { Confirm } from "../components/dialogs.jsx";
import { DraftWithOrqDialog } from "../components/draft-with-orq.jsx";
import { FeatureEditor, PackageUpload } from "../components/feature-editor.jsx";
import { AWAITING_DELIVERY, FEATURE_GROUPS, FeatureState } from "../components/feature-state.jsx";
import { FrontendBadge, KindFilter, kindOf, matchesKind, useKindFilter } from "../components/kind-filter.jsx";
import { Loaded, NotFound } from "../components/loaded.jsx";
import { Moment } from "../components/moment.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { Pager } from "../components/pager.jsx";
import { ProjectSelect } from "../components/project-select.jsx";
import { BlockedNote, OpenRun, RunAction, blockedOf, withWarning } from "../components/run-action.jsx";
import { RunState } from "../components/run-state.jsx";
import { useArchived } from "../components/use-archived.js";
import { useEveryProject } from "../components/use-every-project.js";

const featureStateWord = (status) => (status === "awaiting_delivery" ? AWAITING_DELIVERY.filter : pillWord(status, sentenceWord(status)));

// The work still to do comes first: in progress, then awaiting delivery, pending, then drafts; then completed,
// abandoned, and any state the list does not know. Within a state the ledger's own order holds.
const FEATURE_PRIORITY = ["in_progress", "awaiting_delivery", "pending", "draft", "completed", "abandoned"];
const featureRank = (feature) => {
  const at = FEATURE_PRIORITY.indexOf(feature.status);
  return at === -1 ? FEATURE_PRIORITY.length : at;
};
const unfinishedFirst = (features) => [...features].sort((a, b) => featureRank(a) - featureRank(b));

// A feature's dependencies: a link to the feature's own page for each one in this ledger, a marker
// for one that is not.
function Dependencies({ names, known, hrefFor }) {
  return (
    <ul className="dependencies">
      {names.map((name) => (
        <li key={name}>
          {known.has(name) ? (
            <a href={hrefFor(name)} data-dependency={name} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(hrefFor(name)); } }}>{name}</a>
          ) : (
            <span className="missing-dependency">{name}<em>{" — Missing dependency"}</em></span>
          )}
        </li>
      ))}
    </ul>
  );
}

// Project default: a start that names no profiles, so the run uses the project's own agents.
const PROJECT_DEFAULT = "";

// The launch picker's two choices, the implementer and the reviewer, each from the offered profiles, and
// Project default when the server offers it, with a hint that it applies to both roles. Each is a labelled
// field, as in the feature editor.
function LaunchPickers({ profiles, projectDefault, implementer, reviewer, onImplementer, onReviewer }) {
  const options = [
    ...(projectDefault ? [<option key={PROJECT_DEFAULT} value={PROJECT_DEFAULT}>Project default</option>] : []),
    ...profiles.map((name) => <option key={name} value={name}>{name}</option>),
  ];
  return (
    <>
      <label className="field">
        <span className="field-label">Implementer</span>
        <select data-launch-implementer="" value={implementer} onChange={(event) => onImplementer(event.target.value)}>{options}</select>
      </label>
      <label className="field">
        <span className="field-label">Reviewer</span>
        <select data-launch-reviewer="" value={reviewer} onChange={(event) => onReviewer(event.target.value)}>{options}</select>
      </label>
      {projectDefault ? <p className="settings-hint muted" data-launch-hint>Project default applies to both roles.</p> : null}
    </>
  );
}

// The pair a launch picker holds. begin(reply) preselects the server's defaults, or Project default for both
// roles when the server offers it. A start names both profiles or neither, so Project default goes for both
// roles: picking it for one picks it for the other, and picking a profile for one gives the other its
// preselected profile. body is what the start route is sent, and phrase how the question names the pair.
function useLaunchChoice() {
  const [offer, setOffer] = useState(null);
  const [implementer, setImplementer] = useState("");
  const [reviewer, setReviewer] = useState("");
  const begin = (reply) => {
    const onDefault = reply.project_default === true;
    setOffer(reply);
    setImplementer(onDefault ? PROJECT_DEFAULT : preselect(reply, "implementer"));
    setReviewer(onDefault ? PROJECT_DEFAULT : preselect(reply, "reviewer"));
  };
  const pick = (set, other, setOther, otherRole) => (name) => {
    set(name);
    if (name === PROJECT_DEFAULT) setOther(PROJECT_DEFAULT);
    else if (other === PROJECT_DEFAULT) setOther(preselect(offer, otherRole));
  };
  const onDefault = implementer === PROJECT_DEFAULT || reviewer === PROJECT_DEFAULT;
  const pickers =
    offer === null ? null : (
      <LaunchPickers
        profiles={offer.profiles}
        projectDefault={offer.project_default === true}
        implementer={implementer}
        reviewer={reviewer}
        onImplementer={pick(setImplementer, reviewer, setReviewer, "reviewer")}
        onReviewer={pick(setReviewer, implementer, setImplementer, "implementer")}
      />
    );
  return {
    begin,
    pickers,
    body: onDefault ? {} : { implementer, reviewer },
    phrase: onDefault ? "the project's default agents" : implementer + " as implementer and " + reviewer + " as reviewer",
  };
}

// The popup's launch picker, "Start with…" on a pending feature: it reads the launch profiles, preselects the
// implementer and reviewer defaults, and asks with the picked pair before posting them to the start route.
// A refused read or start shows the server's reason.
function LaunchAction({ feature, control }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState("");
  const [run, setRun] = useState("");
  const choice = useLaunchChoice();
  const startPath = controlPath(control, "features/" + encodeURIComponent(feature.name) + "/runs");
  const blocked = blockedOf(control);
  const ask = async () => {
    setNote("");
    setPhase("checking");
    const { signedOut, reply, text } = await readLaunchProfiles(control, true);
    if (signedOut) return;
    if (reply !== null) {
      choice.begin(reply);
      setPhase("asking");
      return;
    }
    setNote(text);
    setPhase("idle");
  };
  const send = async () => {
    setPhase("sending");
    let text = "The run could not be started.";
    try {
      const response = await actionRequest(startPath, control.token, choice.body);
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        const run = body !== null && typeof body.run === "string" ? body.run : "";
        setNote(withWarning(run === "" ? "Started." : "Started run " + run + ".", body));
        setRun(run);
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
  const asked = "Start " + feature.name + " with " + choice.phrase + "?";
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" className="secondary-button" data-start-with="" disabled={blocked !== null} title={blocked ?? undefined} onClick={ask}><Icon name="sliders" size={16} />Start with…</button> : null}
      {phase === "checking" ? <span role="status">Checking…</span> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={asked} answer="Yes, start" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")}>
          {choice.pickers}
        </Confirm>
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{note}</span> : null}
      {phase === "done" ? <OpenRun projectId={control.projectId} run={run} /> : null}
    </div>
  );
}

// What the project's runs say about a feature: the stage of its latest run, and when it last moved
// (the latest run activity or the ledger entry, whichever is newer).
function featureFacts(feature, runs) {
  const mine = runs.filter((run) => run.feature === feature.name).sort((a, b) => whenOf(b.updated_at ?? b.started_at) - whenOf(a.updated_at ?? a.started_at));
  const latest = mine.length > 0 ? mine[0] : null;
  const times = [feature.recorded_at ?? null, latest === null ? null : latest.updated_at ?? latest.started_at].filter((time) => whenOf(time) > 0);
  const updated = times.length === 0 ? null : times.reduce((best, time) => (whenOf(time) > whenOf(best) ? time : best));
  return { stage: latest === null || !latest.stage ? null : latest.stage, updated, runs: mine };
}

// The project's runs give one feature its stage and run history (read only on its own page). Reading them is a courtesy: when they cannot be
// read the features still show, just without a stage.
function useFeatureRuns(token, projectId, reloads, enabled) {
  const [runs, setRuns] = useState([]);
  useEffect(() => {
    if (!enabled) return undefined;
    let current = true;
    const controller = new AbortController();
    (async () => {
      try {
        const response = await get("/api/projects/" + encodeURIComponent(projectId) + "/runs", token, controller.signal);
        if (!current || !response.ok) return;
        const parsed = parseOrchestrations(await response.json());
        if (current) setRuns(parsed === null ? [] : parsed.rows);
      } catch (unreadable) {
        // no stages, nothing more
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, projectId, reloads, enabled]);
  return runs;
}

// "in alpha" for the every-project list's buttons and questions, so each names the project it sends to.
const placeSuffix = (place) => (place === null ? "" : " in " + place);
const featuresPhrase = (names, place) => names.length + (names.length === 1 ? " feature" : " features") + placeSuffix(place) + ": " + names.join(", ");

// Promote marked: it asks once, then sends one promote request per marked draft in ledger order, so the
// server audits each on its own; there is no bulk route. A refused sign-in stops the rest.
function PromoteMarked({ names, control, onFinished, place = null }) {
  const [phase, setPhase] = useState("idle");
  const label = "Promote " + names.length + placeSuffix(place);
  const send = async () => {
    setPhase("sending");
    const results = [];
    for (const name of names) {
      let text = name + ": it could not be promoted.";
      let ok = false;
      try {
        const response = await actionRequest(controlPath(control, "features/" + encodeURIComponent(name) + "/promote"), control.token);
        if (response.status === 401) return;
        const body = await jsonOrNull(response);
        ok = response.ok;
        // A quick fix approved but not queued says so and how to queue it.
        if (ok) text = withWarning("Promoted " + name + "; it is pending.", body);
        else if (response.status === 403) text = name + ": Not allowed.";
        else if (body !== null && typeof body.error === "string") text = name + ": " + body.error;
      } catch (unreachable) {
        text = name + ": The server could not be reached.";
      }
      results.push({ name, ok, text });
    }
    setPhase("idle");
    onFinished(results);
  };
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" className="secondary-button" data-promote-marked onClick={() => setPhase("asking")}><Icon name="arrowUp" size={16} />{label}</button> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={"Promote " + featuresPhrase(names, place) + "?"} answer="Yes, promote" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")} />
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
    </div>
  );
}

// The marked features in dependency order: each comes after the marked features it depends on, and
// otherwise in ledger order.
function dependencyOrder(features, names) {
  const marked = features.filter((feature) => names.includes(feature.name));
  const placed = [];
  const place = (feature, seen) => {
    if (placed.includes(feature.name) || seen.includes(feature.name)) return;
    for (const dep of Array.isArray(feature.depends_on) ? feature.depends_on : []) {
      const before = marked.find((entry) => entry.name === dep);
      if (before) place(before, [...seen, feature.name]);
    }
    placed.push(feature.name);
  };
  marked.forEach((feature) => place(feature, []));
  return placed;
}

// The popup's launch marked: "Start N" reads the launch profiles and asks with the picked pair. One marked
// feature starts a plain run of it; two or more start one group run, sent as one start at the first feature
// with the whole group in the order given, and the one run started or refused is reported.
function StartMarked({ names, control, onFinished, place = null }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState("");
  const choice = useLaunchChoice();
  const label = "Start " + names.length + placeSuffix(place);
  const grouped = names.length > 1;
  const blocked = blockedOf(control);
  const ask = async () => {
    setNote("");
    setPhase("checking");
    const { signedOut, reply, text } = await readLaunchProfiles(control, true);
    if (signedOut) return;
    if (reply !== null) {
      choice.begin(reply);
      setPhase("asking");
      return;
    }
    setNote(text);
    setPhase("idle");
  };
  const send = async () => {
    setPhase("sending");
    const name = names.join(", ");
    let text = name + ": the run could not be started.";
    let ok = false;
    let started = "";
    try {
      const body = grouped ? { group: names, ...choice.body } : choice.body;
      const response = await actionRequest(controlPath(control, "features/" + encodeURIComponent(names[0]) + "/runs"), control.token, body);
      if (response.status === 401) return;
      const reply = await jsonOrNull(response);
      ok = response.ok;
      const run = reply !== null && typeof reply.run === "string" ? reply.run : "";
      if (ok) {
        const what = grouped ? "group run" : "run";
        text = withWarning(run === "" ? "Started " + name + "." : "Started " + what + " " + run + " for " + name + ".", reply);
        started = run;
      }
      else if (response.status === 403) text = name + ": Not allowed.";
      else if (reply !== null && typeof reply.error === "string") text = name + ": " + reply.error;
    } catch (unreachable) {
      text = name + ": The server could not be reached.";
    }
    setPhase("idle");
    onFinished([{ name, ok, text, run: started, projectId: control.projectId }]);
  };
  const asked = "Start " + featuresPhrase(names, place) + (grouped ? " as one group run" : "") + " with " + choice.phrase + "?";
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" className="primary-button" data-start-marked disabled={blocked !== null} title={blocked ?? undefined} onClick={ask}><Icon name="play" size={16} />{label}</button> : null}
      {phase === "checking" ? <span role="status">Checking…</span> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={asked} answer="Yes, start" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")}>
          {choice.pickers}
        </Confirm>
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className="run-action-note error-text">{note}</span> : null}
    </div>
  );
}

// Sends features to the project's run queue: the server starts each in turn when its limits allow, and
// never on its own approval. One request for all of them, so the server audits them as one change.
async function queueFeatures(control, names) {
  try {
    const response = await actionRequest(controlPath(control, "queue"), control.token, { features: names });
    if (response.status === 401) return { signedOut: true };
    const reply = await jsonOrNull(response);
    if (response.ok) return { ok: true, text: "Queued " + names.join(", ") + "." };
    if (response.status === 403) return { ok: false, text: "Not allowed." };
    return { ok: false, text: reply !== null && typeof reply.error === "string" ? reply.error : "They could not be queued." };
  } catch (unreachable) {
    return { ok: false, text: "The server could not be reached." };
  }
}

// "Queue" on a pending feature's page: asks, then adds it to the end of the project's queue.
function QueueAction({ feature, control }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState(null);
  const send = async () => {
    setPhase("sending");
    const result = await queueFeatures(control, [feature.name]);
    if (result.signedOut) return;
    setNote(result);
    setPhase("idle");
  };
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" className="secondary-button" data-queue-feature onClick={() => { setNote(null); setPhase("asking"); }}><Icon name="clock" size={16} />Queue</button> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={"Queue " + feature.name + "?"} detail="The server starts it when the project's limits and queue hours allow." answer="Yes, queue" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")} />
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== null ? <span role="status" className={note.ok ? "run-action-note" : "run-action-note error-text"}>{note.text}</span> : null}
    </div>
  );
}

// "Queue N" for the marked pending features: asks once, then queues them in dependency order.
function QueueMarked({ names, control, onFinished, place = null }) {
  const [phase, setPhase] = useState("idle");
  const send = async () => {
    setPhase("sending");
    const result = await queueFeatures(control, names);
    if (result.signedOut) return;
    setPhase("idle");
    onFinished([{ name: names.join(", "), ok: result.ok, text: result.text }]);
  };
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" className="secondary-button" data-queue-marked onClick={() => setPhase("asking")}><Icon name="clock" size={16} />{"Queue " + names.length + placeSuffix(place)}</button> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={"Queue " + featuresPhrase(names, place) + "?"} detail="The server starts each when the project's limits and queue hours allow." answer="Yes, queue" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")} />
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
    </div>
  );
}

// A sideways swipe across a row: left (onSwipe(true)) or right (onSwipe(false)) when it moved more across than
// down, so scrolling the list is not mistaken for one.
function swipeHandlers(touchAt, onSwipe) {
  return {
    onTouchStart: (event) => {
      const point = event.touches[0];
      touchAt.current = point ? { x: point.clientX, y: point.clientY } : null;
    },
    onTouchEnd: (event) => {
      const from = touchAt.current;
      const point = event.changedTouches[0];
      touchAt.current = null;
      if (!from || !point) return;
      const dx = point.clientX - from.x;
      if (Math.abs(dx) > 40 && Math.abs(dx) > Math.abs(point.clientY - from.y)) onSwipe(dx < 0);
    },
  };
}

// The action a swipe reveals on a phone, beside the row's state: Promote for a draft, Start for a pending feature.
function SwipeButton({ feature, onPress }) {
  const draft = feature.status === "draft";
  const kind = draft ? "data-swipe-promote" : "data-swipe-start";
  return (
    <button type="button" className="primary-button" {...{ [kind]: feature.name }} onClick={onPress}>
      <Icon name={draft ? "arrowUp" : "play"} size={16} />{draft ? "Promote" : "Start"}
    </button>
  );
}

// One feature's Start (pending) or Promote (draft), on its page or under a swiped row; a swiped row's opens
// on its question, and cancelling it closes the row's action. Keyed by the feature's status where it is shown,
// so a draft just promoted offers a fresh Start rather than the finished Promote.
// A start while the server waits to restart still goes ahead, but the restart then waits for that run too.
const RESTART_START_QUESTION = "orq will restart after this run; start anyway?";

// blockedNote: whether Start shows why it is held back beside it; a feature's page shows that once under its actions instead.
function FeatureAction({ feature, control, asking = false, onCancel = null, blockedNote = true }) {
  const name = encodeURIComponent(feature.name);
  const shared = { token: control.token, onDone: control.onDone, tone: "primary", asking, onCancel, blockedNote };
  return feature.status === "pending"
    ? <RunAction {...shared} kind="start" label="Start" icon="play" opensIn={control.projectId} blocked={blockedOf(control)} question={control.restartPending === true ? RESTART_START_QUESTION : "Start " + feature.name + "?"} path={controlPath(control, "features/" + name + "/runs")} done={(run, body) => withWarning(run === "" ? "Started." : "Started run " + run + ".", body)} />
    : <RunAction {...shared} kind="promote" label="Promote" icon="arrowUp" question={"Promote " + feature.name + "?"} path={controlPath(control, "features/" + name + "/promote")} done={(_, reply) => withWarning("Promoted " + (typeof reply.feature === "string" ? reply.feature : feature.name) + "; it is pending.", reply)} />;
}

const LONG_PRESS_MS = 500;
const LONG_PRESS_SLOP = 10;

function FeatureList({ features, showProject = false, control = null, scope = null }) {
  const [query, setQuery] = useState("");
  const [state, setState] = useState("all");
  const [kind, setKind] = useKindFilter();
  const [page, setPage] = useState(0);
  const [marked, setMarked] = useState([]);
  const [results, setResults] = useState([]);
  const [swiped, setSwiped] = useState(null);
  const [asking, setAsking] = useState(null);
  const [selecting, setSelecting] = useState(false);
  const [scopeShown, setScopeShown] = useState(scope);
  // On a phone the bar is a sheet fixed over the list's end that grows with each project's buttons, Start's
  // question or a refusal, so the list keeps the sheet's measured height free below its last row.
  const [sheetHeight, setSheetHeight] = useState(null);
  const watchSheet = useCallback((bar) => {
    if (bar === null) return undefined;
    const measure = () => setSheetHeight(Math.ceil(bar.getBoundingClientRect().height));
    measure();
    if (typeof ResizeObserver !== "function") return () => setSheetHeight(null);
    const watch = new ResizeObserver(measure);
    watch.observe(bar);
    return () => {
      watch.disconnect();
      setSheetHeight(null);
    };
  }, []);
  const touchAt = useRef(null);
  const press = useRef({ timer: null, from: null, fired: false });
  useEffect(() => () => clearTimeout(press.current.timer), []);
  // Selection mode is a phone's: a wide screen has no Select button and shows its marks anyway, so a long
  // press there is a plain tap, and a phone turned wide leaves the mode with its marks kept.
  const phone = usePhone();
  if (!phone && selecting) setSelecting(false);
  // Another project's list leaves selection mode and drops its marks.
  if (scope !== scopeShown) {
    setScopeShown(scope);
    if (selecting) {
      setSelecting(false);
      setMarked([]);
    }
  }
  const adder = control === null ? null : <FeatureEditor features={features} control={control} />;
  if (features.length === 0) {
    return (
      <>
        {adder}
        <p>{showProject ? "No features in any project yet." : "No features in this project's ledger."}</p>
      </>
    );
  }
  const states = [...FEATURE_GROUPS, ...[...new Set(features.map((feature) => feature.status))].filter((status) => !FEATURE_GROUPS.includes(status))];
  const needle = query.trim().toLowerCase();
  const shown = unfinishedFirst(features).filter((feature) => (state === "all" || feature.status === state) && matchesKind(kind, feature.kind) && feature.name.toLowerCase().includes(needle));
  const pages = Math.max(1, Math.ceil(shown.length / FEATURES_PER_PAGE));
  const at = Math.min(page, pages - 1);
  const visible = shown.slice(at * FEATURES_PER_PAGE, (at + 1) * FEATURES_PER_PAGE);
  // A draft can be marked to promote and a pending feature to start, when its project allows actions: a row of
  // the every-project list carries its own project's control. Promotes go out in ledger order and starts in
  // dependency order, whatever order the marks were made in, each project's to that project.
  const controlOf = (feature) => (feature.control === undefined ? control : feature.control);
  const keyOf = (feature) => feature.projectId + "/" + feature.name;
  const markable = (feature) => controlOf(feature) !== null && (feature.status === "draft" || feature.status === "pending");
  const groups = [...new Set(features.filter(markable).map((feature) => feature.projectId))].map((projectId) => {
    const own = features.filter((feature) => feature.projectId === projectId && markable(feature));
    const names = own.filter((feature) => marked.includes(keyOf(feature))).map((feature) => feature.name);
    return {
      projectId,
      control: controlOf(own[0]),
      place: showProject ? own[0].projectName : null,
      promote: own.filter((feature) => feature.status === "draft" && names.includes(feature.name)).map((feature) => feature.name),
      start: dependencyOrder(own.filter((feature) => feature.status === "pending"), names),
    };
  }).filter((group) => group.promote.length > 0 || group.start.length > 0);
  const toggle = (key) => setMarked((now) => (now.includes(key) ? now.filter((entry) => entry !== key) : [...now, key]));
  // On a phone, selection mode shows the marks and turns a tap on a row into a toggle of its mark.
  const enterSelecting = () => {
    setSwiped(null);
    setAsking(null);
    setSelecting(true);
  };
  const leaveSelecting = () => {
    setMarked([]);
    setSelecting(false);
  };
  // A change of filter, state or page leaves selection mode, so no mark is left on a row out of sight.
  const refilter = (change) => {
    change();
    if (selecting) leaveSelecting();
  };
  const tapRow = (feature) => (event) => {
    if (!selecting || !markable(feature) || event.target.matches("[data-mark]")) return;
    event.preventDefault();
    toggle(keyOf(feature));
  };
  // A finger held still on a markable row for LONG_PRESS_MS enters selection mode with that row marked; a move
  // past LONG_PRESS_SLOP pixels or a lift first is a scroll or a tap. The click the lift sends is swallowed so the
  // press does not also open the feature.
  const stopPress = () => {
    clearTimeout(press.current.timer);
    press.current.timer = null;
    press.current.from = null;
  };
  const rowTouch = (feature) => {
    const swipe = swipeHandlers(touchAt, (left) => setSwiped(left ? keyOf(feature) : null));
    return {
      onTouchStart: (event) => {
        swipe.onTouchStart(event);
        stopPress();
        press.current.fired = false;
        const point = event.touches[0];
        if (!point || !phone) return;
        press.current.from = { x: point.clientX, y: point.clientY };
        press.current.timer = setTimeout(() => {
          press.current.timer = null;
          press.current.from = null;
          press.current.fired = true;
          const key = keyOf(feature);
          enterSelecting();
          setMarked((now) => (now.includes(key) ? now : [...now, key]));
        }, LONG_PRESS_MS);
      },
      onTouchMove: (event) => {
        const from = press.current.from;
        const point = event.touches[0];
        if (from && point && Math.hypot(point.clientX - from.x, point.clientY - from.y) > LONG_PRESS_SLOP) stopPress();
      },
      onTouchEnd: (event) => {
        stopPress();
        swipe.onTouchEnd(event);
      },
      onTouchCancel: stopPress,
    };
  };
  // A press whose lift sent no click must not swallow the next tap's.
  const forgetPress = () => {
    press.current.fired = false;
  };
  const swallowPressClick = (event) => {
    if (!press.current.fired) return;
    press.current.fired = false;
    event.preventDefault();
    event.stopPropagation();
  };
  const selectedCount = groups.reduce((sum, group) => sum + group.promote.length + group.start.length, 0);
  const finished = (group) => (done) => {
    setMarked([]);
    setResults(done);
    if (done.some((result) => result.ok)) {
      setSelecting(false);
      group.control.onDone();
    }
  };
  return (
    <div className={selecting ? "feature-list selecting" : "feature-list"} style={selecting && sheetHeight !== null ? { "--marked-actions-height": sheetHeight + "px" } : undefined}>
      <div className="feature-filters">
        <label className="search-box">
          <Icon name="search" size={18} />
          <input type="search" data-feature-search aria-label="Search features" placeholder="Search features" autoComplete="off" spellCheck={false} value={query} onChange={(event) => refilter(() => { setQuery(event.target.value); setPage(0); })} />
        </label>
        <select data-feature-status aria-label="State" value={state} onChange={(event) => refilter(() => { setState(event.target.value); setPage(0); })}>
          <option value="all">State: All</option>
          {states.map((name) => (
            <option key={name} value={name}>{featureStateWord(name)}</option>
          ))}
        </select>
        <KindFilter attribute="data-feature-kind" value={kind} onChange={(next) => refilter(() => { setKind(next); setPage(0); })} />
        {adder}
        {features.some(markable) ? (
          <button type="button" className="select-mode" data-select-mode aria-pressed={selecting ? "true" : "false"} onClick={selecting ? leaveSelecting : enterSelecting}>{selecting ? "Done" : "Select"}</button>
        ) : null}
      </div>
      {groups.length > 0 ? (
        <div className="marked-actions" ref={watchSheet}>
          {selecting ? <span className="selected-count" data-selected-count aria-live="polite">{selectedCount + " selected"}</span> : null}
          {groups.map((group) => (
            <div className="marked-group" key={group.projectId}>
              {group.promote.length > 0 ? <PromoteMarked names={group.promote} control={group.control} place={group.place} onFinished={finished(group)} /> : null}
              {group.start.length > 0 ? <StartMarked names={group.start} control={group.control} place={group.place} onFinished={finished(group)} /> : null}
              {group.start.length > 0 ? <QueueMarked names={group.start} control={group.control} place={group.place} onFinished={finished(group)} /> : null}
              {group.start.length > 0 ? <BlockedNote reason={blockedOf(group.control)} /> : null}
            </div>
          ))}
        </div>
      ) : null}
      {results.length > 0 ? (
        <ul className="marked-results" role="status">
          {results.map((result) => (
            <li key={result.name} data-marked-result className={result.ok ? "run-action-note" : "run-action-note error-text"}><span>{result.text}</span>{result.ok && typeof result.run === "string" ? <OpenRun projectId={result.projectId} run={result.run} /> : null}</li>
          ))}
        </ul>
      ) : null}
      {shown.length === 0 ? <p>No features match the filters.</p> : null}
      {shown.length > 0 ? (
        <div className="feature-table-wrap">
          <table className="feature-table">
            <thead>
              <tr><th scope="col">Feature <span className="feature-count" data-feature-count>{shown.length}</span></th><th scope="col">State</th></tr>
            </thead>
            <tbody>
              {visible.map((feature) => (
                <Fragment key={keyOf(feature)}>
                <tr className={"feature" + (swiped === keyOf(feature) ? " swiped" : "") + (marked.includes(keyOf(feature)) ? " marked" : "")} data-feature-row={feature.name} onClick={tapRow(feature)} onClickCapture={swallowPressClick} {...(markable(feature) && !selecting ? rowTouch(feature) : { onTouchStart: forgetPress })}>
                  <td>
                    {markable(feature) ? <input type="checkbox" className="feature-mark" data-mark={feature.name} aria-label={"Mark " + feature.name} checked={marked.includes(keyOf(feature))} onChange={() => toggle(keyOf(feature))} /> : null}
                    <a className="feature-link" href={featureHref(feature.projectId, feature.name)} data-feature-open={feature.name} onClick={(event) => { if (selecting && markable(feature)) return; if (isPlainLeftClick(event)) { event.preventDefault(); navigate(featureHref(feature.projectId, feature.name)); } }}>{feature.name}</a>
                    <FrontendBadge kind={feature.kind} />
                    {feature.quick_fix === true ? <StatusPill label="Quick fix" icon="sparkle" tone="neutral" data-quick-fix /> : null}
                    {showProject ? <span className="feature-project"data-feature-project={feature.projectId}>{feature.projectName}</span> : null}
                  </td>
                  <td>
                    <span className="feature-state-cell">
                      <FeatureState status={feature.status} />
                      {swiped === keyOf(feature) && markable(feature) ? <SwipeButton feature={feature} onPress={() => { setSwiped(null); setAsking(keyOf(feature)); }} /> : null}
                    </span>
                  </td>
                </tr>
                {asking === keyOf(feature) ? (
                  <tr>
                    <td colSpan={2} className="row-question"><FeatureAction feature={feature} control={controlOf(feature)} asking onCancel={() => setAsking(null)} /></td>
                  </tr>
                ) : null}
                </Fragment>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
      <Pager at={at} pages={pages} onPage={(next) => refilter(() => setPage(next))} />
    </div>
  );
}

// One feature: its status, description, dependencies (each a link to that feature), the runs made
// for it, and the action to start one when it is pending or to promote it when it is a draft.
const FEATURE_TABS = [["description", "Description"], ["test", "Test file"], ["dependencies", "Dependencies"], ["runs", "Runs"]];

// A draft moved from Todo with "Queue once approved" says so, with a Don't queue that drops the wish and
// then says it won't be queued.
function QueueWish({ feature, control }) {
  const [wished, setWished] = useState(false);
  const [dropped, setDropped] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const path = API_PROJECTS + "/" + encodeURIComponent(control.projectId) + "/features/" + encodeURIComponent(feature.name) + "/queue-wish";
  useEffect(() => {
    const controller = new AbortController();
    (async () => {
      try {
        const response = await get(path, control.token, controller.signal);
        const body = response.ok ? await jsonOrNull(response) : null;
        if (!controller.signal.aborted) setWished(body !== null && body.queue_when_approved === true);
      } catch (unreachable) {
        // Unknown: nothing is said.
      }
    })();
    return () => controller.abort();
  }, [path]);
  if (dropped) {
    return (
      <div className="queue-wish" data-queue-wish>
        <span role="status">Won't be queued.</span>
      </div>
    );
  }
  if (!wished) return null;
  const drop = async () => {
    setBusy(true);
    setNote("");
    const why = await todoSend(path, control.token,{ queue_when_approved: false }, "The wish could not be dropped.");
    if (why === undefined) return;
    setBusy(false);
    if (why === null) setDropped(true);
    else setNote(why);
  };
  return (
    <div className="queue-wish" data-queue-wish>
      <span>Will be queued when approved</span>
      <button type="button" data-queue-wish-cancel disabled={busy} onClick={drop}>Don't queue</button>
      {note !== "" ? <span role="status" className="run-action-note error-text">{note}</span> : null}
    </div>
  );
}

// The Frontend switch: sets the feature's kind through the kind action; a refusal leaves it as it was and says why.
function FrontendSwitch({ feature, control }) {
  const [kind, setKind] = useState(kindOf(feature.kind));
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const path = API_PROJECTS + "/" + encodeURIComponent(control.projectId) + "/features/" + encodeURIComponent(feature.name) + "/kind";
  const flip = async () => {
    const next = kind === "frontend" ? "standard" : "frontend";
    setBusy(true);
    setNote("");
    const why = await todoSend(path, control.token,{ kind: next }, "The kind could not be set.");
    if (why === undefined) return;
    setBusy(false);
    if (why !== null) {
      setNote(why);
      return;
    }
    setKind(next);
    control.onDone();
  };
  return (
    <span className="frontend-switch">
      <button type="button" role="switch" className="follow-switch" data-frontend-switch aria-checked={kind === "frontend" ? "true" : "false"} disabled={busy} onClick={flip}>
        <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
        <span>Frontend</span>
      </button>
      {note !== "" ? <span role="status" className="run-action-note error-text">{note}</span> : null}
    </span>
  );
}

// What a feature awaiting delivery waits on: the run (a link to its page) and the branch it was built on.
function HeldBy({ feature, projectId }) {
  const run = typeof feature.held_by === "string" && feature.held_by !== "" ? feature.held_by : null;
  const branch = typeof feature.held_on === "string" && feature.held_on !== "" ? feature.held_on : null;
  if (run === null && branch === null) return null;
  const href = run !== null && RUN_ID.test(run) ? runHref(projectId, run) : null;
  return (
    <p className="muted feature-held" data-feature-held>
      {"Waiting for "}
      {run === null ? "its run" : href === null ? <code data-held-by>{run}</code> : <a data-held-by href={href} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{run}</a>}
      {" to deliver it"}
      {branch === null ? null : <>{", built on "}<code data-held-on>{branch}</code></>}
    </p>
  );
}

// The implementer a feature asks for, as one line: its own model and effort as set, else the project's default
// (the server's `implementer_default`) marked "(project default)"; a default without an effort says so.
function featureImplementerLine(feature) {
  const own = (value) => (typeof value === "string" && value !== "" ? value : null);
  // A default the server could not work out is absent, which is not the same as one that sets no effort.
  const known = feature.implementer_default !== null && typeof feature.implementer_default === "object";
  const fallback = known ? feature.implementer_default : {};
  const model = own(feature.model);
  const effort = own(feature.effort);
  const defaultModel = own(fallback.model);
  const defaultEffort = own(fallback.effort);
  const modelPart = model !== null ? model : defaultModel !== null ? defaultModel + " (project default)" : "model not known";
  const effortPart = effort !== null ? "effort " + effort : defaultEffort !== null ? "effort " + defaultEffort + " (project default)" : known ? "effort not set" : "effort not known";
  return "Implementer: " + modelPart + ", " + effortPart;
}

function FeatureDetail({ feature, features, runs, projectId, control }) {
  const [tab, setTab] = useState("description");
  // Whether the Improve draft popup is open.
  const [improving, setImproving] = useState(false);
  const known = new Set(features.map((entry) => entry.name));
  const facts = featureFacts(feature, runs);
  const listPath = "/projects/" + encodeURIComponent(projectId) + "/features";
  return (
    <>
      <section className="card feature-detail">
        <div className="feature-detail-head">
          <button type="button" className="back-arrow" data-back="features" aria-label="Back to features" onClick={() => navigate(listPath)}><Icon name="arrowLeft" size={22} /></button>
          <div className="feature-detail-title">
            <div className="feature-detail-line">
              <h2>{feature.name}</h2>
              <FeatureState status={feature.status} />
              {feature.quick_fix === true ? <StatusPill label="Quick fix" icon="sparkle" tone="neutral" data-quick-fix /> : null}
            </div>
            <p className="feature-detail-sub">{[...(validTime(facts.updated) === null ? [] : [<Fragment key="u">{"Updated "}<Moment at={facts.updated} /></Fragment>]), ...(validTime(feature.recorded_at ?? null) === null ? [] : [<Fragment key="r">{"Recorded "}<Moment at={feature.recorded_at} /></Fragment>])].flatMap((part, index) => (index === 0 ? [part] : [" · ", part]))}</p>
            <p className="feature-detail-sub" data-ledger-kind>{"Kind: " + ledgerKindOf(feature.ledger_kind)}</p>
            <p className="feature-detail-sub" data-feature-implementer>{featureImplementerLine(feature)}</p>
          </div>
        </div>
        {control !== null ? (
          <div className="feature-detail-actions">
            {feature.status === "pending" || feature.status === "draft" ? <FeatureAction key={feature.status} feature={feature} control={control} blockedNote={false} /> : null}
            {feature.status === "pending" ? <LaunchAction feature={feature} control={control} /> : null}
            {feature.status === "pending" ? <QueueAction feature={feature} control={control} /> : null}
            <FeatureEditor key={feature.name} name={feature.name} features={features} control={control} />
            <button type="button" className="primary-button" data-improve-draft onClick={() => setImproving(true)}><Icon name="doc" size={16} />Improve draft</button>
            <FrontendSwitch key={feature.name + "/" + kindOf(feature.kind)} feature={feature} control={control} />
          </div>
        ) : null}
        {control !== null && feature.status === "pending" ? <BlockedNote reason={blockedOf(control)} /> : null}
        {feature.status === "awaiting_delivery" ? <HeldBy feature={feature} projectId={projectId} /> : null}
        {typeof feature.design_package === "string" && feature.design_package !== "" ? (
          <p className="muted" data-design-package>Design package: <code>{"designs/" + feature.design_package + "/"}</code></p>
        ) : kindOf(feature.kind) === "frontend" ? (
          <p className="muted" data-design-package>No design package found</p>
        ) : null}
        {control !== null && kindOf(feature.kind) === "frontend" ? <PackageUpload key={feature.name} feature={feature} control={control} /> : null}
        {control !== null && improving ? <DraftWithOrqDialog draft={{ project: projectId, name: feature.name }} token={control.token} onClose={() => setImproving(false)} /> : null}
        {control !== null && feature.status === "draft" ? <QueueWish key={feature.name} feature={feature} control={control} /> : null}
        <div className="feature-tabs" role="tablist" aria-label="Feature details">
          {FEATURE_TABS.map(([id, label]) => (
            <button key={id} type="button" role="tab" id={"feature-tab-" + id} aria-selected={tab === id ? "true" : "false"} aria-controls="feature-panel" data-feature-tab={id} onClick={() => setTab(id)}>{label}</button>
          ))}
        </div>
        <div className="feature-panel" id="feature-panel" role="tabpanel" aria-labelledby={"feature-tab-" + tab}>
          {tab === "description" ? (feature.description ? <Markdown text={feature.description} /> : <p className="muted">No description.</p>) : null}
          {tab === "test" ? (feature.test_file ? <p><code data-test-file>{feature.test_file}</code></p> : <p className="muted">No test file recorded.</p>) : null}
          {tab === "runs" ? (
          facts.runs.length === 0 ? <p>No runs for this feature yet.</p> : (
            <ul>
              {facts.runs.map((run) => (
                <li key={run.run_id} className="run">
                  <span className="run-id">{run.run_id}</span>
                  <RunState state={run.state} />
                  {run.stage ? <span>{"Stage: " + run.stage}</span> : null}
                  {RUN_ID.test(run.run_id) ? <button type="button" data-open={run.run_id} onClick={() => navigate("/projects/" + encodeURIComponent(projectId) + "/orchestrations/" + encodeURIComponent(run.run_id))}>Open timeline</button> : null}
                </li>
              ))}
            </ul>
          )
          ) : null}
          {tab === "dependencies" ? (feature.depends_on.length === 0 ? <p>No dependencies.</p> : <Dependencies names={feature.depends_on} known={known} hrefFor={(name) => featureHref(projectId, name)} />) : null}
        </div>
      </section>
    </>
  );
}

// Features carry the project they belong to, so one table can hold several projects' ledgers.
function tagged(rows, projectId, projectName) {
  return rows.map((feature) => ({ ...feature, projectId, projectName }));
}

// Each row carries its own project's control, so a project that allows actions offers them here too.
function AllFeatures({ token, projects, reloads, onRefresh, onRows }) {
  const toRows = (parsed, project) => {
    const control = parsed.actions ? { token, projectId: project.id, onDone: onRefresh, startBlocked: startBlockedOf(project) } : null;
    return tagged(parsed.rows, project.id, projectLabel(project)).map((feature) => ({ ...feature, control }));
  };
  const state = useEveryProject({ token, projects, reloads, part: "features", parse: parseFeatures, toRows });
  // No count when every project's ledger failed: "0 in progress" would claim what nobody knows.
  useEffect(() => {
    if (!state.loading) onRows(state.read === 0 && state.unread > 0 ? null : state.rows);
  }, [state.loading, state.rows, state.read, state.unread]);
  if (state.loading) {
    return (
      <div className="skeleton" role="status" aria-busy="true">
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="sr-only">Loading the features…</span>
      </div>
    );
  }
  return (
    <>
      {state.unread > 0 ? <p className="banner error-banner" role="alert"><Icon name="alert" size={18} />{state.unread === 1 ? "One project could not be read." : state.unread + " projects could not be read."}</p> : null}
      {state.read === 0 && state.unread > 0 ? null : <FeatureList features={state.rows} showProject />}
    </>
  );
}

// The Features page across every project: the header with the in-progress pill, the project picker,
// and the merged ledgers.
export function AllFeaturesPage({ token, reloads, onRefresh }) {
  const [rows, setRows] = useState(null);
  return (
    <Loaded key={API_PROJECTS} reloads={reloads} header={() => <PageHeader title="Features" subtitle="Every project's feature ledger" badge={inProgressBadge(rows)} onRefresh={onRefresh} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseProjects} draw={(projects) => (
      <>
        <ProjectSelect projects={projects} projectId={null} />
        <AllFeatures token={token} projects={projects} reloads={reloads} onRefresh={onRefresh} onRows={setRows} />
      </>
    )} />
  );
}

function archivedHref(projectId) {
  return "/projects/" + encodeURIComponent(projectId) + "/archived";
}

// The archive filter: "Archived (N)" opens the archive's own page, in the same tab.
function ArchivedList({ archived, projectId }) {
  if (archived === null || archived.length === 0) return null;
  return (
    <div className="archived-features card">
      <button type="button" data-archived-toggle onClick={() => navigate(archivedHref(projectId))}><Icon name="archive" size={16} />{"Archived (" + archived.length + ")"}</button>
    </div>
  );
}

// Over this many completed features the page offers to archive them.
const ARCHIVE_OVER = 200;

// "Archive completed (M)": reads what a dry run would move, asks with those counts, then archives.
function ArchiveCompleted({ completed, control }) {
  const [asking, setAsking] = useState(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const path = controlPath(control, "features/archive");
  const send = async (dry) => {
    const response = await actionRequest(path, control.token, { dry_run: dry });
    if (response.status === 401) return undefined;
    return { ok: response.ok, body: await jsonOrNull(response) };
  };
  const check = async () => {
    setBusy(true);
    setNote("");
    try {
      const result = await send(true);
      if (result === undefined) return;
      if (result.ok && result.body !== null && typeof result.body.archived === "number") setAsking(result.body);
      else setNote(result.body !== null && typeof result.body.error === "string" ? result.body.error : "The archive could not be checked.");
    } catch (unreachable) {
      setNote("The archive could not be checked.");
    }
    setBusy(false);
  };
  const confirm = async () => {
    setBusy(true);
    try {
      const result = await send(false);
      if (result === undefined) return;
      setAsking(null);
      if (result.ok) {
        setNote("Archived " + (result.body !== null && typeof result.body.archived === "number" ? result.body.archived : 0) + " features.");
        control.onDone();
      } else setNote(result.body !== null && typeof result.body.error === "string" ? result.body.error : "The features could not be archived.");
    } catch (unreachable) {
      setNote("The features could not be archived.");
    }
    setBusy(false);
  };
  const stripped = asking !== null && Array.isArray(asking.stripped) ? asking.stripped.length : 0;
  return (
    <div className="archive-completed">
      {asking === null ? <button type="button" className="danger-button" data-archive-completed disabled={busy} onClick={check}><Icon name="archive" size={16} />{"Archive completed (" + completed + ")"}</button> : (
        <Confirm question={"Archive " + asking.archived + " features?"} detail={stripped > 0 ? " Their names are dropped from " + stripped + " feature" + (stripped === 1 ? "" : "s") + "' dependencies." : null} answer="Yes, archive" tone="danger" busy={busy} onConfirm={confirm} onCancel={() => setAsking(null)} />
      )}
      {note !== "" ? <span role="status" className="run-action-note">{note}</span> : null}
    </div>
  );
}

// An archived feature's page: what it was, read-only. Not found when the archive has no such feature either.
function ArchivedDetail({ token, projectId, name, reloads }) {
  const { list: archived, failed, retry } = useArchived(token, projectId, reloads);
  if (failed) return <p role="alert">The archived features could not be read. <button type="button" data-archived-retry onClick={retry}>Retry</button></p>;
  if (archived === null) return <p>Loading the feature…</p>;
  const feature = archived.find((entry) => entry.name === name);
  if (feature === undefined) return <NotFound back={"/projects/" + encodeURIComponent(projectId) + "/features"} />;
  const deps = Array.isArray(feature.depends_on) ? feature.depends_on : [];
  return (
    <div className="card archived-feature" data-archived-feature={name}>
      <h2>{name}</h2>
      <p><FeatureState status={feature.status} /> <span className="muted">Archived, read-only</span></p>
      {typeof feature.description === "string" ? <p>{feature.description}</p> : null}
      {deps.length > 0 ? <p className="muted">{"Depended on: " + deps.join(", ")}</p> : null}
      {typeof feature.archived_at === "string" ? <p className="muted">{"Archived " + feature.archived_at}</p> : null}
    </div>
  );
}

// The list with the archive beside it: the Archived filter, and the archive action when it applies.
function ArchiveSection({ data, control, token, projectId, reloads, children }) {
  const { list: archived } = useArchived(token, projectId, reloads);
  const completed = data.rows.filter((feature) => feature.status === "completed").length;
  return (
    <>
      {control !== null && completed > ARCHIVE_OVER ? <ArchiveCompleted completed={completed} control={control} /> : null}
      {children}
      <ArchivedList archived={archived} projectId={projectId} />
    </>
  );
}

// The Features pages of one project: the list, or one feature's details when its name is given.
export function FeaturesPage({ token, projectId, projects, name, reloads, onRefresh }) {
  const runs = useFeatureRuns(token, projectId, reloads, name !== null);
  const featuresPath = "/api/projects/" + encodeURIComponent(projectId) + "/features";
  const control = (data) => (data.actions ? { token, projectId, onDone: onRefresh, startBlocked: data.startBlocked, restartPending: data.restartPending } : null);
  return (
    <>
      <Loaded key={featuresPath} reloads={reloads} header={(state) => (
        <>
          <PageHeader title={name === null ? "Features" : "Feature"} subtitle={name === null ? "The project's feature ledger" : name} badge={name === null ? inProgressBadge(state.data?.rows) : null} onRefresh={onRefresh} />
          <ProjectSelect projects={projects} projectId={projectId} />
        </>
      )} token={token} path={featuresPath} loading="Loading the features…" parse={parseFeatures} draw={(data) => {
        if (name === null) return <ArchiveSection data={data} control={control(data)} token={token} projectId={projectId} reloads={reloads}><FeatureList features={tagged(data.rows, projectId, projectId)} control={control(data)} scope={projectId} /></ArchiveSection>;
        const feature = data.rows.find((entry) => entry.name === name);
        return feature === undefined ? <ArchivedDetail token={token} projectId={projectId} name={name} reloads={reloads} /> :<FeatureDetail feature={feature} features={data.rows} runs={runs} projectId={projectId} control={control(data)} />;
      }} />
    </>
  );
}

// The pill beside the Features title: how many of the ledger's features are in progress, whatever
// the filters show.
function inProgressBadge(rows) {
  if (!Array.isArray(rows)) return null;
  const busy = rows.filter((feature) => feature.status === "in_progress").length;
  // Built and waiting for delivery is neither in progress nor completed: its own count, beside, when there is any.
  const built = rows.filter((feature) => feature.status === "awaiting_delivery").length;
  const pill = <StatusPill kind="in_progress" label={busy + " in progress"} className="running-badge" data-in-progress-count />;
  if (built === 0) return pill;
  return (
    <>
      {pill}
      <StatusPill label={built + " awaiting delivery"} icon={AWAITING_DELIVERY.icon} tone={AWAITING_DELIVERY.tone} className="running-badge" data-awaiting-delivery-count />
    </>
  );
}
