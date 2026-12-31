// The Settings page.
import { Fragment, useEffect, useState } from "react";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { endAllSessions, listPasskeys, listSessions, passkeysAvailable, removePasskey, renamePasskey, revokeSession, rotateToken } from "../passkey.js";
import { API_SERVER_RESTART, SESSION, actionRequest, get, jsonOrNull, passkeyAnswer, pushRequest } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { SETTING_FIELDS, effortsOf, keptEffort, optionsFor, parseOptions, roleIcon } from "../lib/agents.js";
import { API_SETTINGS, RUN_ID, runHref } from "../lib/paths.js";
import { projectLabel } from "../lib/projects.js";
import { isTextList, pushRefusal, reasonOf } from "../lib/replies.js";
import { epochTime } from "../lib/time.js";
import { Confirm } from "../components/dialogs.jsx";
import { EnrolPasskey } from "../components/enrol-passkey.jsx";
import { Moment } from "../components/moment.jsx";
import { SettingsHead, SettingsNotes } from "../components/settings.jsx";

function isAgent(agent) {
  return agent === null || (typeof agent === "object" && SETTING_FIELDS.every(([, key]) => agent[key] === null || typeof agent[key] === "string"));
}

export function parseSettings(data) {
  const settings = data && data.settings;
  const ok = settings && typeof settings === "object" && isAgent(settings.implementer) && isAgent(settings.reviewer) && Array.isArray(settings.models) && settings.models.every((model) => model !== null && typeof model === "object" && typeof model.name === "string" && isAgent(model));
  if (!(ok && settings.implementer !== undefined && settings.reviewer !== undefined)) return null;
  return { ...settings, server: parseServer(data.server) };
}

// The server's own status beside the settings: its build, the installed one, and any restart waiting for the
// runs to end; null when the server does not say.
function parseServer(server) {
  if (server === null || typeof server !== "object" || typeof server.running !== "string") return null;
  return {
    running: server.running,
    installed: typeof server.installed === "string" ? server.installed : null,
    newer: server.newer_installed === true,
    pending: server.restart_pending === true,
    waiting: typeof server.waiting_for === "number" ? server.waiting_for : 0,
    // The merges whose release and [after_merge] go the restart also waits for.
    releases: typeof server.waiting_for_releases === "number" ? server.waiting_for_releases : 0,
    supervision: typeof server.supervision === "string" ? server.supervision : null,
    // Under systemd, each harness its PATH lacks: runs started from here would fail.
    harnessWarnings: Array.isArray(server.harness_warnings) ? server.harness_warnings.filter((w) => typeof w === "string") : [],
  };
}

