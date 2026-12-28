// A project's settings page and its notifications card.
import { useCallback, useEffect, useLayoutEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "../icons.jsx";
import { actionRequest, get, jsonOrNull, pushRequest } from "../api.js";
import { SETTING_FIELDS, effortsOf, keptEffort, optionsFor, parseOptions, roleIcon } from "../lib/agents.js";
import { API_SETTINGS } from "../lib/paths.js";
import { pushRefusal } from "../lib/replies.js";
import { Confirm } from "../components/dialogs.jsx";
import { SettingsHead, SettingsNotes } from "../components/settings.jsx";

// A project's own settings as the server gives them: each role the project's choice (or null) with what a
// run uses instead (or null), the delivery and the revision a save names.
const DELIVERIES = [["review", "Open review"], ["merge_local", "Merge locally"]];

// A record saved before push was removed still names it: the page says so and chooses nothing for it.
const PUSH_REMOVED = "the push delivery was removed: use review (pushes and opens a review) or merge-local";

function isPicked(agent) {
  return agent !== null && typeof agent === "object" && typeof agent.harness === "string" && typeof agent.model === "string" && (agent.effort === null || agent.effort === undefined || typeof agent.effort === "string");
}

export function parseProjectSettings(data) {
  const settings = data && data.settings;
  const role = (entry) => entry !== null && typeof entry === "object" && (entry.project === null || isPicked(entry.project)) && (entry.fallback === null || isPicked(entry.fallback));
  const limit = (value, range) => value === undefined || value === null || (Number.isInteger(value) && value >= range[0] && value <= range[1]);
  const ok = settings && typeof settings === "object" && role(settings.implementer) && role(settings.reviewer) && (settings.backup_reviewer === undefined || role(settings.backup_reviewer)) && (settings.delivery === "push" || DELIVERIES.some(([value]) => value === settings.delivery)) && Number.isInteger(settings.revision) && settings.revision >= 0
    && limit(settings.max_active_runs, ACTIVE_RUNS_RANGE) && limit(settings.min_free_disk_gb, FREE_DISK_RANGE)
    && (settings.test_time_limit_minutes === undefined || settings.test_time_limit_minutes === null || (Number.isInteger(settings.test_time_limit_minutes) && settings.test_time_limit_minutes > 0))
    && (settings.queue_hours === undefined || settings.queue_hours === null || typeof settings.queue_hours === "string")
    && (settings.queue_stop_on_failure === undefined || typeof settings.queue_stop_on_failure === "boolean")
    && (settings.queue_wait_for_review === undefined || typeof settings.queue_wait_for_review === "boolean")
    && (settings.pull_target_before_runs === undefined || typeof settings.pull_target_before_runs === "boolean")
    && (settings.after_merge === undefined || settings.after_merge === "ask" || settings.after_merge === "auto")
    && (settings.delivery_review === undefined || typeof settings.delivery_review === "boolean")
    && (settings.resume_stopped_runs === undefined || typeof settings.resume_stopped_runs === "boolean")
    && (settings.send_back_finished_runs === undefined || typeof settings.send_back_finished_runs === "boolean")
    && (settings.target_branch === undefined || typeof settings.target_branch === "string")
    && (settings.session_allow === undefined || (Array.isArray(settings.session_allow) && settings.session_allow.every((form) => typeof form === "string")));
  // Waiting for each run's review, and pulling the target, are on unless the server says they are off, as their defaults are.
  const target = typeof settings?.target_branch === "string" && settings.target_branch !== "" ? settings.target_branch : "the target";
  return ok ? { ...settings, max_active_runs: settings.max_active_runs ?? null, min_free_disk_gb: settings.min_free_disk_gb ?? null, test_time_limit_minutes: settings.test_time_limit_minutes ?? null, queue_hours: settings.queue_hours ?? null, queue_stop_on_failure: settings.queue_stop_on_failure === true, queue_wait_for_review: settings.queue_wait_for_review !== false, pull_target_before_runs: settings.pull_target_before_runs !== false, after_merge: settings.after_merge === "auto" ? "auto" : "ask", target_branch: target } : null;
}

// The command forms typed one per line: each trimmed, blank lines dropped. The server checks each.
function typedForms(text) {
  return String(text ?? "").split("\n").map((line) => line.trim()).filter((line) => line !== "");
}

// The limits a project may put on starting a run, as the server checks them; empty is no limit.
const ACTIVE_RUNS_RANGE = [1, 8];
const FREE_DISK_RANGE = [1, 500];

function activeRunsLine(max) {
  return max === null ? "No limit" : "At most " + max + (max === 1 ? " active run" : " active runs");
}

// Typed queue hours as Save sends them: null for empty, "HH:MM-HH:MM" as typed, or undefined when they are
// not a window the server reads (two different times of day), which holds Save back.
function typedHours(text) {
  const trimmed = text.trim();
  if (trimmed === "") return null;
  const match = /^([01][0-9]|2[0-3]):([0-5][0-9])-([01][0-9]|2[0-3]):([0-5][0-9])$/.exec(trimmed);
  return match !== null && (match[1] !== match[3] || match[2] !== match[4]) ? trimmed : undefined;
}

function freeDiskLine(gb) {
  return gb === null ? "No limit" : gb + " GB";
}

// A typed free-disk floor as Save sends it: null for empty, the whole number of GB, or undefined when it is
// neither, which holds Save back.
function typedFloor(text) {
  const trimmed = text.trim();
  if (trimmed === "") return null;
  if (!/^[0-9]+$/.test(trimmed)) return undefined;
  const gb = Number(trimmed);
  return gb >= FREE_DISK_RANGE[0] && gb <= FREE_DISK_RANGE[1] ? gb : undefined;
}

// How long one run_tests call may run, in minutes, as the server takes it; it is saved to the project's
// .tdd-config.json in seconds.
const TEST_TIME_LIMIT_RANGE = [10, 120];

// A typed test time limit as Save sends it: the whole number of minutes, or undefined when it is not one in
// range, which holds Save back.
function typedMinutes(text) {
  const trimmed = text.trim();
  if (!/^[0-9]+$/.test(trimmed)) return undefined;
  const minutes = Number(trimmed);
  return minutes >= TEST_TIME_LIMIT_RANGE[0] && minutes <= TEST_TIME_LIMIT_RANGE[1] ? minutes : undefined;
}

// The test time limit part of a Save: sent only when the project has one and the typed minutes changed it,
// so a save that leaves it alone does not write the project's .tdd-config.json.
function limitChange(typed, current) {
  if (typed === null || current === null) return {};
  const minutes = typedMinutes(typed);
  return minutes === undefined || minutes === current ? {} : { test_time_limit_minutes: minutes };
}

function deliveryLabel(delivery) {
  const offered = DELIVERIES.find(([value]) => value === delivery);
  return offered === undefined ? PUSH_REMOVED : offered[1];
}

function isOfferedDelivery(delivery) {
  return DELIVERIES.some(([value]) => value === delivery);
}

// What a role's editor starts on: the project's own agent as it is, even one this machine no longer offers,
// so opening the editor never changes it, or the machine default (null).
function startingRole(agent) {
  return agent === null ? null : { harness: agent.harness, model: agent.model, effort: typeof agent.effort === "string" ? agent.effort : "" };
}

// The entries a select offers: the listed ones, after the current value when it is not among them.
function withCurrent(listed, current) {
  return listed.includes(current) ? listed.map((value) => [value, value]) : [[current, current + " (not offered)"], ...listed.map((value) => [value, value])];
}

// What Save sends for a role: null leaves it to the machine default.
function sentRole(choice) {
  return choice === null ? null : { harness: choice.harness, model: choice.model, effort: choice.effort || null };
}

// One setting of a project settings card ("Starting runs", "Queue") as a settings row: its label on the left and its value on the
// right, wrapping under the label on a phone; while editing, the label wraps the control (its accessible
// name) and the control with its message stacks under or beside it. A `group` row holds a control with its
// own label (a checkbox and its text), so the row is a named group instead of a label around it.
// The row carries its label as `data-setting-row`, the same while reading and while editing.
function SettingsRow({ label, editing, value, children, group = false }) {
  const name = typeof label === "string" ? label : "";
  if (!editing) {
    return (
      <div className="settings-row" data-setting-row={name}>
        <span className="settings-label" data-setting-label>{label}</span>
        <span className="settings-row-value" data-setting-value>{value}</span>
      </div>
    );
  }
  if (group) {
    return (
      <div className="settings-row settings-field" data-setting-row={name} role="group" aria-label={name}>
        <span className="settings-label" data-setting-label>{label}</span>
        <span className="settings-field-control">{children}</span>
      </div>
    );
  }
  return (
    <label className="settings-row settings-field" data-setting-row={name}>
      <span className="settings-label" data-setting-label>{label}</span>
      <span className="settings-field-control">{children}</span>
    </label>
  );
}

// A checkbox with its text, the control of a group settings row.
function SettingsToggle({ checked, disabled, onChange, text, ...data }) {
  return (
    <label className="settings-toggle">
      <input type="checkbox" {...data} checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} />
      <span>{text}</span>
    </label>
  );
}

