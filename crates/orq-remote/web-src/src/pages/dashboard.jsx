// The Dashboard and the Todo list's own page.
import { useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { readPins, writePins } from "../pins.js";
import { get, jsonOrNull, todoSend } from "../api.js";
import { navigate } from "../router.js";
import { parseFeatures } from "../lib/features.js";
import { API_PROJECTS, API_TODO, RUN_ID, WAITING } from "../lib/paths.js";
import { isCount, parseProjects, projectLabel } from "../lib/projects.js";
import { epochTime, validTime } from "../lib/time.js";
import { Confirm, useTabInside } from "../components/dialogs.jsx";
import { DraftWithOrqDialog } from "../components/draft-with-orq.jsx";
import { FeatureEditor } from "../components/feature-editor.jsx";
import { Moment } from "../components/moment.jsx";
import { ProjectChooser } from "../components/project-select.jsx";
import { Unpushed } from "../components/push.jsx";

// This machine's run limits as the listing gives them (its active runs, [runs] limits and free disk),
// or null when no machine limit is set or the answer is not one.
function parseMachine(machine) {
  const limit = (value) => value === null || (Number.isInteger(value) && value > 0);
  const ok = machine !== null && typeof machine === "object" && Number.isInteger(machine.active_runs) && machine.active_runs >= 0
    && limit(machine.max_active_runs) && limit(machine.min_free_disk_gb) && (machine.free_disk_gb === null || (typeof machine.free_disk_gb === "number" && machine.free_disk_gb >= 0));
  return ok ? machine : null;
}

// The server's own notice as the listing gives it: a restart it has pending (since when, the runs and the
// after-merge releases it waits for) and why it ignores the installed orq, each null when there is none
// or the answer is not one.
function parseServer(server) {
  const notice = server !== null && typeof server === "object" ? server : {};
  const pending = notice.pending_restart ?? null;
  const ok = pending !== null && typeof pending === "object" && validTime(pending.since) !== null
    && Array.isArray(pending.runs) && pending.runs.every((run) => typeof run === "string")
    && Number.isInteger(pending.releases) && pending.releases >= 0;
  const warning = typeof notice.installed_warning === "string" ? notice.installed_warning : null;
  return { pendingRestart: ok ? pending : null, installedWarning: warning };
}

export function parseDashboard(data) {
  const projects = parseProjects(data);
  return projects === null ? null : { projects, machine: parseMachine(data.machine ?? null), server: parseServer(data.server ?? null) };
}

// A UTC time as this browser's local HH:MM.
function clockTime(at) {
  const when = validTime(at);
  const two = (n) => String(n).padStart(2, "0");
  return two(when.getHours()) + ":" + two(when.getMinutes());
}

// The dashboard's line for serve's pending restart: how many runs it waits for, since when.
function RestartPending({ pending }) {
  const runs = pending.runs.length === 1 ? "1 run" : pending.runs.length + " runs";
  return (
    <p className="restart-pending" role="status" data-restart-pending>
      Restart pending, waiting for {runs} (since <time dateTime={pending.since} title={pending.since}>{clockTime(pending.since)}</time>)
    </p>
  );
}

// The dashboard's read-only line for the machine's run limits: how many runs are active of its
// limit, and its free disk against its floor.
function MachineRuns({ machine }) {
  const runs = machine.max_active_runs === null ? "Runs: " + machine.active_runs + " on this machine" : "Runs: " + machine.active_runs + " of " + machine.max_active_runs + " on this machine";
  const disk = machine.free_disk_gb === null ? null : machine.free_disk_gb + " GB free" + (machine.min_free_disk_gb === null ? "" : ", " + machine.min_free_disk_gb + " GB needed to start");
  return (
    <p className="machine-runs" data-machine-runs>
      <span>{runs}</span>
      {disk === null ? null : <span>{disk}</span>}
    </p>
  );
}

// The project last opened in this tab, so the Dashboard can mark it.
let lastProject = null;

export function setLastProject(id) {
  lastProject = id;
}

// A count that opens what it counts: a button to its page.
function CardStat({ icon, value, label, to, id }) {
  return (
    <button type="button" className="card-stat" data-card-stat={id} onClick={() => navigate(to)}>
      <Icon name={icon} size={16} />
      <span className="card-stat-value">{value}</span>
      <span className="card-stat-label">{label}</span>
    </button>
  );
}

// How many features the project has queued: 0 when nothing is, or the queue is unknown.
function queuedCount(queue) {
  return queue !== null && typeof queue === "object" && isCount(queue.count) ? queue.count : 0;
}

// The runs of a project whose MR merged and whose clean-up has not finished, as its card lists them.
function waitingCleanups(list) {
  if (!Array.isArray(list)) return [];
  return list.filter((waiting) => waiting !== null && typeof waiting === "object" && typeof waiting.run === "string" && RUN_ID.test(waiting.run) && typeof waiting.feature === "string" && typeof waiting.review === "string");
}

function ProjectCard({ project, selected = false, pinned = false, onPin = null, push = null }) {
  const base = "/projects/" + encodeURIComponent(project.id) + "/";
  const label = projectLabel(project);
  const reviewsName = project.reviews_waiting + (project.reviews_waiting === 1 ? " review waiting" : " reviews waiting");
  return (
    <li className={selected ? "project card selected" : "project card"} data-selected={selected ? project.id : undefined}>
      <button type="button" onClick={() => navigate("/projects/" + encodeURIComponent(project.id) + "/features")}>
        <Icon name="folder" />
        {label}
        <Icon name="chevronRight" />
      </button>
      {onPin !== null ? (
        <button type="button" className="pin-button" data-pin={project.id} aria-pressed={pinned ? "true" : "false"} aria-label={(pinned ? "Unpin " : "Pin ") + label} title={pinned ? "Unpin" : "Pin to the top"} onClick={onPin}>
          <Icon name="pin" size={18} />
        </button>
      ) : null}
      {project.available && project.reviews_waiting > 0 ? (
        <button type="button" className="status-pill tone-status-waiting card-reviews" data-card-stat={project.id + "/reviews"} aria-label={reviewsName} title={reviewsName} onClick={() => navigate(base + "reviews?status=" + WAITING)}>
          <Icon name="doc" size={16} />{project.reviews_waiting}
        </button>
      ) : null}
      {project.available ? (
        <div className="card-stats">
          <CardStat icon="flag" value={project.features} label="Features" to={base + "features"} id={project.id + "/features"} />
          <CardStat icon="play" value={Number.isInteger(project.max_active_runs) && project.active_runs !== null ? project.active_runs + " of " + project.max_active_runs : project.active_runs} label="Active runs" to={base + "orchestrations"} id={project.id + "/runs"} />
          <CardStat icon="clock" value={queuedCount(project.queue)} label="Queued" to={base + "queue"} id={project.id + "/queue"} />
        </div>
      ) : (
        <em>Unavailable</em>
      )}
      {typeof project.queue?.target_pull_warning === "string" ? (
        <p className="error-text" role="note" data-card-target-pull><Icon name="alert" size={16} />{project.queue.target_pull_warning}</p>
      ) : null}
      {waitingCleanups(project.cleanup).map((waiting) => (
        <button key={waiting.run} type="button" className="card-cleanup" data-card-cleanup={waiting.run} onClick={() => navigate(base + "orchestrations/" + encodeURIComponent(waiting.run))}>
          <Icon name="check" size={16} />{waiting.feature + " merged in " + waiting.review + ": clean up"}
        </button>
      ))}
      <Unpushed unpushed={project.unpushed} push={push} />
    </li>
  );
}

// A total; given a page (`to`), it is a button that opens it.
function Stat({ icon, tone, value, label, to = null, link = undefined, title = undefined }) {
  const inside = (
    <>
      <span className={"stat-icon " + tone}><Icon name={icon} size={24} /></span>
      <span className="stat-text">
        <span className="stat-value">{value}</span>
        <span className="stat-label">{label}</span>
      </span>
    </>
  );
  return to === null ? (
    <div className="stat">{inside}</div>
  ) : (
    <button type="button" className="stat stat-link" data-stat-link={link} title={title} onClick={() => navigate(to)}>{inside}</button>
  );
}

// How many Todo items show before "Show all".
const TODO_SHOWN = 10;
const ACTIONS_OFF = "Remote actions are off, so nothing can be added. Turn them on in Settings.";

function isTodo(item) {
  return item !== null && typeof item === "object" && Number.isInteger(item.id) && item.id > 0 && typeof item.name === "string" && typeof item.description === "string"
    && Number.isInteger(item.created_at) && Number.isInteger(item.version);
}

function parseTodos(data) {
  return data && Array.isArray(data.todos) && data.todos.every(isTodo) ? { items: data.todos, actions: data.remote_actions === true } : null;
}

// A name and a description as the Todo list keeps them.
function TodoFields({ name, description, onName, onDescription }) {
  return (
    <>
      <label className="field"><span className="field-label">Name</span><input type="text" data-todo-name value={name} maxLength={200} onChange={(event) => onName(event.target.value)} /></label>
      <label className="field field-wide"><span className="field-label">Description</span><textarea data-todo-description rows={4} value={description} onChange={(event) => onDescription(event.target.value)} /></label>
    </>
  );
}

// One Todo item: its name, two lines of its description and when it was added, with Move to project, Edit and
// Delete while remote actions are on. Edit opens its popup (onEdit); Delete asks first, in the card.
function TodoItem({ item, actions, token, onChanged, onMove, onDraft, onEdit }) {
  const [mode, setMode] = useState("view");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const remove = async () => {
    setBusy(true);
    setNote("");
    const why = await todoSend(API_TODO + "/" + item.id + "/delete", token, {}, "The item could not be deleted.");
    if (why === undefined) return;
    setBusy(false);
    if (why === null) {
      setMode("view");
      onChanged();
    } else {
      setNote(why);
    }
  };
  return (
    <li className="todo-item card" data-todo-item={item.id}>
      <div className="todo-item-head">
        <strong className="todo-item-name">{item.name}</strong>
        <span className="todo-item-when muted">{"Added "}<Moment at={epochTime(item.created_at)} /></span>
      </div>
      {item.description !== "" ? <p className="todo-item-description">{item.description}</p> : null}
      {actions && mode === "view" ? (
        <div className="todo-item-actions">
          <button type="button" data-todo-move onClick={() => onMove(item)}><Icon name="chevronRight" size={16} />Move to project</button>
          <button type="button" data-todo-draft onClick={() => onDraft(item)}><Icon name="doc" size={16} />Draft with orq</button>
          <button type="button" data-todo-edit onClick={() => onEdit(item)}><Icon name="pencil" size={16} />Edit</button>
          <button type="button" data-todo-delete onClick={() => setMode("delete")}><Icon name="close" size={16} />Delete</button>
        </div>
      ) : null}
      {mode === "delete" ? (
        <Confirm question="Delete this Todo item?" detail={item.name} answer="Yes, delete" tone="danger" busy={busy} onConfirm={remove} onCancel={() => { setNote(""); setMode("view"); }} />
      ) : null}
      {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
    </li>
  );
}

// A Todo item's Edit, as a popup like Add feature: its name and description, Save (sending the version it read)
// and Cancel. A failed save keeps the popup and what was typed; Escape, Close, Cancel and the backdrop close it
// unsaved unless a save is out.
function TodoEditDialog({ item, token, onClose, onSaved }) {
  const [name, setName] = useState(item.name);
  const [description, setDescription] = useState(item.description);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const box = useRef(null);
  useEffect(() => {
    const field = box.current === null ? null : box.current.querySelector("[data-todo-name]");
    if (field !== null) field.focus();
  }, []);
  useEffect(() => {
    if (busy) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape" && !event.defaultPrevented) onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [busy]);
  const save = async () => {
    setBusy(true);
    setNote("");
    const why = await todoSend(API_TODO + "/" + item.id, token, { name, description, version: item.version }, "The item could not be saved.");
    if (why === undefined) return;
    setBusy(false);
    if (why === null) onSaved();
    else setNote(why);
  };
  useTabInside(box);
  return (
    <div className="feature-modal" data-feature-modal data-todo-edit-dialog onClick={(event) => { if (event.target === event.currentTarget && !busy) onClose(); }}>
      <div className="feature-modal-box" ref={box} role="dialog" aria-modal="true" aria-labelledby="todo-edit-title">
        <div className="feature-modal-head">
          <h2 id="todo-edit-title">Edit Todo</h2>
          <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={busy} onClick={onClose}><Icon name="close" size={18} /></button>
        </div>
        <div className="feature-editor-fields" role="group" aria-label={"Edit " + item.name}>
          <TodoFields name={name} description={description} onName={setName} onDescription={setDescription} />
          <div className="feature-editor-actions">
            <button type="button" className="primary-button" data-todo-save disabled={busy || name.trim() === ""} onClick={save}><Icon name="check" size={16} />Save</button>
            <button type="button" data-cancel disabled={busy} onClick={onClose}>Cancel</button>
          </div>
          {busy ? <span role="status">Sending…</span> : null}
          {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
        </div>
      </div>
    </div>
  );
}

// The Todo list above the projects: always shown, newest first, TODO_SHOWN items until "Show all".
function TodoList({ todo, token, onChanged, onMove, onDraft }) {
  const [all, setAll] = useState(false);
  // The item whose Edit popup is open, or null.
  const [editing, setEditing] = useState(null);
  // The item whose Edit button gets the focus back once its popup has closed.
  const returnTo = useRef(null);
  useEffect(() => {
    if (editing !== null || returnTo.current === null) return;
    const button = document.querySelector("[data-todo-item=\"" + returnTo.current + "\"] [data-todo-edit]");
    returnTo.current = null;
    if (button !== null) button.focus();
  }, [editing]);
  const closeEdit = () => {
    returnTo.current = editing.id;
    setEditing(null);
  };
  let body;
  if (todo === null) body = <p className="muted">Loading the Todo list…</p>;
  else if (typeof todo === "string") body = <p className="muted">{todo}</p>;
  else if (todo.items.length === 0) body = <p className="muted todo-empty">Nothing to do. Add feature puts ideas here.</p>;
  else {
    const shown = all ? todo.items : todo.items.slice(0, TODO_SHOWN);
    body = (
      <>
        <ul className="todo-list">
          {shown.map((item) => <TodoItem key={item.id} item={item} actions={todo.actions} token={token} onChanged={onChanged} onMove={onMove} onDraft={onDraft} onEdit={setEditing} />)}
        </ul>
        {todo.items.length > TODO_SHOWN ? <button type="button" className="todo-show-all" data-todo-show-all aria-expanded={all ? "true" : "false"} onClick={() => setAll(!all)}>{all ? "Show fewer" : "Show all (" + todo.items.length + ")"}</button> : null}
      </>
    );
  }
  return (
    <section className="todo" data-todo>
      <h2 className="section-title">Todos</h2>
      {body}
      {editing !== null ? <TodoEditDialog key={editing.id} item={editing} token={token} onClose={closeEdit} onSaved={() => { closeEdit(); onChanged(); }} /> : null}
    </section>
  );
}

// Add feature (item null) or a Todo item's Move to project, as a popup. Add's Project choice starts at Todo, which
// keeps a name and a description; a project opens the full feature editor and saves a draft there. A move offers
// only projects, prefills the editor from the item and can ask for the draft to be queued once it is approved.
function AddFeatureDialog({ projects, item = null, todoActions, token, onClose, onFinished }) {
  const moving = item !== null;
  const [target, setTarget] = useState("");
  const [ledger, setLedger] = useState(null);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [queue, setQueue] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const choices = projects.filter((project) => project.available).sort((a, b) => a.name.localeCompare(b.name));
  const project = choices.find((entry) => entry.id === target) || null;
  useEffect(() => {
    if (busy) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape" && !event.defaultPrevented) onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [busy]);
  useEffect(() => {
    setLedger(null);
    if (target === "") return undefined;
    const controller = new AbortController();
    (async () => {
      let next = "The project's features could not be read.";
      try {
        const response = await get(API_PROJECTS + "/" + encodeURIComponent(target) + "/features", token, controller.signal);
        if (response.status === 401) return;
        const parsed = response.ok ? parseFeatures(await jsonOrNull(response)) : null;
        if (parsed !== null) next = parsed;
      } catch (unreachable) {
        next = "The server could not be reached.";
      }
      if (!controller.signal.aborted) setLedger(next);
    })();
    return () => controller.abort();
  }, [target]);
  const saveTodo = async () => {
    setBusy(true);
    setNote("");
    const why = await todoSend(API_TODO, token, { name, description }, "The item could not be added.");
    if (why === undefined) return;
    if (why === null) {
      onFinished("Added to Todo");
      return;
    }
    setBusy(false);
    setNote(why);
  };
  const todoBlocked = todoActions ? null : ACTIONS_OFF;
  let form = null;
  if (target === "" && !moving) {
    form = (
      <div className="feature-editor-fields" role="group" aria-label="Add to Todo">
        <TodoFields name={name} description={description} onName={setName} onDescription={setDescription} />
        {todoBlocked !== null ? <p className="field-hint muted" data-add-blocked>{todoBlocked}</p> : null}
        <div className="feature-editor-actions">
          <button type="button" className="primary-button" data-todo-save disabled={busy || todoBlocked !== null || name.trim() === ""} onClick={saveTodo}><Icon name="check" size={16} />Save</button>
          <button type="button" data-cancel disabled={busy} onClick={onClose}>Cancel</button>
        </div>
        {busy ? <span role="status">Sending…</span> : null}
        {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
      </div>
    );
  } else if (project !== null && ledger === null) {
    form = <p role="status">Loading the project's features…</p>;
  } else if (project !== null && typeof ledger === "string") {
    form = <p role="status" className="error-text">{ledger}</p>;
  } else if (project !== null) {
    const control = { token, projectId: project.id, onDone: () => {} };
    const queueBox = moving ? (
      <label className="settings-row settings-check" data-queue-option><input type="checkbox" data-queue-when-approved checked={queue} disabled={busy} onChange={(event) => setQueue(event.target.checked)} /><span>Queue once approved</span></label>
    ) : null;
    form = (
      <FeatureEditor
        key={project.id}
        embedded
        features={ledger.rows}
        control={control}
        initial={moving ? { name: item.name, description: item.description } : null}
        target={moving ? { path: API_TODO + "/" + item.id + "/move", body: (fields) => ({ project: project.id, fields, version: item.version, queue_when_approved: queue }) } : null}
        doneText={(moving ? "Moved to " : "Added to ") + projectLabel(project) + " as a draft"}
        onFinished={onFinished}
        onClose={onClose}
        onSending={setBusy}
        blocked={ledger.actions ? null : ACTIONS_OFF}
        extra={queueBox}
      />
    );
  }
  const title = moving ? "Move to project" : "Add feature";
  return (
    <div className="feature-modal" data-feature-modal>
      <div className="feature-modal-box" role="dialog" aria-modal="true" aria-labelledby="add-feature-title">
        <div className="feature-modal-head">
          <h2 id="add-feature-title">{title}</h2>
          <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={busy} onClick={onClose}><Icon name="close" size={18} /></button>
        </div>
        {moving ? <p className="muted">{item.name}</p> : null}
        <div className="field">
          <span className="field-label">Project</span>
          <ProjectChooser choices={moving ? choices : [{ id: "", name: "Todo (no project)" }, ...choices]} value={target} placeholder="Choose a project" disabled={busy} onChoose={setTarget} buttonProps={{ "data-add-target": true }} />
        </div>
        {form}
      </div>
    </div>
  );
}

// The Todo list as the app reads it once for every page: null while loading, what went wrong, or { items, actions }.
export function useTodo(token, reads) {
  const [todo, setTodo] = useState(null);
  useEffect(() => {
    const controller = new AbortController();
    (async () => {
      let next = "The Todo list could not be read.";
      try {
        const response = await get(API_TODO, token, controller.signal);
        if (response.status === 401) return;
        const parsed = response.ok ? parseTodos(await jsonOrNull(response)) : null;
        if (parsed !== null) next = parsed;
      } catch (unreachable) {
        next = "The Todo list could not be read.";
      }
      if (!controller.signal.aborted) setTodo(next);
    })();
    return () => controller.abort();
  }, [reads]);
  return todo;
}

// The fourth tile: how many Todo items there are ("–" while loading or when the list can't be read, the reason
// as its title). Pressing it opens the Todos page.
function TodoStat({ todo }) {
  const known = todo !== null && typeof todo === "object";
  const value = known ? todo.items.length : "–";
  const label = known && todo.items.length === 1 ? "Todo" : "Todos";
  return <Stat icon="listChecks" tone="tone-accent" value={value} label={label} to="/todos" link="todos" title={typeof todo === "string" ? todo : undefined} />;
}

// The totals above the project cards; a project that could not be read adds nothing to the sums.
// `todo` is the Todo list the app read (see useTodo).
export function Dashboard({ projects, machine = null, server = null, token, todo = null }) {
  const [pins, setPins] = useState(readPins);
  const sum = (key) => projects.reduce((total, project) => total + (project.available && Number.isInteger(project[key]) ? project[key] : 0), 0);
  const toggle = (id) => {
    const next = pins.includes(id) ? pins.filter((pin) => pin !== id) : [...pins, id];
    writePins(next);
    setPins(next);
  };
  const pinned = projects.filter((project) => pins.includes(project.id));
  const rest = projects.filter((project) => !pins.includes(project.id));
  const card = (project) => <ProjectCard key={project.id} project={project} selected={project.id === lastProject} pinned={pins.includes(project.id)} onPin={() => toggle(project.id)} push={{ token, projectId: project.id }} />;
  return (
    <>
      <div className="stats">
        <Stat icon="layers" tone="tone-accent" value={projects.length} label="Projects" />
        <Stat icon="play" tone="tone-accent" value={sum("active_runs")} label="Active runs" to="/orchestrations" link="runs" />
        <Stat icon="doc" tone={sum("reviews_waiting") > 0 ? "tone-failed" : "tone-accent"} value={sum("reviews_waiting")} label="Reviews waiting" to={"/reviews?status=" + WAITING} link="reviews" />
        <TodoStat todo={todo} />
      </div>
      {machine === null ? null : <MachineRuns machine={machine} />}
      {server === null || server.pendingRestart === null ? null : <RestartPending pending={server.pendingRestart} />}
      {server === null || server.installedWarning === null ? null : <p className="error-text" role="note" data-installed-warning>{server.installedWarning}</p>}
      {projects.length === 0 ? <p>No projects found.</p> : null}
      {pinned.length > 0 ? (
        <>
          <h2 className="section-title">Pinned</h2>
          <ul className="projects projects-pinned">{pinned.map(card)}</ul>
        </>
      ) : null}
      {rest.length > 0 ? (
        <>
          <h2 className="section-title">Projects</h2>
          <ul className="projects projects-rest">{rest.map(card)}</ul>
        </>
      ) : null}
    </>
  );
}

// The Todo list's own page: newest first, with each item's Move to project, Draft with orq, Edit and Delete.
// The projects are read because the move and draft popups offer them. Refresh reads the list again too.
// `todo` as for the Dashboard; `onTodoChanged` reads the list again.
export function TodosPage({ projects, token, todo = null, onTodoChanged = () => {} }) {
  // The open Add feature ({ item: null }) or Move to project ({ item }) popup, or null when none is.
  const [adding, setAdding] = useState(null);
  // The Todo item whose Draft with orq popup is open, or null.
  const [drafting, setDrafting] = useState(null);
  const [notice, setNotice] = useState("");
  const reread = onTodoChanged;
  const finished = (text) => {
    setAdding(null);
    setNotice(text);
    reread();
  };
  return (
    <>
      {notice !== "" ? <p role="status" className="run-action-note" data-dashboard-notice>{notice}</p> : null}
      <button type="button" className="primary-button" data-todos-add onClick={() => { setNotice(""); setAdding({ item: null }); }}><Icon name="plus" size={16} />Add feature</button>
      <TodoList todo={todo} token={token} onChanged={reread} onMove={(item) => { setNotice(""); setAdding({ item }); }} onDraft={(item) => { setNotice(""); setDrafting(item); }} />
      {drafting !== null ? <DraftWithOrqDialog projects={projects} item={drafting} token={token} onClose={() => setDrafting(null)} onTodoChanged={reread} /> : null}
      {adding !== null ? <AddFeatureDialog projects={projects} item={adding.item} todoActions={todo !== null && typeof todo === "object" && todo.actions} token={token} onClose={() => setAdding(null)} onFinished={finished} /> : null}
    </>
  );
}