// The server's builds on Settings, and its restart. Restart when idle needs remote actions on and a passkey
// session, and asks first; without them its button stays, disabled, with the reason. The server restarts into
// the installed orq once no run is active. While a restart waits, it says for how many runs, and Cancel restart
// drops it.
function ServerCard({ server, on, token, onChanged }) {
  const [asking, setAsking] = useState(false);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const send = async (path) => {
    setSending(true);
    setNote("");
    let text = "The server could not be asked.";
    try {
      const response = await actionRequest(path, token);
      if (response.status === 401) return;
      if (response.ok) {
        setSending(false);
        setAsking(false);
        onChanged();
        return;
      }
      const reply = await response.json().catch(() => null);
      if (reply !== null && typeof reply.error === "string") text = reply.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setSending(false);
    setAsking(false);
    setNote(text);
  };
  const runs = (count) => count + (count === 1 ? " run" : " runs");
  const releases = (count) => count + (count === 1 ? " release" : " releases");
  // "1 run, 1 release"; the runs are left out only when releases alone hold the restart.
  const waitingFor = [server.waiting > 0 || server.releases === 0 ? runs(server.waiting) : null, server.releases > 0 ? releases(server.releases) : null].filter((part) => part !== null).join(", ");
  return (
    <section className="card settings-card" data-server>
      <SettingsHead icon="server">Server</SettingsHead>
      <dl className="settings-fields">
        <div className="settings-row"><dt>Running</dt><dd>{server.running}</dd></div>
        <div className="settings-row"><dt>Installed</dt><dd>{server.installed ?? <span className="muted">No installed orq found</span>}</dd></div>
        {server.supervision !== null ? <div className="settings-row" data-supervision><dt>Restarts</dt><dd>{server.supervision}</dd></div> : null}
      </dl>
      {server.harnessWarnings.map((warning) => (
        <p key={warning} className="settings-block harness-warning" role="status" data-harness-warning>
          <Icon name="alert" size={16} />
          <span>{warning}</span>
        </p>
      ))}
      {server.newer ? <p className="settings-block" role="status" data-newer-installed>A newer orq is installed</p> : null}
      {server.pending ? (
        <div className="settings-row" data-restart-pending>
          <span role="status">{"Restart pending: waiting for " + waitingFor}</span>
          <button type="button" data-restart-cancel disabled={sending} onClick={() => send(API_SERVER_RESTART + "/cancel")}>Cancel restart</button>
        </div>
      ) : on && token === SESSION ? (
        <div className="settings-row">
          <span>Restart when idle</span>
          {asking ? (
            <Confirm question="Restart orq once no run is active? It restarts into the installed orq." answer="Yes, restart when idle" tone="primary" busy={sending} onConfirm={() => send(API_SERVER_RESTART)} onCancel={() => setAsking(false)} />
          ) : (
            <button type="button" className="primary-button" data-restart-server onClick={() => { setNote(""); setAsking(true); }}>Restart when idle</button>
          )}
        </div>
      ) : (
        <div className="settings-row">
          <span>
            Restart when idle
            <span className="muted settings-hint" data-restart-reason>{on ? "Restarting needs a passkey sign-in." : "Turn remote actions on in Settings to restart the server."}</span>
          </span>
          <button type="button" className="primary-button" data-restart-server disabled>Restart when idle</button>
        </div>
      )}
      {note !== "" && <p role="alert">{note}</p>}
    </section>
  );
}

// One agent's fields as labelled text; a value the server did not give is a dash that says so.
function AgentFields({ agent, edit = {} }) {
  return (
    <dl className="settings-fields">
      {SETTING_FIELDS.map(([label, key]) => (
        <div key={key} className="settings-row">
          <dt>{label}</dt>
          <dd>{edit[key] !== undefined ? edit[key] : <>{agent && agent[key] !== null ? agent[key] : "—"}{agent && agent[key] !== null ? null : <span className="muted"> (not set)</span>}</>}</dd>
        </div>
      ))}
    </dl>
  );
}

// One passkey on Settings. Rename opens a name field that starts with the current name; Save sends it, and
// a refusal shows the server's reason and keeps the field open. Remove asks first; removing the passkey
// this session signed in with signs the page out.
function PasskeyRow({ passkey, onChanged, onSignOut }) {
  const [label, setLabel] = useState(null);
  const [removing, setRemoving] = useState(false);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const close = () => {
    setLabel(null);
    setRemoving(false);
    setNote("");
  };
  const save = async () => {
    setSending(true);
    const refused = await renamePasskey(passkey.id, label);
    setSending(false);
    if (refused === null) {
      close();
      onChanged();
    } else {
      setNote(refused);
    }
  };
  const remove = async () => {
    setSending(true);
    const { refused, signedOut } = await removePasskey(passkey.id);
    setSending(false);
    if (refused !== null) {
      setRemoving(false);
      setNote(refused);
    } else if (signedOut && onSignOut) {
      onSignOut();
    } else {
      close();
      onChanged();
    }
  };
  if (label === null) {
    const question = "Remove " + passkey.label + "? Devices signed in with it are signed out.";
    return (
      <li className="settings-row">
        <div className="passkey-name" title={passkey.id}>
          <strong>{passkey.label}</strong> {passkey.this_device === true && <StatusPill label="This device" icon="monitor" tone="neutral" />}
        </div>
        {removing ? (
          <Confirm question={question} answer="Yes, remove" tone="danger" busy={sending} onConfirm={remove} onCancel={close} />
        ) : (
          <div className="passkey-actions">
            <button type="button" className="secondary-button" data-passkey-rename={passkey.id} onClick={() => { setNote(""); setLabel(passkey.label); }}>
              <Icon name="pencil" size={16} />
              Rename
            </button>
            <button type="button" className="danger-button" data-passkey-remove={passkey.id} onClick={() => { setNote(""); setRemoving(true); }}>
              <Icon name="trash" size={16} />
              Remove
            </button>
          </div>
        )}
        {note !== "" && <p role="alert">{note}</p>}
      </li>
    );
  }
  return (
    <li className="settings-row passkey-rename">
      <label className="field">
        <span className="field-label">Name</span>
        <input type="text" data-passkey-label maxLength={40} value={label} disabled={sending} onChange={(event) => setLabel(event.target.value)} />
      </label>
      <button type="button" className="primary-button" data-passkey-save disabled={sending || label.trim() === ""} onClick={save}>
        <Icon name="check" size={16} />
        Save
      </button>
      <button type="button" className="secondary-button" data-cancel disabled={sending} onClick={close}>
        Cancel
      </button>
      {note !== "" && <p role="alert">{note}</p>}
    </li>
  );
}

// Settings, signed in with a passkey: the passkeys on the server and a way to add another one.
// Signed in with a passkey, ends every session on every device after asking; the page then signs out.
export function SignOutEverywhere({ onSignOut }) {
  const [asking, setAsking] = useState(false);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const question = "Sign out every device? You will need your passkey or the token to sign in again.";
  const endAll = async () => {
    setSending(true);
    const refused = await endAllSessions();
    setSending(false);
    setAsking(false);
    if (refused === null) onSignOut();
    else setNote(refused);
  };
  return (
    <div className="settings-row">
      <span>Sign out every device</span>
      {asking ? (
        <Confirm question={question} answer="Yes, sign out everywhere" tone="danger" busy={sending} onConfirm={endAll} onCancel={() => setAsking(false)} />
      ) : (
        <button type="button" className="danger-button" data-sign-out-everywhere onClick={() => { setNote(""); setAsking(true); }}>
          <Icon name="logout" size={16} />
          Sign out everywhere
        </button>
      )}
      {note !== "" && <p role="alert">{note}</p>}
    </div>
  );
}

const API_SESSION_LIMITS = "/api/settings/sessions";

// The session lifetimes as the server answers them, or null when the reply is not that.
function parseSessionLimits(data) {
  const bounds = (pair) => Array.isArray(pair) && pair.length === 2 && pair.every(Number.isInteger);
  return data !== null && typeof data === "object" && Number.isInteger(data.idle_hours) && Number.isInteger(data.max_days) && bounds(data.idle_hours_bounds) && bounds(data.max_days_bounds) ? data : null;
}

// Signed in with a passkey: how long a session may sit unused and how long it lasts in all, read when Edit is
// pressed and saved within the server's bounds.
export function SessionLimits({ token }) {
  const [limits, setLimits] = useState(null);
  const [draft, setDraft] = useState(null);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  // `known` fills in what a reply leaves out, so a save that answers only the new limits keeps the bounds read on Edit.
  const answer = async (response, known) => {
    const data = await jsonOrNull(response);
    const merged = data !== null && typeof data === "object" && !Array.isArray(data) ? { ...known, ...data } : data;
    if (response.ok && parseSessionLimits(merged) !== null) return { limits: merged };
    return { refused: data !== null && typeof data === "object" && typeof data.error === "string" ? data.error : "The session lifetimes could not be read." };
  };
  const edit = async () => {
    setNote("");
    try {
      const result = await answer(await get(API_SESSION_LIMITS, token));
      if (result.limits) {
        setLimits(result.limits);
        setDraft({ idle: String(result.limits.idle_hours), max: String(result.limits.max_days) });
      } else setNote(result.refused);
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
  };
  const save = async () => {
    setSending(true);
    setNote("");
    try {
      const result = await answer(await actionRequest(API_SESSION_LIMITS, token, { idle_hours: Number(draft.idle), max_days: Number(draft.max) }), limits);
      if (result.limits) {
        setLimits(result.limits);
        setDraft(null);
      } else setNote(result.refused);
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setSending(false);
  };
  const within = (text, [low, high]) => /^\d+$/.test(text) && Number(text) >= low && Number(text) <= high;
  return (
    <div className="settings-row session-limits">
      <span>Sessions end after</span>
      {draft === null ? (
        <>
          {limits !== null && (
            <span>
              {limits.idle_hours + (limits.idle_hours === 1 ? " hour" : " hours") + " idle, or " + limits.max_days + (limits.max_days === 1 ? " day" : " days") + " in all"}
            </span>
          )}
          <button type="button" data-edit-session-limits onClick={edit}>
            <Icon name="pencil" size={16} />
            Edit
          </button>
        </>
      ) : (
        <>
          <label>
            <span>{"Idle hours (" + limits.idle_hours_bounds[0] + "–" + limits.idle_hours_bounds[1] + " hours)"}</span>
            <input type="number" inputMode="numeric" data-session-idle min={limits.idle_hours_bounds[0]} max={limits.idle_hours_bounds[1]} value={draft.idle} onChange={(event) => setDraft({ ...draft, idle: event.target.value })} />
          </label>
          <label>
            <span>{"Days in all (" + limits.max_days_bounds[0] + "–" + limits.max_days_bounds[1] + " days)"}</span>
            <input type="number" inputMode="numeric" data-session-max min={limits.max_days_bounds[0]} max={limits.max_days_bounds[1]} value={draft.max} onChange={(event) => setDraft({ ...draft, max: event.target.value })} />
          </label>
          <button type="button" className="primary-button" data-save-session-limits disabled={sending || !within(draft.idle, limits.idle_hours_bounds) || !within(draft.max, limits.max_days_bounds)} onClick={save}>
            Save
          </button>
          <button type="button" data-cancel disabled={sending} onClick={() => setDraft(null)}>
            Cancel
          </button>
        </>
      )}
      {note !== "" && <p role="alert">{note}</p>}
    </div>
  );
}

// Signed in with a passkey: makes a new access token after asking (and a passkey step-up), and shows it once
// to copy; the old one stops working. Done hides it for good.
export function RotateToken() {
  const [asking, setAsking] = useState(false);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const [token, setToken] = useState(null);
  const question = "Rotate the access token? The current one stops working at once, on every terminal and script that uses it.";
  const rotate = async () => {
    setSending(true);
    const result = await rotateToken();
    setSending(false);
    setAsking(false);
    if (typeof result.token === "string") setToken(result.token);
    else setNote(result.refused);
  };
  if (token !== null) {
    return (
      <div className="settings-row new-token">
        <span>New access token, shown only now:</span>
        <code data-new-token>{token}</code>
        <button type="button" onClick={() => navigator.clipboard && navigator.clipboard.writeText(token).catch(() => {})}>
          Copy
        </button>
        <button type="button" data-token-done onClick={() => setToken(null)}>
          Done
        </button>
      </div>
    );
  }
  return (
    <div className="settings-row">
      <span>Access token</span>
      {asking ? (
        <Confirm question={question} answer="Yes, rotate it" tone="danger" busy={sending} onConfirm={rotate} onCancel={() => setAsking(false)} />
      ) : (
        <button type="button" className="danger-button" data-rotate-token onClick={() => { setNote(""); setAsking(true); }}>
          <Icon name="rotate" size={16} />
          Rotate access token
        </button>
      )}
      {note !== "" && <p role="alert">{note}</p>}
    </div>
  );
}

// Signed in with a passkey: every open session, with the device that opened it, when it was opened and last
// used, and a Revoke that ends just that one (this one too, which signs the page out).
export function SessionsList({ onSignOut }) {
  const [sessions, setSessions] = useState(null);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const load = () => listSessions().then(setSessions);
  useEffect(() => {
    load();
  }, []);
  const revoke = async (id) => {
    setSending(true);
    setNote("");
    const { refused, signedOut } = await revokeSession(id);
    setSending(false);
    if (refused !== null) setNote(refused);
    else if (signedOut) onSignOut();
    else load();
  };
  if (sessions === null) return null;
  if (sessions === "failed") return <p role="alert">The sessions could not be listed.</p>;
  return (
    <>
      <ul className="settings-fields sessions">
        {sessions.map((s) => (
          <li key={s.id} className="settings-row" data-session>
            <span>
              <strong>{s.device}</strong>
              {s.this_session && <span className="muted">This device</span>}
            </span>
            <span className="muted">
              <span>Signed in </span>
              <Moment at={epochTime(s.created)} />
            </span>
            <span className="muted">
              <span>Last used </span>
              <Moment at={epochTime(s.last_used)} />
            </span>
            <button type="button" className="danger-button" data-revoke-session disabled={sending} onClick={() => revoke(s.id)}>
              Revoke
            </button>
          </li>
        ))}
      </ul>
      {note !== "" && <p role="alert">{note}</p>}
    </>
  );
}

export function PasskeysCard({ token, onSignOut = null }) {
  // Undefined while the list is loading; null when this page may not list them.
  const [keys, setKeys] = useState(undefined);
  const load = () => listPasskeys().then(setKeys);
  useEffect(() => {
    load();
  }, []);
  // A token sign-in may not list them, so no card shows until the answer says it can.
  if (keys === null || (keys === undefined && token !== SESSION)) return null;
  if (keys === undefined) {
    return (
      <section className="card settings-card passkeys">
        <SettingsHead icon="passkey">Passkeys</SettingsHead>
        <div className="skeleton" role="status" aria-busy="true">
          <span className="skeleton-bar" aria-hidden="true" />
          <span className="skeleton-bar" aria-hidden="true" />
          <span className="sr-only">Loading the passkeys…</span>
        </div>
      </section>
    );
  }
  const failed = keys === "failed";
  return (
    <section className="card settings-card passkeys">
      <SettingsHead icon="passkey">Passkeys</SettingsHead>
      {failed && (
        <>
          <p role="alert">The passkeys could not be listed.</p>
          <button type="button" onClick={load}>
            Try again
          </button>
        </>
      )}
      {!failed && keys.length === 0 && <p className="muted">No passkeys yet</p>}
      <ul className="settings-fields">
        {(failed ? [] : keys).map((key) => (
          <PasskeyRow key={key.id} passkey={key} onChanged={load} onSignOut={onSignOut} />
        ))}
      </ul>
      {passkeysAvailable() && <EnrolPasskey token={null} another onDone={load} />}
    </section>
  );
}

const PUSH_UNSUPPORTED = "This browser cannot show notifications from this page.";
const PUSH_DENIED = "Notifications are blocked for this site. Allow them in the browser's site settings, then try again.";
const PUSH_FAILED = "Notifications could not be turned on for this device.";
const PUSH_OFF_FAILED = "Notifications could not be turned off for this device.";
const PUSH_KIND_LABELS = { needs_input: "Needs your input", failed: "Failed", stalled: "Stalled", review: "Review ready or out of date", merged: "MR merged", finished: "Finished", started: "Started", queue_paused: "Queue paused", queue_finished: "Queue finished", restarted: "Orq restarted" };

function pushSupported() {
  return window.isSecureContext === true && !!navigator.serviceWorker && typeof window.PushManager === "function" && !!window.Notification;
}

// A short name for this device from its user agent, such as "Firefox on Linux"; never the agent itself.
function deviceLabel(agent) {
  const ua = String(agent || "");
  const browser = /Edg\//.test(ua) ? "Edge" : /Firefox\/|FxiOS\//.test(ua) ? "Firefox" : /OPR\//.test(ua) ? "Opera" : /Chrome\/|CriOS\//.test(ua) ? "Chrome" : /Safari\//.test(ua) ? "Safari" : "A browser";
  const system = /iPhone/.test(ua) ? "iPhone" : /iPad/.test(ua) ? "iPad" : /Android/.test(ua) ? "Android" : /Windows/.test(ua) ? "Windows" : /CrOS/.test(ua) ? "ChromeOS" : /Macintosh|Mac OS X/.test(ua) ? "Mac" : /Linux/.test(ua) ? "Linux" : null;
  return system === null ? browser : browser + " on " + system;
}

// The bytes of a base64url text, as pushManager.subscribe takes the server's key.
function keyBytes(text) {
  const base = text.replace(/-/g, "+").replace(/_/g, "/");
  const raw = atob(base + "=".repeat((4 - (base.length % 4)) % 4));
  return Uint8Array.from(raw, (c) => c.charCodeAt(0));
}

// Asks the browser to show notifications, subscribes with the server's key and sends the subscription.
// Resolves null when this device is subscribed, otherwise the reason it is not; nothing is sent unless the
// browser can and may show notifications.
const PUSH_NO_WORKER = "This page's service worker did not start, so notifications cannot be set up. Reload the page and try again.";
const WORKER_READY_MS = 8000;

// The page's active service worker registration, or null when none is ready within WORKER_READY_MS:
// serviceWorker.ready never settles when no worker activates.
function workerReady() {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => resolve(null), WORKER_READY_MS);
    navigator.serviceWorker.ready.then(
      (registration) => {
        clearTimeout(timer);
        resolve(registration);
      },
      (failed) => {
        clearTimeout(timer);
        reject(failed);
      },
    );
  });
}