// What a role's field is while the project chose nothing for the role: "Machine default (opus)", or "None" for
// the backup reviewer, which has no machine default.
function unchosen(role, fallback, key) {
  if (role === BACKUP_REVIEWER) return "None";
  if (fallback === null) return "Machine default";
  return "Machine default (" + (typeof fallback[key] === "string" ? fallback[key] : "not set") + ")";
}

// The effort entry that means "no effort", apart from "" (the machine default).
const NO_EFFORT = "(not set)";

// A project's implementer or reviewer as the machine defaults show theirs: a Harness, a Model and an Effort
// row. Each reads the project's own value, or the machine default it falls back to; while editing each is a
// select whose first entry is that machine default, and picking it leaves the whole role to the machine.
// Picking a model or an effort while the role is on the machine default starts from the default's agent.
function ProjectRoleRows({ role, entry, options, choice, editing, disabled, onChoose }) {
  const fallback = entry.fallback;
  if (!editing) {
    const own = entry.project;
    const shown = (key) => (own === null ? unchosen(role, fallback, key) : typeof own[key] === "string" ? own[key] : "Not set");
    return SETTING_FIELDS.map(([label, key]) => <SettingsRow key={key} label={label} editing={false} value={<span data-project-role-value={key}>{shown(key)}</span>} />);
  }
  const fallbackOption = fallback === null ? undefined : options.find((option) => option.harness === fallback.harness);
  // The agent a model or effort change starts from: the role's own, or the machine default's when offered.
  const base = choice !== null ? choice : fallbackOption ? { harness: fallback.harness, model: fallback.model, effort: keptEffort(fallbackOption, fallback.effort) } : null;
  const current = base === null ? undefined : options.find((option) => option.harness === base.harness);
  const levels = effortsOf(current);
  const harnesses = options.map((option) => option.harness);
  const pickHarness = (harness) => {
    if (harness === "") return onChoose(null);
    const option = options.find((each) => each.harness === harness);
    onChoose(option ? { harness, model: option.models[0], effort: keptEffort(option, choice && choice.effort) } : null);
  };
  const models = choice !== null ? withCurrent(current ? current.models : [], choice.model) : base !== null ? current.models.map((model) => [model, model]) : [];
  const efforts = base === null ? [] : [[NO_EFFORT, "Not set"], ...(choice === null || choice.effort === "" ? levels.map((level) => [level, level]) : withCurrent(levels, choice.effort))];
  const entries = (list) => list.map(([value, label]) => <option key={value} value={value}>{label}</option>);
  return (
    <>
      <SettingsRow label="Harness" editing>
        <select data-role-harness={role} value={choice === null ? "" : choice.harness} disabled={disabled} onChange={(event) => pickHarness(event.target.value)}>
          <option value="">{unchosen(role, fallback, "harness")}</option>
          {entries(choice === null ? harnesses.map((harness) => [harness, harness]) : withCurrent(harnesses, choice.harness))}
        </select>
      </SettingsRow>
      <SettingsRow label="Model" editing>
        <select data-role-model={role} value={choice === null ? "" : choice.model} disabled={disabled} onChange={(event) => onChoose(event.target.value === "" ? null : { ...base, model: event.target.value })}>
          <option value="">{unchosen(role, fallback, "model")}</option>
          {entries(models)}
        </select>
      </SettingsRow>
      <SettingsRow label="Effort" editing>
        <select data-role-effort={role} value={choice === null ? "" : choice.effort === "" ? NO_EFFORT : choice.effort} disabled={disabled} onChange={(event) => onChoose(event.target.value === "" ? null : { ...base, effort: event.target.value === NO_EFFORT ? "" : event.target.value })}>
          <option value="">{unchosen(role, fallback, "effort")}</option>
          {entries(efforts)}
        </select>
      </SettingsRow>
    </>
  );
}

