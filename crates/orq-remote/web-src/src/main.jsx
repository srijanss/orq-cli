// The review inbox page. The bearer token is typed in, held in one piece of state and sent as a
// header on each request. A copy is kept in this tab's sessionStorage only, so a refresh does not
// ask again and closing the tab forgets it; it goes nowhere else (no address, no other storage).
// Every string from the API is rendered as text.
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { Shell } from "./shell.jsx";
import { Icon } from "./icons.jsx";
import { ThemeChoice } from "./theme.jsx";
import { UNREACHABLE, authStatus, passkeyBlocker, passkeysAvailable, signOutOfSession } from "./passkey.js";
import { SESSION, get, whenSignedOut } from "./api.js";
import { currentPath, isPagePath, isPlainLeftClick, migrateLegacyHash, navigate, openAtDashboard, startArrivedPage, subscribeToLocation } from "./router.js";
import { reportConnection } from "./lib/connection.js";
import { LINE_CURSOR, LOG_FILE, MARKED_LINE } from "./lib/logs.js";
import { API_PROJECTS, API_SETTINGS, RUN_ID } from "./lib/paths.js";
import { parseProjects, projectLabel } from "./lib/projects.js";
import { parseOrchestrations } from "./lib/runs.js";
import { SETTINGS_CHANGED } from "./lib/settings.js";
import { APP_TITLE, tabTitle } from "./lib/titles.js";
import { Loaded, NotFound } from "./components/loaded.jsx";
import { PageHeader } from "./components/page-header.jsx";
import { ProjectSelect } from "./components/project-select.jsx";
import { SettingsHead } from "./components/settings.jsx";
import { stopPlanWatches } from "./components/draft-with-orq.jsx";
import { EnrolPasskey } from "./components/enrol-passkey.jsx";
import { UpdateBanner } from "./components/update-banner.jsx";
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
import { AllQueuesPage, QueueView, parseQueue } from "./pages/queue.jsx";
import { AskPanel, useAskAddress } from "./pages/ask.jsx";
import { TokenPrompt } from "./pages/sign-in.jsx";

// One message for every failed sign-in, so it never says which part failed.
const SIGN_IN_FAILED = "Could not sign in. Check the token and try again.";

// What a project's address shows: every page reads the project's own endpoints and stays under its address. An
// address with no page of its own is not found.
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
  if (match === null) return <NotFound title="Page not found" />;
  if (match[1] !== undefined && !RUN_ID.test(match[1])) return <NotFound />;
  return <ReviewsPage token={token} reloads={reloads} onRefresh={onRefresh} api={"/api/projects/" + encodeURIComponent(projectId) + "/reviews"} listPath={"/projects/" + encodeURIComponent(projectId) + "/reviews"} open={match[1]} projectId={projectId} projects={projects} />;
}

function SignedIn({ token, onSignOut = null, projectId = null, projects = null, todo = null, onTodoChanged = () => {}, banner = null }) {
  const [reloads, setReloads] = useState(0);
  const hash = useSyncExternalStore(subscribeToLocation, currentPath);
  if (projectId !== null && projects !== null && !projects.some((project) => project.id === projectId)) {
    return <NotFound />;
  }
  if (!isPagePath(hash)) {
    return <NotFound title="Page not found" />;
  }
  if (projectId !== null) {
    return <ProjectPage token={token} projectId={projectId} projects={projects} path={hash} reloads={reloads} onRefresh={() => setReloads(reloads + 1)} />;
  }
  if (hash === "/settings/audit") {
    return (
      <>
        <PageHeader title="Audit" subtitle="Recent remote actions, read only" back={{ path: "/settings", label: "Back to settings" }} onRefresh={() => setReloads(reloads + 1)} />
        <AuditPage reloads={reloads} token={token} />
      </>
    );
  }
  if (hash === "/settings") {
    return (
      <>
        <PageHeader title="Settings" subtitle="Global run settings" onRefresh={() => setReloads(reloads + 1)} />
        {banner}
        <div className="settings-page">
          {/* The passkeys are read before the settings; their card is placed lower by the stylesheet. */}
          <PasskeysCard token={token} onSignOut={onSignOut} />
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
        <Loaded key={API_PROJECTS} reloads={reloads} header={(state) => <><PageHeader title="Dashboard" subtitle="Monitor Orq projects and orchestration activity" onRefresh={() => setReloads(reloads + 1)} />{banner}</>} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseDashboard} draw={({ projects, machine, server }) => <Dashboard projects={projects} machine={machine} server={server} token={token} todo={todo} />} />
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
function Scoped({ token, onSignOut, banner }) {
  const path = useSyncExternalStore(subscribeToLocation, currentPath);
  useLayoutEffect(startArrivedPage, [path]);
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
  const opened = projects === null ? undefined : projects.find((project) => project.id === named);
  const known = opened !== undefined;
  const missing = match !== null && (named === null || (projects !== null && !known));
  const title = missing ? tabTitle(null, null) : tabTitle(path, known ? projectLabel(opened) : named);
  useEffect(() => {
    document.title = title;
  }, [title]);
  useEffect(() => () => {
    document.title = APP_TITLE;
  }, []);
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
      <SignedIn token={token} onSignOut={onSignOut} projectId={named} projects={projects} todo={todo} onTodoChanged={todoChanged} banner={banner} />
    </Shell>
  );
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

// The passkey prompt put off with "Not now": kept like the token, so it stays away for this tab's session.
const ENROL_LATER_KEY = "orq.enrol-later";

function keptLater() {
  try {
    return window.sessionStorage.getItem(ENROL_LATER_KEY) !== null;
  } catch (unavailable) {
    return false;
  }
}

function keepLater() {
  try {
    window.sessionStorage.setItem(ENROL_LATER_KEY, "1");
  } catch (unavailable) {
    // nothing to keep it in
  }
}

// How often the sign-in page asks again while the server cannot be reached.
const RETRY_MS = 15000;

function App() {
  const [token, setTokenState] = useState(keptToken);
  const [status, setStatus] = useState(null);
  const [later, setLater] = useState(keptLater);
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
  // Drawn by the Dashboard and Settings, under their header.
  const putOff = () => {
    keepLater();
    setLater(true);
  };
  const banner = !later && (first || blocker !== null) && (
    <div className="banner">
      {first && <EnrolPasskey token={active} onDone={refresh} />}
      {blocker !== null && <p className="passkey-blocker" role="status">{blocker}</p>}
      <button type="button" className="secondary-button" data-enrol-later onClick={putOff}>Not now</button>
    </div>
  );
  return <Scoped token={active} onSignOut={signOut} banner={banner} />;
}

migrateLegacyHash();
openAtDashboard();

createRoot(document.getElementById("app")).render(<><UpdateBanner /><App /></>);