async function enablePush(token) {
  if (!pushSupported()) return PUSH_UNSUPPORTED;
  let permission = "denied";
  try {
    permission = await window.Notification.requestPermission();
  } catch (refused) {
    permission = "denied";
  }
  if (permission !== "granted") return PUSH_DENIED;
  try {
    const key = await pushRequest(token, "GET", "key");
    if (!key.ok || key.data === null || typeof key.data.public_key !== "string") return pushRefusal(key, PUSH_FAILED);
    const registration = await workerReady();
    if (registration === null) return PUSH_NO_WORKER;
    const subscription = (await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(key.data.public_key) })).toJSON();
    const stored = await pushRequest(token, "POST", "subscriptions", { endpoint: subscription.endpoint, keys: subscription.keys, label: deviceLabel(navigator.userAgent) });
    return stored.ok ? null : pushRefusal(stored, PUSH_FAILED);
  } catch (failed) {
    return PUSH_FAILED;
  }
}

// This browser's push subscription, or null when it has none. Rejects when it cannot tell: no service
// worker ready within workerReady's wait, or the subscription could not be read.
async function currentSubscription() {
  if (!pushSupported()) return null;
  const registration = await workerReady();
  if (registration === null) throw new Error(PUSH_NO_WORKER);
  return (await registration.pushManager.getSubscription()) || null;
}