const BACKUP_REVIEWER = "backup_reviewer";
const PROJECT_ROLES = [["Implementer", "implementer"], ["Reviewer", "reviewer"], ["Backup reviewer", BACKUP_REVIEWER]];

// A project's settings: each role and the delivery, read only until Edit. Edit checks that remote actions
// are on and reads the machine's options; Save asks, then sends the whole record with the revision Edit
// read, and a refusal shows the server's reason, with Reload when the settings changed meanwhile.
export function ProjectSettingsView({ settings, path, token, projectId, onChanged }) {
  const [phase, setPhase] = useState("idle");
  const [options, setOptions] = useState([]);
  const [draft, setDraft] = useState(null);
  const [note, setNote] = useState("");
  const [conflict, setConflict] = useState(false);
  // The commands its runs' sessions may run, one form per line while editing; a server that sends none is
  // sent none back.
  const hasSessionAllow = Array.isArray(settings.session_allow);
  const edit = async () => {
    setPhase("loading");
    setNote("");
    setConflict(false);
    try {
      const machine = await get(API_SETTINGS, token);
      if (machine.status === 401) return;
      const read = machine.ok ? await jsonOrNull(machine) : null;
      if (!(read && read.settings && read.settings.remote_actions === true)) {
        setNote(read && read.settings ? "Turn remote actions on in Settings to change this project's settings." : "The settings could not be read.");
        setPhase("idle");
        return;
      }
      const response = await get(API_SETTINGS + "/options", token);
      if (response.status === 401) return;
      const listed = response.ok ? parseOptions(await jsonOrNull(response)) : null;
      if (listed === null || listed.length === 0) {
        setNote("There are no harnesses to choose from.");
        setPhase("idle");
        return;
      }
      setOptions(listed);
      setDraft({ sessionAllow: hasSessionAllow ? settings.session_allow.join("\n") : "", implementer: startingRole(settings.implementer.project), reviewer: startingRole(settings.reviewer.project), [BACKUP_REVIEWER]: startingRole(settings.backup_reviewer?.project ?? null), delivery: isOfferedDelivery(settings.delivery) ? settings.delivery : "", maxActiveRuns: settings.max_active_runs === null ? "" : String(settings.max_active_runs), minFreeDisk: settings.min_free_disk_gb === null ? "" : String(settings.min_free_disk_gb), testTimeLimit: settings.test_time_limit_minutes === null ? null : String(settings.test_time_limit_minutes), queueHours: settings.queue_hours ?? "", stopOnFailure: settings.queue_stop_on_failure, waitForReview: settings.queue_wait_for_review, pullTarget: settings.pull_target_before_runs, afterMerge: settings.after_merge, deliveryReview: settings.delivery_review, resumeStopped: settings.resume_stopped_runs, sendBackFinished: settings.send_back_finished_runs, revision: settings.revision });
      setPhase("editing");
    } catch (unreachable) {
      setNote("The server could not be reached.");
      setPhase("idle");
    }
  };
  const send = async () => {
    setPhase("sending");
    setNote("");
    setConflict(false);
    let text = "The change could not be made.";
    try {
      const optional = {};
      // The list goes only when it changed, so an unchanged one asks for no step-up.
      const forms = typedForms(draft.sessionAllow);
      if (hasSessionAllow && forms.join("\n") !== settings.session_allow.join("\n")) optional.session_allow = forms;
      if (settings.backup_reviewer !== undefined) optional.backup_reviewer = sentRole(draft[BACKUP_REVIEWER]);
      // A server that does not say whether it reviews deliveries, resumes stopped runs or sends finished ones back is not sent it, so it keeps what it has.
      if (typeof draft.deliveryReview === "boolean") optional.delivery_review = draft.deliveryReview;
      if (typeof draft.resumeStopped === "boolean") optional.resume_stopped_runs = draft.resumeStopped;
      if (typeof draft.sendBackFinished === "boolean") optional.send_back_finished_runs = draft.sendBackFinished;
      const response = await actionRequest(path, token, { ...optional, implementer: sentRole(draft.implementer), reviewer: sentRole(draft.reviewer), delivery: draft.delivery, max_active_runs: draft.maxActiveRuns === "" ? null : Number(draft.maxActiveRuns), min_free_disk_gb: typedFloor(draft.minFreeDisk), queue_hours: typedHours(draft.queueHours), queue_stop_on_failure: draft.stopOnFailure, queue_wait_for_review: draft.waitForReview, pull_target_before_runs: draft.pullTarget, after_merge: draft.afterMerge, ...limitChange(draft.testTimeLimit, settings.test_time_limit_minutes), revision: draft.revision });
      if (response.status === 401) return;
      if (response.ok) {
        setPhase("idle");
        onChanged();
        return;
      }
      const reply = await jsonOrNull(response);
      if (reply !== null && typeof reply.error === "string") text = reply.error;
      setConflict(response.status === 409);
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("editing");
  };
  const editing = phase === "editing" || phase === "asking" || phase === "sending";
  const action = phase === "idle" ? <button type="button" className="secondary-button" data-project-settings-edit onClick={edit}><Icon name="pencil" size={16} />Edit</button> : phase === "loading" ? <span role="status" className="muted">Loading the options…</span> : null;
  // Edit goes in the page header, which the page draws before this view; without one it heads the view.
  const [slot, setSlot] = useState(null);
  useLayoutEffect(() => {
    setSlot(document.querySelector("[data-page-actions]"));
  }, []);
  return (
    <div className="settings-page project-settings">
      {slot !== null ? createPortal(action, slot) : <div className="page-header-actions">{action}</div>}
      {PROJECT_ROLES.filter(([, role]) => settings[role] !== undefined).map(([title, role]) => (
        <section key={role} className="card settings-card" data-project-role={role}>
          <SettingsHead icon={roleIcon(role === BACKUP_REVIEWER ? "reviewer" : role)}>{title}</SettingsHead>
          {role === BACKUP_REVIEWER ? <p className="muted settings-block">Does the reviews when the reviewer reaches its limit or loses its access. It sends this project's code to the backup's company too, so it is chosen for each project and there is no machine default.</p> : null}
          <ProjectRoleRows role={role} entry={settings[role]} options={optionsFor(options, role === BACKUP_REVIEWER ? "reviewer" : role)} choice={editing ? draft[role] : null} editing={editing} disabled={phase !== "editing"} onChoose={(choice) => setDraft({ ...draft, [role]: choice })} />
        </section>
      ))}
      <section className="card settings-card" data-delivery-settings>
        <SettingsHead icon="flag">When a run finishes</SettingsHead>
        <SettingsRow label="Delivery" editing={editing} value={<span data-project-delivery>{deliveryLabel(settings.delivery)}</span>}>
          {editing ? (
            <select data-delivery value={draft.delivery} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, delivery: event.target.value })}>
              {isOfferedDelivery(draft.delivery) ? null : <option value="" disabled>Choose one</option>}
              {DELIVERIES.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
            </select>
          ) : null}
        </SettingsRow>
        {typeof settings.delivery_review === "boolean" ? (
          <SettingsRow label="Delivery review" editing={editing} group value={<span data-project-delivery-review>{settings.delivery_review ? "Reviews the final diff before it is delivered" : "Delivered without a final review"}</span>}>
            {editing ? <SettingsToggle data-delivery-review checked={draft.deliveryReview} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, deliveryReview: on })} text="Review the final diff (what the MR or merge holds) before it is delivered" /> : null}
          </SettingsRow>
        ) : null}
        {typeof settings.resume_stopped_runs === "boolean" ? (
          <SettingsRow label="Stopped runs" editing={editing} group value={<span data-project-resume-stopped-runs>{settings.resume_stopped_runs ? "Resumed with their advice, at most twice, unless it needs your decision" : "Stay stopped until you resume them"}</span>}>
            {editing ? <SettingsToggle data-resume-stopped-runs checked={draft.resumeStopped} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, resumeStopped: on })} text="Resume a stopped run with its advice, at most twice, unless the advice needs your decision" /> : null}
          </SettingsRow>
        ) : null}
        {typeof settings.send_back_finished_runs === "boolean" ? (
          <SettingsRow label="Finished runs" editing={editing} group value={<span data-project-send-back-finished-runs>{settings.send_back_finished_runs ? "Sent back once with the review findings worth fixing, unless one needs your decision; never once merged" : "Wait for you to read their review"}</span>}>
            {editing ? <SettingsToggle data-send-back-finished-runs checked={draft.sendBackFinished} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, sendBackFinished: on })} text="Send a finished run back once with the review findings worth fixing, unless one needs your decision. Only for runs that open a review: one orq has merged itself is never sent back by itself" /> : null}
          </SettingsRow>
        ) : null}
      </section>
      <section className="card settings-card" data-starting-runs>
        <SettingsHead icon="play">Starting runs</SettingsHead>
        <SettingsRow label="At most N active runs" editing={editing} value={<span data-project-max-active-runs>{activeRunsLine(settings.max_active_runs)}</span>}>
          {editing ? <select data-max-active-runs aria-label="At most N active runs" value={draft.maxActiveRuns} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, maxActiveRuns: event.target.value })}>
            <option value="">No limit</option>
            {Array.from({ length: ACTIVE_RUNS_RANGE[1] - ACTIVE_RUNS_RANGE[0] + 1 }, (_, index) => String(ACTIVE_RUNS_RANGE[0] + index)).map((value) => <option key={value} value={value}>{value}</option>)}
          </select> : null}
        </SettingsRow>
        <SettingsRow label="Free disk needed to start (GB)" editing={editing} value={<span data-project-min-free-disk>{freeDiskLine(settings.min_free_disk_gb)}</span>}>
          {editing ? <input type="text" inputMode="numeric" data-min-free-disk aria-label="Free disk needed to start (GB)" placeholder="No limit" value={draft.minFreeDisk} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, minFreeDisk: event.target.value })} /> : null}
          {editing && typedFloor(draft.minFreeDisk) === undefined ? <span className="error-text" data-min-free-disk-invalid>Leave it empty for no limit, or give a whole number from 1 to 500.</span> : null}
        </SettingsRow>
        {settings.test_time_limit_minutes === null ? null : (
          <SettingsRow label="Test time limit (minutes)" editing={editing} value={<span data-project-test-time-limit>{settings.test_time_limit_minutes + " minutes"}</span>}>
            {editing ? <input type="text" inputMode="numeric" data-test-time-limit aria-label="Test time limit (minutes)" value={draft.testTimeLimit} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, testTimeLimit: event.target.value })} /> : null}
            {editing && typedMinutes(draft.testTimeLimit) === undefined ? <span className="error-text" data-test-time-limit-invalid>Give a whole number of minutes from 10 to 120.</span> : null}
          </SettingsRow>
        )}
        {hasSessionAllow ? (
          <SettingsRow label="Commands a run's session may run" editing={editing} value={<span data-session-allow>{settings.session_allow.length === 0 ? "None" : settings.session_allow.join(", ")}</span>}>
            {editing ? <textarea data-session-allow-input aria-label="Commands a run's session may run, one per line" placeholder={"npm run webpack\nuv lock *"} rows={4} value={draft.sessionAllow} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, sessionAllow: event.target.value })} /> : null}
          </SettingsRow>
        ) : null}
      </section>
      <section className="card settings-card" data-queue-settings>
        <SettingsHead icon="clock">Queue</SettingsHead>
        <SettingsRow label="Hours the queue starts runs" editing={editing} value={<span data-project-queue-hours>{settings.queue_hours === null ? "Any time" : settings.queue_hours}</span>}>
          {editing ? <input type="text" data-queue-hours aria-label="Hours the queue starts runs" placeholder="Any time, or 22:00-07:00" value={draft.queueHours} disabled={phase !== "editing"} onChange={(event) => setDraft({ ...draft, queueHours: event.target.value })} /> : null}
          {editing && typedHours(draft.queueHours) === undefined ? <span className="error-text" data-queue-hours-invalid>Leave it empty for any time, or give a window like 22:00-07:00.</span> : null}
        </SettingsRow>
        {/* Each queue setting keeps its label while editing; its checkbox says what turning it on does. */}
        <SettingsRow label="When a run fails" editing={editing} group value={<span data-project-queue-stop>{settings.queue_stop_on_failure ? "Pauses the queue" : "Keeps going; only its dependents wait"}</span>}>
          {editing ? <SettingsToggle data-queue-stop-on-failure checked={draft.stopOnFailure} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, stopOnFailure: on })} text="A failed run pauses the queue" /> : null}
        </SettingsRow>
        <SettingsRow label="Wait for each run's review (and MR) before the next" editing={editing} group value={<span data-project-queue-wait>{settings.queue_wait_for_review ? "Waits until it is merged, accepted or discarded" : "Starts the next as the run limit allows"}</span>}>
          {editing ? <SettingsToggle data-queue-wait-for-review checked={draft.waitForReview} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, waitForReview: on })} text="Wait before the next" /> : null}
        </SettingsRow>
        <SettingsRow label={"Pull " + settings.target_branch + " after an MR merges and before each run"} editing={editing} group value={<span data-project-pull-target>{settings.pull_target_before_runs ? "Fast-forwards " + settings.target_branch + " first" : "Leaves " + settings.target_branch + " as it is"}</span>}>
          {editing ? <SettingsToggle data-pull-target-before-runs checked={draft.pullTarget} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, pullTarget: on })} text={"Fast-forward " + settings.target_branch + " first"} /> : null}
        </SettingsRow>
        <SettingsRow label="After an MR merges" editing={editing} group value={<span data-project-after-merge>{settings.after_merge === "auto" ? "Cleans up on its own and tells you" : "Offers Clean up on the run"}</span>}>
          {editing ? <SettingsToggle data-after-merge checked={draft.afterMerge === "auto"} disabled={phase !== "editing"} onChange={(on) => setDraft({ ...draft, afterMerge: on ? "auto" : "ask" })} text={"Clean up on its own (mark the feature completed, delete the worktree and branch, fast-forward " + settings.target_branch + ")"} /> : null}
        </SettingsRow>
        {/* The edit's Save and Cancel close the last card it changes, sticky at the bottom on a phone. */}
        {phase === "editing" ? (
          <div className="settings-actions settings-save-bar" data-project-settings-actions>
            <button type="button" className="primary-button" data-project-settings-save disabled={!isOfferedDelivery(draft.delivery) || typedFloor(draft.minFreeDisk) === undefined || (draft.testTimeLimit !== null && typedMinutes(draft.testTimeLimit) === undefined) || typedHours(draft.queueHours) === undefined} onClick={() => setPhase("asking")}><Icon name="check" size={16} />Save</button>
            <button type="button" className="secondary-button" data-cancel onClick={() => { setPhase("idle"); setNote(""); setConflict(false); }}>Cancel</button>
          </div>
        ) : null}
        {phase === "asking" ? (
          <div className="settings-save-bar">
            <Confirm question="Save this project's settings?" detail="Runs already going keep their agents and delivery, and are not stopped by a new limit." answer="Yes, save" tone="primary" onConfirm={send} onCancel={() => setPhase("editing")} />
          </div>
        ) : null}
        <SettingsNotes sending={phase === "sending"} note={note} conflict={conflict} onReload={() => { setNote(""); setConflict(false); setPhase("idle"); onChanged(); }} />
      </section>
      <ProjectNotificationsCard token={token} projectId={projectId} />
    </div>
  );
}

// The projects muted, read once the page opens: { muted, change }. `muted` is null while unread or when this
// page may not see the push settings; change(id, mute) resolves null once done and read again, otherwise
// the reason it was not.
function usePushMutes(token) {
  const [muted, setMuted] = useState(null);
  const load = useCallback(async () => {
    try {
      const reply = await pushRequest(token, "GET", "mutes");
      setMuted(reply.ok && reply.data !== null && Array.isArray(reply.data.muted) ? reply.data.muted.filter((id) => typeof id === "string") : null);
    } catch (unreachable) {
      setMuted(null);
    }
  }, [token]);
  useEffect(() => {
    load();
  }, [load]);
  const change = async (projectId, mute) => {
    const fallback = mute ? "The project could not be muted." : "The project could not be unmuted.";
    try {
      const reply = await pushRequest(token, mute ? "PUT" : "DELETE", "mutes/" + encodeURIComponent(projectId));
      if (!reply.ok) return pushRefusal(reply, fallback);
      await load();
      return null;
    } catch (unreachable) {
      return fallback;
    }
  };
  return { muted, change };
}

// A project's push mute on its settings page: changed at once, apart from Edit/Save. Not shown when this
// page may not see the push settings.
function ProjectNotificationsCard({ token, projectId }) {
  const mutes = usePushMutes(token);
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  if (mutes.muted === null) return null;
  const muted = mutes.muted.includes(projectId);
  const toggle = async () => {
    setBusy(true);
    setNote("");
    const refused = await mutes.change(projectId, !muted);
    setNote(refused ?? "");
    setBusy(false);
  };
  return (
    <section className="card settings-card" data-project-notifications>
      <SettingsHead icon="alert">Notifications</SettingsHead>
      <div className="settings-block settings-actions">
        {muted ? <span data-push-muted={projectId}>Notifications muted</span> : <span>Push notifications on</span>}
        <button type="button" data-push-mute={projectId} disabled={busy} onClick={toggle}>
          {muted ? "Unmute" : "Mute notifications"}
        </button>
      </div>
      {note !== "" ? <p role="status" className="run-action-note" data-push-mute-note>{note}</p> : null}
    </section>
  );
}