const isPushDevice = (device) => device !== null && typeof device === "object" && Number.isInteger(device.id) && typeof device.label === "string";
const isPushKind = (kind) => kind !== null && typeof kind === "object" && typeof kind.kind === "string" && typeof kind.enabled === "boolean";

// One subscribed device: Send test shows "Sent" or the push service's error beside it, Remove asks and then
// forgets it.
function PushDevice({ device, token, onRemoved }) {
  const [result, setResult] = useState(null);
  const [sending, setSending] = useState(false);
  const [removing, setRemoving] = useState(false);
  const test = async () => {
    setSending(true);
    setResult(null);
    try {
      const reply = await pushRequest(token, "POST", "subscriptions/" + device.id + "/test");
      if (reply.ok && reply.data !== null && reply.data.sent === true) setResult("Sent");
      else if (reply.ok && reply.data !== null && typeof reply.data.error === "string") setResult(reply.data.error);
      else setResult(pushRefusal(reply, "The test could not be sent."));
    } catch (unreachable) {
      setResult("The test could not be sent.");
    }
    setSending(false);
  };
  const remove = async () => {
    setSending(true);
    try {
      const reply = await pushRequest(token, "DELETE", "subscriptions/" + device.id);
      setSending(false);
      setRemoving(false);
      if (reply.ok) onRemoved();
      else setResult(pushRefusal(reply, "The device could not be removed."));
    } catch (unreachable) {
      setSending(false);
      setRemoving(false);
      setResult("The device could not be removed.");
    }
  };
  return (
    <li className="settings-row" data-push-device={device.id}>
      <strong>{device.label}</strong>{" "}
      {removing ? (
        <Confirm question={"Remove " + device.label + "? It stops getting notifications."} answer="Yes, remove" tone="danger" busy={sending} onConfirm={remove} onCancel={() => setRemoving(false)} />
      ) : (
        <>
          <button type="button" data-push-test={device.id} disabled={sending} onClick={test}>
            Send test
          </button>
          <button type="button" className="danger-button" data-push-remove={device.id} disabled={sending} onClick={() => { setResult(null); setRemoving(true); }}>
            Remove
          </button>
        </>
      )}
      {result !== null && <span role="status" data-push-result={device.id}>{result}</span>}
    </li>
  );
}

// Settings, "Notifications on this device": an On/Off switch for this browser's subscription, the subscribed
// devices, and, while On, a closed "Notify me about" block that opens to a switch per kind. Not shown
// when the server does not let this page see the push settings (no passkey session).
function PushCard({ token }) {
  const [devices, setDevices] = useState(null);
  const [kinds, setKinds] = useState(null);
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [subscribed, setSubscribed] = useState(false);
  const [kindsOpen, setKindsOpen] = useState(false);
  const load = async () => {
    try {
      const reply = await pushRequest(token, "GET", "subscriptions");
      if (reply.status === 401 || reply.status === 403 || reply.status === 404) setDevices("off");
      else setDevices(reply.ok && reply.data !== null && Array.isArray(reply.data.subscriptions) ? reply.data.subscriptions.filter(isPushDevice) : "failed");
    } catch (unreachable) {
      setDevices("failed");
    }
  };
  const loadKinds = async () => {
    try {
      const reply = await pushRequest(token, "GET", "kinds");
      setKinds(reply.ok && reply.data !== null && Array.isArray(reply.data.kinds) ? reply.data.kinds.filter(isPushKind) : "failed");
    } catch (unreachable) {
      setKinds("failed");
    }
  };
  useEffect(() => {
    let live = true;
    load();
    loadKinds();
    currentSubscription().then(
      (subscription) => {
        if (live) setSubscribed(subscription !== null);
      },
      () => {
        if (live) setSubscribed(false);
      },
    );
    return () => {
      live = false;
    };
  }, []);
  if (devices === null || devices === "off") return null;
  const enable = async () => {
    setBusy(true);
    setNote("");
    let refused = PUSH_FAILED;
    try {
      refused = await enablePush(token);
    } finally {
      setBusy(false);
    }
    setNote(refused === null ? "Notifications are on for this device." : refused);
    if (refused === null) {
      setSubscribed(true);
      load();
    }
  };
  // Off ends this browser's subscription only; its device row stays until Remove.
  const disable = async () => {
    setBusy(true);
    setNote("");
    let ended = false;
    try {
      const subscription = await currentSubscription();
      ended = subscription === null || (await subscription.unsubscribe()) === true;
    } catch (refused) {
      ended = false;
    }
    setBusy(false);
    if (ended) setSubscribed(false);
    else setNote(PUSH_OFF_FAILED);
  };
  const switchKind = async (kind, on) => {
    setBusy(true);
    setNote("");
    try {
      const reply = await pushRequest(token, "PUT", "kinds", { [kind]: on });
      if (reply.ok && reply.data !== null && Array.isArray(reply.data.kinds)) setKinds(reply.data.kinds.filter(isPushKind));
      else setNote(pushRefusal(reply, "The notification could not be switched."));
    } catch (unreachable) {
      setNote("The notification could not be switched.");
    }
    setBusy(false);
  };
  return (
    <section className="card settings-card push-settings" data-push-settings>
      <SettingsHead icon="alert">Notifications on this device</SettingsHead>
      <dl className="settings-fields">
        <div className="settings-row">
          <dt>Notify this device of runs that need you</dt>
          <dd className="settings-value">
            <button type="button" role="switch" className="follow-switch" aria-label="Notify this device of runs that need you" aria-checked={subscribed ? "true" : "false"} data-push-enable disabled={busy} onClick={subscribed ? disable : enable}>
              <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
              <span>{subscribed ? "On" : "Off"}</span>
            </button>
          </dd>
        </div>
      </dl>
      {note !== "" && <p role="status" data-push-note>{note}</p>}
      {devices === "failed" ? (
        <>
          <p role="alert">The devices could not be listed.</p>
          <button type="button" onClick={load}>
            Try again
          </button>
        </>
      ) : (
        <ul className="settings-fields push-devices">
          {devices.length === 0 ? <li className="settings-row muted">No device is subscribed yet.</li> : null}
          {devices.map((device) => (
            <PushDevice key={device.id} device={device} token={token} onRemoved={load} />
          ))}
        </ul>
      )}
      {subscribed ? (
        <div className="settings-block push-kinds-block">
          <h3 className="settings-subhead">
            <button type="button" className="link-button push-kinds-toggle" data-push-kinds-toggle aria-expanded={kindsOpen ? "true" : "false"} onClick={() => setKindsOpen(!kindsOpen)}>
              <Icon name={kindsOpen ? "chevronDown" : "chevronRight"} size={16} />
              <span>Notify me about</span>
            </button>
          </h3>
          {kinds === "failed" ? <p role="alert">The notification kinds could not be read.</p> : null}
          {kindsOpen && Array.isArray(kinds) ? (
            <ul className="settings-fields push-kinds">
              {kinds.map((kind) => (
                <li key={kind.kind} className="settings-row">
                  <button type="button" role="switch" data-push-kind={kind.kind} aria-checked={kind.enabled ? "true" : "false"} className="follow-switch" disabled={busy} onClick={() => switchKind(kind.kind, !kind.enabled)}>
                    <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
                    <span>{PUSH_KIND_LABELS[kind.kind] || kind.kind}</span>
                  </button>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

const ACTIONS_OFF_QUESTION = "Turn remote actions off? Start, Stop, Resume and the other actions disappear until they are turned on again.";
const ACTIONS_ON_QUESTION = "Turn remote actions on? Your passkey confirms it.";

// The switch under the Remote actions row. Off asks first and sends; on asks first, then asks the
// passkey for a fresh check and sends its answer. Only a passkey session can turn them on; signed in
// with the token the row says so instead. Every change carries the version the settings were read at.
function RemoteActionsSwitch({ on, version, token, onChanged }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState("");
  const [conflict, setConflict] = useState(false);
  const can = typeof version === "string";
  const session = token === SESSION;
  // The switch flips only when the page can send the change: never while its question is open.
  const live = can && phase === "idle" && (on || session);
  const send = async () => {
    setPhase("sending");
    setNote("");
    setConflict(false);
    let text = "The change could not be made.";
    try {
      const body = { on: !on, version };
      if (!on) {
        const assertion = await passkeyAnswer("remote_actions.on", token);
        if (assertion === null) {
          setNote("The passkey check was cancelled.");
          setPhase("idle");
          return;
        }
        if (typeof assertion.status === "number") {
          if (assertion.status === 401) return;
          setNote("The passkey check could not start.");
          setPhase("idle");
          return;
        }
        body.assertion = assertion;
      }
      const response = await actionRequest(API_SETTINGS + "/remote-actions", token, body);
      if (response.status === 401) return;
      if (response.ok) {
        // The settings are read again; the switch stays closed until they arrive.
        onChanged();
        return;
      }
      let reply = null;
      try {
        reply = await response.json();
      } catch (unreadable) {
        reply = null;
      }
      if (reply !== null && typeof reply.error === "string") text = reply.error;
      setConflict(response.status === 409);
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const reload = () => {
    setNote("");
    setConflict(false);
    onChanged();
  };
  const hint = !can ? null : on ? null : session ? "Turning on asks for your passkey." : "Turning remote actions on needs a passkey sign-in.";
  return (
    <>
      <dl className="settings-fields">
        <div className="settings-row" data-remote-actions={on ? "on" : "off"}>
          <dt>Remote actions</dt>
          <dd className="settings-value">
            <button type="button" role="switch" className="follow-switch" aria-label="Remote actions" aria-checked={on ? "true" : "false"} disabled={!live} data-actions-off={live && on ? "" : undefined} data-actions-on={live && !on ? "" : undefined} onClick={() => { setNote(""); setPhase("asking"); }}>
              <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
              <span>{on ? "On" : "Off"}</span>
            </button>
          </dd>
        </div>
      </dl>
      {hint !== null ? <p className="settings-hint muted">{hint}</p> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={on ? ACTIONS_OFF_QUESTION : ACTIONS_ON_QUESTION} answer={on ? "Yes, turn off" : "Yes, turn on"} tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("idle")} />
      ) : null}
      <SettingsNotes sending={phase === "sending"} note={note} conflict={conflict} onReload={reload} />
    </>
  );
}

// How many runs may go at once on this machine, over all projects. With remote actions on, Edit takes a whole
// number of 1 or more, or nothing for no limit, and Save sends it with the version the settings were read at. A
// value the file holds that is not valid is said, and a valid one can be saved over it.
function MachineRunLimit({ machine, on, version, token, onChanged }) {
  const [draft, setDraft] = useState(null);
  const [sending, setSending] = useState(false);
  const [note, setNote] = useState("");
  const [conflict, setConflict] = useState(false);
  const limit = Number.isInteger(machine.max_active) ? machine.max_active : null;
  const problem = typeof machine.problem === "string" ? machine.problem : null;
  const typed = draft === null ? "" : draft.trim();
  const valid = typed === "" || (/^\d+$/.test(typed) && Number(typed) >= 1 && Number.isSafeInteger(Number(typed)));
  const clear = () => {
    setNote("");
    setConflict(false);
  };
  const send = async () => {
    setSending(true);
    clear();
    try {
      const response = await actionRequest(API_SETTINGS + "/machine-runs", token, { max_active: typed === "" ? null : Number(typed), version });
      if (response.status === 401) return;
      if (response.ok) {
        // Closed here too: saving the number already there keeps the version, so nothing remounts this.
        setSending(false);
        setDraft(null);
        onChanged();
        return;
      }
      setNote(await reasonOf(response, "The change could not be made."));
      setConflict(response.status === 409);
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setSending(false);
  };
  return (
    <>
      <dl className="settings-fields">
        <div className="settings-row" data-machine-limit>
          <dt>Runs at once on this machine</dt>
          <dd className="settings-value">
            <span>{problem !== null ? "Not valid" : limit === null ? "No limit" : "At most " + limit}</span>
            {on && typeof version === "string" && draft === null ? (
              <button type="button" aria-label="Edit runs at once on this machine" data-machine-limit-edit onClick={() => { clear(); setDraft(limit === null ? "" : String(limit)); }}>
                <Icon name="pencil" size={16} />
                Edit
              </button>
            ) : null}
          </dd>
        </div>
      </dl>
      {problem !== null ? <p className="settings-block" role="alert">{problem}</p> : null}
      {draft !== null ? (
        <div className="settings-block">
          <label className="field">
            <span className="field-label">Runs at once, or empty for no limit</span>
            <input type="text" inputMode="numeric" autoComplete="off" placeholder="For example 3" data-machine-limit-input aria-invalid={valid ? "false" : "true"} value={draft} disabled={sending} onChange={(event) => setDraft(event.target.value)} />
          </label>
          {!valid ? <p className="error-text" role="alert" data-machine-limit-invalid>Type a whole number of 1 or more, or leave it empty for no limit.</p> : null}
          <div className="settings-actions">
            <button type="button" className="primary-button" data-machine-limit-save disabled={sending || !valid} onClick={send}><Icon name="check" size={16} />Save</button>
            <button type="button" data-cancel disabled={sending} onClick={() => { clear(); setDraft(null); }}>Cancel</button>
          </div>
        </div>
      ) : null}
      <p className="settings-hint muted">A project's own limit and its wait for a review still hold its queue too.</p>
      <SettingsNotes sending={sending} note={note} conflict={conflict} onReload={() => { clear(); onChanged(); }} />
    </>
  );
}

// What an editor starts on: the role's own harness, model and effort when they are offered, else the first.
function startingChoice(options, agent) {
  const own = options.find((option) => agent && option.harness === agent.harness) || options[0];
  return { harness: own.harness, model: agent && own.models.includes(agent.model) ? agent.model : own.models[0], effort: keptEffort(own, agent && agent.effort) };
}

// What Save sends for a choice: the effort (null when not set) only when the harness takes levels, so a
// harness without them leaves the stored effort to the server.
function sentChoice(options, choice) {
  const option = options.find((each) => each.harness === choice.harness);
  const sent = { harness: choice.harness, model: choice.model };
  if (effortsOf(option).length > 0) sent.effort = choice.effort || null;
  return sent;
}

// Edit under an Implementer or Reviewer card: reads the options, offers a harness and a model from
// them, and Save asks before it sends the choice with the version the settings were read at.
function AgentEditor({ title, role, agent, version, token, onChanged, icon = roleIcon(role) }) {
  const [phase, setPhase] = useState("idle");
  const [options, setOptions] = useState([]);
  const [choice, setChoice] = useState(null);
  const [note, setNote] = useState("");
  const [conflict, setConflict] = useState(false);
  if (typeof version !== "string") {
    return (
      <>
        <SettingsHead icon={icon}>{title}</SettingsHead>
        <AgentFields agent={agent} />
      </>
    );
  }
  const edit = async () => {
    setPhase("loading");
    setNote("");
    setConflict(false);
    try {
      const response = await get(API_SETTINGS + "/options", token);
      if (response.status === 401) return;
      const listed = response.ok ? optionsFor(parseOptions(await response.json()) ?? [], role) : [];
      if (listed.length === 0) {
        setNote("There are no harnesses to choose from.");
        setPhase("idle");
        return;
      }
      setOptions(listed);
      setChoice(startingChoice(listed, agent));
      setPhase("editing");
    } catch (unreachable) {
      setNote("The server could not be reached.");
      setPhase("idle");
    }
  };
  const pickHarness = (harness) => {
    const option = options.find((each) => each.harness === harness);
    if (option) setChoice({ harness, model: option.models[0], effort: keptEffort(option, choice.effort) });
  };
  const send = async () => {
    setPhase("sending");
    let text = "The change could not be made.";
    try {
      const response = await actionRequest(API_SETTINGS + "/agents", token, { [role]: sentChoice(options, choice), version });
      if (response.status === 401) return;
      if (response.ok) {
        onChanged();
        return;
      }
      let reply = null;
      try {
        reply = await response.json();
      } catch (unreadable) {
        reply = null;
      }
      if (reply !== null && typeof reply.error === "string") text = reply.error;
      setConflict(response.status === 409);
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const current = options.find((option) => choice !== null && option.harness === choice.harness);
  const levels = effortsOf(current);
  const question = choice === null ? "" : "Save " + role + ": " + choice.harness + " " + choice.model + (levels.length > 0 ? ", effort " + (choice.effort || "not set") : "") + "?";
  const editing = phase === "editing" || phase === "asking";
  const fields = editing ? {
    harness: <select data-agent-harness aria-label={title + " harness"} value={choice.harness} disabled={phase !== "editing"} onChange={(event) => pickHarness(event.target.value)}>{options.map((option) => <option key={option.harness} value={option.harness}>{option.harness}</option>)}</select>,
    model: <select data-agent-model aria-label={title + " model"} value={choice.model} disabled={phase !== "editing"} onChange={(event) => setChoice({ ...choice, model: event.target.value })}>{current.models.map((model) => <option key={model} value={model}>{model}</option>)}</select>,
  } : {};
  if (editing && levels.length > 0) {
    fields.effort = <select data-agent-effort aria-label={title + " effort"} value={choice.effort} disabled={phase !== "editing"} onChange={(event) => setChoice({ ...choice, effort: event.target.value })}><option value="">Not set</option>{levels.map((level) => <option key={level} value={level}>{level}</option>)}</select>;
  }
  const action = phase === "idle" ? <button type="button" data-agent-edit={role} onClick={edit}><Icon name="pencil" size={16} />Edit</button> : phase === "loading" ? <span role="status" className="muted">Loading the options…</span> : null;
  return (
    <>
      <SettingsHead icon={icon} action={action}>{title}</SettingsHead>
      <AgentFields agent={agent} edit={fields} />
      {phase === "editing" ? (
        <div className="settings-block settings-actions">
          <button type="button" className="primary-button" data-agent-save onClick={() => setPhase("asking")}><Icon name="check" size={16} />Save</button>
          <button type="button" data-cancel onClick={() => setPhase("idle")}>Cancel</button>
        </div>
      ) : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={question} detail="Runs already going keep their model." answer="Yes, save" tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("editing")} />
      ) : null}
      <SettingsNotes sending={phase === "sending"} note={note} conflict={conflict} onReload={() => { setNote(""); setConflict(false); onChanged(); }} />
    </>
  );
}

// The Storage card's cleanup, while remote actions are on: "Preview cleanup" reads what a cleanup would
// remove and lists it; "Clean up" asks with the preview's totals and sends its hash, so only the set shown
// is removed. A set that changed since, or a busy prune, is shown in the server's words.
function parsePreview(data) {
  const counts = ["files", "bytes", "runs", "metadata"];
  return data !== null && typeof data === "object" && isTextList(data.lines) && counts.every((key) => Number.isInteger(data[key])) && typeof data.size === "string" && typeof data.hash === "string" ? data : null;
}

function StorageCleanup({ token }) {
  const [phase, setPhase] = useState("idle");
  const [preview, setPreview] = useState(null);
  const [lines, setLines] = useState([]);
  const [note, setNote] = useState("");
  const look = async () => {
    setPhase("loading");
    setNote("");
    setLines([]);
    setPreview(null);
    try {
      const response = await get(API_SETTINGS + "/storage/preview", token);
      if (response.status === 401) return;
      if (!response.ok) {
        setNote(await reasonOf(response, "The cleanup could not be previewed."));
        setPhase("idle");
        return;
      }
      const found = parsePreview(await response.json());
      if (found === null) {
        setNote("The cleanup could not be previewed.");
        setPhase("idle");
        return;
      }
      setPreview(found);
      setPhase("previewed");
    } catch (unreachable) {
      setNote("The server could not be reached.");
      setPhase("idle");
    }
  };
  const send = async () => {
    setPhase("sending");
    try {
      const response = await actionRequest(API_SETTINGS + "/storage/prune", token, { hash: preview.hash });
      if (response.status === 401) return;
      if (response.ok) {
        let reply = null;
        try {
          reply = await response.json();
        } catch (unreadable) {
          reply = null;
        }
        setLines(reply !== null && isTextList(reply.lines) ? reply.lines : ["Cleaned up."]);
      } else {
        setNote(await reasonOf(response, "The cleanup could not be done."));
      }
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setPreview(null);
    setPhase("idle");
  };
  const something = preview !== null && preview.files + preview.metadata > 0;
  const question = preview === null ? "" : "Clean up " + plural(preview.files, "file", "files") + ", " + preview.size + " across " + plural(preview.runs, "run", "runs") + (preview.metadata > 0 ? ", and the metadata of " + plural(preview.metadata, "run", "runs") : "") + "?";
  // An empty preview still says so, whether or not the server worded it.
  const listed = preview === null ? [] : something || preview.lines.length > 0 ? preview.lines : ["Nothing to prune."];
  return (
    <>
      <div className="settings-row">
        <span className="settings-label">Run files past their retention</span>
        {phase === "idle" ? <button type="button" data-storage-preview onClick={look}><Icon name="search" size={16} />Preview cleanup</button> : null}
        {phase === "loading" ? <span role="status" className="muted">Reading what a cleanup would remove…</span> : null}
      </div>
      {preview !== null && phase !== "loading" ? (
        <div className="settings-block">
          <ul className="storage-preview">{listed.map((line, index) => <li key={index} data-storage-line>{line}</li>)}</ul>
        </div>
      ) : null}
      {preview !== null && phase !== "loading" && preview.snapshots != null && isTextList(preview.snapshots.lines) && preview.snapshots.lines.length > 0 ? (
        <div className="settings-block">
          <span className="settings-label">Snapshots kept ({preview.snapshots.size}, never cleaned up)</span>
          <ul className="storage-preview">{preview.snapshots.lines.map((line, index) => <li key={index} data-snapshot-line>{line}</li>)}</ul>
        </div>
      ) : null}
      {phase === "previewed" ? (
        <div className="settings-block settings-actions" role="group" aria-label="Storage cleanup">
          {something ? <button type="button" className="danger-button" data-storage-prune onClick={() => setPhase("asking")}><Icon name="trash" size={16} />Clean up</button> : null}
          <button type="button" data-cancel onClick={() => { setPreview(null); setPhase("idle"); }}>Cancel</button>
        </div>
      ) : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={question} answer="Yes, clean up" tone="danger" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("previewed")} />
      ) : null}
      {lines.length > 0 ? <div className="settings-block"><ul role="status" className="storage-result">{lines.map((line, index) => <li key={index}>{line}</li>)}</ul></div> : null}
      <SettingsNotes sending={phase === "sending"} sendingText="Cleaning up…" note={note} conflict={false} />
    </>
  );
}

// The Storage card's "Kept worktrees", while remote actions are on: every worktree orq made that a run left
// behind, grouped by project, read from /api/storage/worktrees when the card opens (a server without the
// route shows nothing). Each card's file list starts collapsed under its count. Delete asks first: a merged
// worktree holding only ignored files says they go with it, and any other names the kind of work it holds
// (not its paths) and waits for its branch name typed back, then sends force. "Delete all
// merged" removes the safe ones together. A refusal, such as a worktree changed since it was read, is shown
// in the server's words.
const API_WORKTREES = "/api/storage/worktrees";

function parseKept(data) {
  if (data === null || typeof data !== "object" || !Array.isArray(data.projects) || !Number.isInteger(data.count) || typeof data.size !== "string") return null;
  const projects = data.projects.filter((p) => p !== null && typeof p === "object" && typeof p.id === "string" && typeof p.name === "string" && Array.isArray(p.worktrees));
  return { count: data.count, size: data.size, projects: projects.map((p) => ({ id: p.id, name: p.name, worktrees: p.worktrees.filter((w) => w !== null && typeof w === "object" && typeof w.branch === "string" && typeof w.version === "string") })) };
}

// A branch as a URL path: each segment encoded, its slashes kept, as the delete route reads it.
function branchPath(branch) {
  return branch.split("/").map(encodeURIComponent).join("/");
}

const plural = (n, one, many) => n + " " + (n === 1 ? one : many);
const keptFiles = (worktree) => (Array.isArray(worktree.files) ? worktree.files.filter((f) => f !== null && typeof f === "object" && typeof f.path === "string") : []);
const moreFiles = (worktree) => (Number.isInteger(worktree.more_files) && worktree.more_files > 0 ? worktree.more_files : 0);

function commitsText(worktree) {
  if (!Number.isInteger(worktree.commits)) return "commits unknown";
  if (worktree.commits === 0 && worktree.no_commits === true) return "no commits yet";
  return worktree.commits === 0 ? "merged" : plural(worktree.commits, "commit", "commits") + " not on " + (worktree.target || "the target");
}

function deleteQuestion(worktree) {
  const files = keptFiles(worktree);
  const more = moreFiles(worktree);
  // The paths are on the worktree's card right above the question, so it names only what is lost.
  const ignored = files.length > 0 || more > 0 ? " Its ignored files are deleted with it." : "";
  if (worktree.safe === true) return "Delete this worktree and its branch?" + ignored;
  const resume = worktree.resumable === true ? " Its run can then no longer be resumed." : "";
  const parts = [];
  if (Number.isInteger(worktree.commits) && worktree.commits > 0) parts.push(commitsText(worktree));
  else if (!Number.isInteger(worktree.commits)) parts.push("commits that could not be counted");
  if (files.some((f) => f.kind !== "ignored") || more > 0) parts.push("its changed files");
  if (worktree.files_unreadable === true) parts.push("files that could not be read");
  // Nothing but a run to resume keeps it from being safe: only its ignored files go with it.
  if (parts.length === 0) return "Delete this worktree and its branch?" + ignored + resume;
  return "Delete this worktree and its branch with " + parts.join(" and ") + "? They are lost for good." + resume;
}

function KeptWorktree({ projectId, worktree, onDelete }) {
  const files = keptFiles(worktree);
  const more = moreFiles(worktree);
  return (
    <li className="kept-card" data-kept-worktree>
      <div className="kept-card-head">
        <code className="kept-branch">{worktree.branch}</code>
        <span className="muted">{typeof worktree.size === "string" ? worktree.size : "size unknown"}</span>
      </div>
      <div className="kept-facts">
        {typeof worktree.run === "string" && RUN_ID.test(worktree.run) ? (
          <a href={runHref(projectId, worktree.run)} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(runHref(projectId, worktree.run)); } }}>{worktree.run}</a>
        ) : null}
        {typeof worktree.ending === "string" ? <span>{"Run ended: " + worktree.ending}</span> : null}
        <span className={worktree.merged === true ? "kept-merged" : undefined}>{commitsText(worktree)}</span>
      </div>
      {typeof worktree.reason === "string" && worktree.reason !== "" ? <p className="kept-reason muted">{"Kept because " + worktree.reason}</p> : null}
      {worktree.resumable === true ? <p className="kept-reason muted">Its run can be resumed; deleting it ends that.</p> : null}
      {files.length > 0 || more > 0 ? (
        <details className="kept-files-details" data-kept-files>
          <summary><span>{files.length === 0 ? plural(more, "file", "files") : plural(files.length, "file", "files") + (more > 0 ? " and " + more + " more" : "")}</span><Icon name="chevronDown" size={16} /></summary>
          <ul className="kept-files">
            {files.map((file) => <li key={file.path} data-kept-file>{file.path + " (" + file.kind + ")"}</li>)}
            {more > 0 ? <li>{"and " + more + " more"}</li> : null}
          </ul>
        </details>
      ) : null}
      {worktree.files_unreadable === true ? <p className="muted">The changed files could not be read.</p> : null}
      <div className="kept-actions">
        <button type="button" className="danger-button" data-kept-delete onClick={onDelete}><Icon name="trash" size={16} />Delete</button>
      </div>
    </li>
  );
}

// One delete-merged takes at most 200 worktrees and 64 KiB; batches stay at half of each.
const MERGED_BATCH = 100;
const MERGED_BATCH_BYTES = 32 * 1024;

function mergedBatches(all) {
  const encoder = new TextEncoder();
  const batches = [];
  let current = [];
  let bytes = 0;
  for (const worktree of all) {
    const size = encoder.encode(JSON.stringify(worktree)).length + 1;
    if (current.length > 0 && (current.length >= MERGED_BATCH || bytes + size > MERGED_BATCH_BYTES)) {
      batches.push(current);
      current = [];
      bytes = 0;
    }
    current.push(worktree);
    bytes += size;
  }
  if (current.length > 0) batches.push(current);
  return batches;
}

function KeptWorktrees({ token }) {
  const [kept, setKept] = useState(null);
  const [absent, setAbsent] = useState(false);
  const [asking, setAsking] = useState(null);
  const [typed, setTyped] = useState("");
  const [sending, setSending] = useState(false);
  const [lines, setLines] = useState([]);
  const [note, setNote] = useState("");
  const load = async () => {
    try {
      const response = await get(API_WORKTREES, token);
      if (response.status === 401) return;
      if (response.status === 404) {
        setAbsent(true);
        return;
      }
      if (!response.ok) {
        setNote(await reasonOf(response, "The kept worktrees could not be read."));
        return;
      }
      const found = parseKept(await response.json());
      if (found === null) setNote("The kept worktrees could not be read.");
      else setKept(found);
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
  };
  useEffect(() => {
    load();
  }, []);
  const post = async (path, body, done) => {
    setSending(true);
    setNote("");
    setLines([]);
    try {
      const response = await actionRequest(path, token, body);
      if (response.status === 401) return;
      if (response.ok) {
        let reply = null;
        try {
          reply = await response.json();
        } catch (unreadable) {
          reply = null;
        }
        setLines(done(reply));
      } else {
        setNote(await reasonOf(response, "The worktree could not be deleted."));
      }
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setAsking(null);
    setTyped("");
    setSending(false);
    await load();
  };
  if (absent) return null;
  const safe = kept === null ? [] : kept.projects.flatMap((p) => p.worktrees.filter((w) => w.safe === true).map((w) => ({ project: p.id, branch: w.branch, version: w.version })));
  const ask = (next) => {
    setAsking(next);
    setTyped("");
    setLines([]);
    setNote("");
  };
  const deleteOne = ({ project, worktree }) => {
    const body = worktree.safe === true ? { version: worktree.version } : { version: worktree.version, force: true };
    post(API_WORKTREES + "/" + encodeURIComponent(project) + "/" + branchPath(worktree.branch) + "/delete", body, () => ["Deleted " + worktree.branch + "."]);
  };
  // Sent a batch at a time, as the server takes only so many in one request; a batch it refuses stops the rest.
  const deleteMerged = async (all) => {
    setSending(true);
    setNote("");
    setLines([]);
    let gone = 0;
    const failed = [];
    try {
      for (const batch of mergedBatches(all)) {
        const response = await actionRequest(API_WORKTREES + "/delete-merged", token, { worktrees: batch });
        if (response.status === 401) return;
        if (!response.ok) {
          setNote(await reasonOf(response, "The worktrees could not be deleted."));
          break;
        }
        let reply = null;
        try {
          reply = await response.json();
        } catch (unreadable) {
          reply = null;
        }
        const results = reply !== null && Array.isArray(reply.results) ? reply.results.filter((r) => r !== null && typeof r === "object") : [];
        gone += results.filter((r) => r.deleted === true).length;
        failed.push(...results.filter((r) => r.deleted !== true).map((r) => String(r.branch) + ": " + (typeof r.error === "string" ? r.error : "not deleted")));
      }
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setLines(["Deleted " + gone + " of " + plural(all.length, "merged worktree.", "merged worktrees."), ...failed]);
    setAsking(null);
    setTyped("");
    setSending(false);
    await load();
  };
  const heading = kept === null || kept.count === 0 ? "Kept worktrees" : "Kept worktrees · " + kept.count + " · " + kept.size;
  return (
    <div className="kept-worktrees" data-kept-worktrees>
      <h3 className="settings-subhead">{heading}</h3>
      <p className="muted">Worktrees orq made that a run left behind, across every project.</p>
      {kept !== null && kept.count === 0 ? <p className="muted">No kept worktrees</p> : null}
      {kept !== null
        ? kept.projects.filter((p) => p.worktrees.length > 0).map((project) => (
            <section key={project.id} className="kept-project" aria-label={projectLabel(project)}>
              <h4>{projectLabel(project)}</h4>
              <ul className="kept-list">
                {project.worktrees.map((worktree) => (
                  <Fragment key={worktree.branch}>
                    <KeptWorktree projectId={project.id} worktree={worktree} onDelete={() => ask({ project: project.id, worktree })} />
                    {asking !== null && asking.worktree === worktree ? (
                      <li>
                        <Confirm question={deleteQuestion(worktree)} answer="Yes, delete" tone="danger" busy={sending} blocked={worktree.safe !== true && typed !== worktree.branch} onConfirm={() => deleteOne(asking)} onCancel={() => setAsking(null)}>
                          {worktree.safe !== true ? (
                            <label className="field">
                              <span className="field-label">{"Type " + worktree.branch + " to confirm"}</span>
                              <input type="text" autoComplete="off" spellCheck="false" data-kept-branch-typed value={typed} onChange={(event) => setTyped(event.target.value)} />
                            </label>
                          ) : null}
                        </Confirm>
                      </li>
                    ) : null}
                  </Fragment>
                ))}
              </ul>
            </section>
          ))
        : null}
      {safe.length >= 2 && asking === null ? (
        <div className="settings-block settings-actions">
          <button type="button" className="danger-button" data-kept-delete-merged onClick={() => ask({ merged: safe })}><Icon name="trash" size={16} />Delete all merged</button>
        </div>
      ) : null}
      {asking !== null && asking.merged !== undefined ? (
        <Confirm question={"Delete " + asking.merged.length + " merged worktrees and their branches?"} answer="Yes, delete all" tone="danger" busy={sending} onConfirm={() => deleteMerged(asking.merged)} onCancel={() => setAsking(null)}>
          <ul className="kept-files">{asking.merged.map((w) => <li key={w.project + "/" + w.branch}>{w.branch}</li>)}</ul>
        </Confirm>
      ) : null}
      {lines.length > 0 ? <div className="settings-block"><ul role="status" className="storage-result">{lines.map((line, index) => <li key={index}>{line}</li>)}</ul></div> : null}
      <SettingsNotes sending={sending} sendingText="Deleting…" note={note} conflict={false} />
    </div>
  );
}

// Under an agent card that cannot be edited while remote actions are off: why, and how to edit it.
const ACTIONS_OFF_AGENT_HINT = <p className="settings-hint muted" data-actions-off-hint>Turn remote actions on in Settings to change this agent.</p>;

export function SettingsView({ settings, reloads, token, onChanged }) {
  const on = settings.remote_actions === true;
  const machine = settings.machine_runs ?? null;
  return (
    <>
      <section className="card settings-card">
        <SettingsHead icon="sliders">Run settings</SettingsHead>
        <RemoteActionsSwitch key={String(on) + " " + settings.version} on={on} version={settings.version} token={token} onChanged={onChanged} />
        {machine !== null && typeof machine === "object" ? <MachineRunLimit key={"runs " + settings.version} machine={machine} on={on} version={settings.version} token={token} onChanged={onChanged} /> : null}
      </section>
      <PushCard key={"push " + reloads} token={token} />
      {settings.server !== null ? <ServerCard server={settings.server} on={on} token={token} onChanged={onChanged} /> : null}
      <div className="settings-group-head" data-machine-defaults>
        <h2>Machine defaults</h2>
        <p>Each project can override these on its own Settings page.</p>
      </div>
      {[["Implementer", "implementer"], ["Reviewer", "reviewer"]].map(([title, role]) => (
        <section key={role} className="card settings-card">
          {on ? (
            <AgentEditor key={settings.version} title={title} role={role} agent={settings[role]} version={settings.version} token={token} onChanged={onChanged} />
          ) : (
            <>
              <SettingsHead icon={roleIcon(role)}>{title}</SettingsHead>
              <AgentFields agent={settings[role]} />
              {ACTIONS_OFF_AGENT_HINT}
            </>
          )}
        </section>
      ))}
      {on ? (
        <section className="card settings-card">
          <SettingsHead icon="folder">Storage</SettingsHead>
          <StorageCleanup token={token} />
          <KeptWorktrees token={token} />
        </section>
      ) : null}
    </>
  );
}
