// Runs the built React page in jsdom with a scripted fetch, then prints what happened as
// JSON in the same shape as web_harness.js.
//
//   node web_react_harness.mjs <bundle> '<scenario json>'   one scenario: its JSON on stdout, or exit status 1
//                                                            and what went wrong on stderr
//   node web_react_harness.mjs --serve <dir>                 a server for many scenarios on <dir>/server.sock
//
// scenario = { responses: [ {status, json} | {reject: true} ... ],
//              steps: [ {submit: "<token>"} | {click: "button", index?} | {release: n} | {back: true} ] }
//
// The web tests use the server, through web_deps::react_harness: starting node, loading jsdom and compiling the
// bundle is most of a one-shot run, so a test run pays for it once instead of once per scenario. The server's
// worker threads run one scenario at a time each, every scenario in a fresh jsdom window with its own fetch mocks,
// timers and storage, and answer with what a one-shot run would have printed and the status it would have ended with.
import { readFileSync, unlinkSync } from "node:fs";
import { createHash } from "node:crypto";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { Console } from "node:console";
import { Writable } from "node:stream";
import { availableParallelism } from "node:os";
import { createServer } from "node:net";
import vm from "node:vm";
import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "../web-src/package.json"));
const { JSDOM, VirtualConsole } = require("jsdom");

// The page's console, and jsdom's own errors, go where a one-shot run's console puts them: log and info to the
// scenario's stdout, warnings and errors to its stderr.
const pageConsole = (io) => {
  const stream = (write) => new Writable({ write(chunk, _encoding, done) { write(String(chunk)); done(); } });
  return new VirtualConsole().forwardTo(new Console({ stdout: stream(io.out), stderr: stream(io.err) }));
};

// The bundle is compiled once for each text it has, and run in each scenario's own window. It is read again for
// every scenario, so a bundle rebuilt while the server runs is the one the next scenario gets.
const compiled = new Map();
const compile = (path) => {
  const text = readFileSync(path, "utf8");
  const known = compiled.get(path);
  if (known && known.text === text) return known.script;
  if (compiled.size >= 8) compiled.clear();
  const script = new vm.Script(text, { filename: path });
  compiled.set(path, { text, script });
  return script;
};

// One scenario in a fresh window: the result goes to io.out. It throws when the scenario fails. The body keeps the
// layout it had as the whole of a one-shot run.
async function play(bundlePath, scenarioText, io) {
const scenario = JSON.parse(scenarioText);

const dom = new JSDOM('<!doctype html><html><body><div id="app"><p>Loading the review inbox…</p></div></body></html>', {
  url: "http://localhost" + (scenario.url || "/reviews"),
  runScripts: "outside-only",
  virtualConsole: pageConsole(io),
});
const { window } = dom;
const root = window.document.getElementById("app");
// A phone-width screen when the scenario asks for one, since jsdom has no layout.
// A screen of the given size and boxes where the scenario places them, since jsdom has no layout:
// rects is [{selector, top, left, width, height}], the first whose selector an element matches wins.
const resize = (view) => {
  Object.defineProperty(window, "innerWidth", { value: view.width, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: view.height, configurable: true });
};
if (scenario.viewport) resize(scenario.viewport);
if (scenario.rects) {
  const measured = window.Element.prototype.getBoundingClientRect;
  window.Element.prototype.getBoundingClientRect = function () {
    const box = scenario.rects.find((rect) => this.matches(rect.selector));
    if (!box) return measured.call(this);
    return { top: box.top, left: box.left, width: box.width, height: box.height, right: box.left + box.width, bottom: box.top + box.height, x: box.left, y: box.top };
  };
}
// A ResizeObserver the scenario drives when it asks for one: a step {resize: rects} moves the boxes and tells every
// live observer about the elements it watches, and each snapshot counts the elements still watched.
const watchers = new Set();
if (scenario.resize_observer === true) {
  window.ResizeObserver = class {
    constructor(run) { this.run = run; this.watched = new Set(); watchers.add(this); }
    observe(el) { this.watched.add(el); }
    unobserve(el) { this.watched.delete(el); }
    disconnect() { this.watched.clear(); watchers.delete(this); }
  };
}
const watchedCount = () => [...watchers].reduce((sum, watcher) => sum + watcher.watched.size, 0);
if (scenario.phone === true) window.matchMedia = (query) => ({ matches: true, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
// A screen that turns between phone and wide when the scenario asks for one: it starts as `phone_switch` says, and
// a step {phone: true|false} turns it and tells every listener, as rotating a tablet or resizing a window does.
let phoneNow = scenario.phone_switch === true;
const phoneListeners = new Set();
if (scenario.phone_switch !== undefined) {
  window.matchMedia = (query) => ({
    get matches() { return phoneNow; },
    media: query,
    addEventListener(_kind, listener) { phoneListeners.add(listener); },
    removeEventListener(_kind, listener) { phoneListeners.delete(listener); },
    addListener(listener) { phoneListeners.add(listener); },
    removeListener(listener) { phoneListeners.delete(listener); },
  });
}

// Intervals are faked so a test can fire them: {id, delay, active, run}. Only setInterval is faked;
// React schedules its own work with other timers.
const intervals = [];
// The page's age clock runs on this interval; it is reported apart so a test of the refresh timers is not disturbed.
const CLOCK_MS = 20000;
// A step {clock: ms} moves "now" forward without a reply or a timer.
let skew = 0;
const RealDate = window.Date;
window.Date = class extends RealDate {
  constructor(...args) { if (args.length === 0) super(RealDate.now() + skew); else super(...args); }
  static now() { return RealDate.now() + skew; }
};
window.setInterval = (run, delay) => { intervals.push({ delay, active: true, run }); return intervals.length; };
window.clearInterval = (id) => { if (intervals[id - 1]) intervals[id - 1].active = false; };
// Listeners for the tab being shown or hidden, so a test can see that leaving a page removes its own.
const visibilityListeners = new Set();
const addListener = window.document.addEventListener.bind(window.document);
const removeListener = window.document.removeEventListener.bind(window.document);
window.document.addEventListener = (type, listener, options) => { if (type === "visibilitychange") visibilityListeners.add(listener); return addListener(type, listener, options); };
window.document.removeEventListener = (type, listener, options) => { if (type === "visibilitychange") visibilityListeners.delete(listener); return removeListener(type, listener, options); };
let visibility = "visible";
Object.defineProperty(window.document, "visibilityState", { get() { return visibility; } });
Object.defineProperty(window.document, "hidden", { get() { return visibility === "hidden"; } });

// Retry timers of the live follower (3000 ms) are faked too, so a test fires them: {fire: 3000}.
const timeouts = [];
const realSetTimeout = window.setTimeout.bind(window);
const realClearTimeout = window.clearTimeout.bind(window);
// The sign-in status deadline (8000 ms) is faked apart from those, so a test fires it with {expire: 8000}.
const deadlines = [];
const DEADLINE_MS = 8000;
const DEADLINE_IDS = 1000000;
window.setTimeout = (run, delay, ...rest) => {
  if (delay === 3000) { timeouts.push({ active: true, run }); return -timeouts.length; }
  if (delay === DEADLINE_MS) { deadlines.push({ active: true, run }); return -(DEADLINE_IDS + deadlines.length); }
  return realSetTimeout(run, delay, ...rest);
};
window.clearTimeout = (id) => {
  if (id <= -DEADLINE_IDS) { if (deadlines[-id - DEADLINE_IDS - 1]) deadlines[-id - DEADLINE_IDS - 1].active = false; }
  else if (id < 0) { if (timeouts[-id - 1]) timeouts[-id - 1].active = false; }
  else realClearTimeout(id);
};
window.TextDecoder = TextDecoder;

// A download is a Blob given to createObjectURL and an anchor with a `download` name that is clicked;
// both are recorded, and the blobs are read at the end as `downloads: [{name, type, text, revoked}]`.
const blobs = [];
const downloads = [];
window.URL.createObjectURL = (blob) => { blobs.push({ blob, revoked: false }); return "blob:harness-" + (blobs.length - 1); };
window.URL.revokeObjectURL = (url) => { const entry = blobs[Number(String(url).replace("blob:harness-", ""))]; if (entry) entry.revoked = true; };
window.HTMLAnchorElement.prototype.click = function () { downloads.push({ name: this.getAttribute("download"), href: this.getAttribute("href"), entry: blobs[Number(String(this.getAttribute("href")).replace("blob:harness-", ""))] }); };
const readBlob = (blob) => new Promise((resolve) => { const reader = new window.FileReader(); reader.onload = () => resolve(reader.result); reader.readAsText(blob); });

// Scrolling is recorded by the id of the element scrolled into view; there is no layout to do it.
const scrolled = [];
window.HTMLElement.prototype.scrollIntoView = function () { scrolled.push(this.id); };

const requests = [];
const held = {};
const responses = [...scenario.responses];
const storageReplies = [...(scenario.storage || [])];
const archivedReplies = [...(scenario.archived || [])];
const storageRequests = [];
const todoReplies = [...(scenario.todo || [])];
const todoRequests = [];

// The /auth routes are answered apart from the scripted responses, so they never shift them: a
// scenario may give `auth` (the status answer), otherwise the server has no passkey support (404).
const authRequests = [];
// A scenario may give `webauthn`: {secure, api, answer}. `secure` is whether the page counts as a
// secure context, `api` whether the browser has the credential API at all, and `answer` what its
// get() hands back (ids and responses as arrays of bytes). Without it the browser has none of this.
// `cancel` makes get() reject, as when the person dismisses the prompt.
// `auth_replies` maps other /auth paths to the JSON they answer with (anything else is a 404).
if (scenario.webauthn) {
  const spec = scenario.webauthn;
  Object.defineProperty(window, "isSecureContext", { value: spec.secure === true, configurable: true });
  if (spec.api) {
    const buffer = (bytes) => window.Uint8Array.from(bytes).buffer;
    window.PublicKeyCredential = function PublicKeyCredential() {};
    Object.defineProperty(window.navigator, "credentials", {
      configurable: true,
      value: {
        get: () => spec.cancel ? Promise.reject(new window.DOMException("cancelled", "NotAllowedError")) : Promise.resolve(spec.answer ? { rawId: buffer(spec.answer.rawId), response: { clientDataJSON: buffer(spec.answer.clientDataJSON), authenticatorData: buffer(spec.answer.authenticatorData), signature: buffer(spec.answer.signature) } } : null),
        create: () => Promise.resolve(null),
      },
    });
  }
}
// A scenario may give `service_worker`: {secure, waiting}. `secure` is whether the page counts as a
// secure context, `waiting` whether the registration holds a new release waiting to take over (the
// page is already controlled). `worker` in the output lists what was registered and what the page
// told the waiting worker.
const worker = { registered: [], messages: [] };
Object.defineProperty(worker, "found", { value: [], enumerable: false });
if (scenario.service_worker) {
  const spec = scenario.service_worker;
  Object.defineProperty(window, "isSecureContext", { value: spec.secure === true, configurable: true });
  const waiting = { state: "installed", postMessage: (message) => worker.messages.push(message) };
  Object.defineProperty(window.navigator, "serviceWorker", {
    configurable: true,
    value: {
      controller: {},
      register: (url, options) => {
        worker.registered.push({ url, scope: options && options.scope });
        // `waiting: "later"`: no release at first; an `update_found` step installs one.
        const registration = { waiting: spec.waiting === true ? waiting : null, installing: null };
        registration.addEventListener = (type, listener) => {
          if (type === "updatefound") worker.found.push(() => { registration.installing = waiting; listener(); });
        };
        return Promise.resolve(registration);
      },
      addEventListener: () => {},
    },
  });
}
// A scenario may give `user_agent`, what navigator.userAgent says.
if (typeof scenario.user_agent === "string") Object.defineProperty(window.navigator, "userAgent", { value: scenario.user_agent, configurable: true });
// A scenario may give `push`: {permission, subscription, subscribed, supported, ready}. A browser with web push (unless
// `supported` is false): Notification.requestPermission() answers `permission`, and the service worker's pushManager
// subscribes with `subscription` (what its toJSON() gives). With `subscribed` true, getSubscription() gives that
// subscription from the start; with `lookup_fails_after` n, every getSubscription() after the first n rejects.
// `pushed` in the output lists the permission asks, the subscribe options (the key
// as an array of bytes), and how many times a subscription was unsubscribed.
const pushed = { asked: 0, subscribed: [], unsubscribed: 0 };
if (scenario.push) {
  const spec = scenario.push;
  Object.defineProperty(window, "isSecureContext", { value: true, configurable: true });
  if (spec.supported !== false) {
    window.Notification = { permission: "default", requestPermission: () => { pushed.asked += 1; window.Notification.permission = spec.permission; return Promise.resolve(spec.permission); } };
    window.PushManager = function PushManager() {};
    let current = null;
    let lookups = 0;
    const subscription = () => {
      const made = { endpoint: (spec.subscription || {}).endpoint, toJSON: () => spec.subscription, unsubscribe: () => { pushed.unsubscribed += 1; if (current === made) current = null; return Promise.resolve(true); } };
      return made;
    };
    if (spec.subscribed === true) current = subscription();
    const registration = {
      waiting: null,
      installing: null,
      addEventListener: () => {},
      pushManager: {
        getSubscription: () => {
          lookups += 1;
          if (Number.isInteger(spec.lookup_fails_after) && lookups > spec.lookup_fails_after) return Promise.reject(new Error("the subscription could not be read"));
          return Promise.resolve(current);
        },
        subscribe: (options) => {
          pushed.subscribed.push({ userVisibleOnly: options.userVisibleOnly, applicationServerKey: [...new Uint8Array(options.applicationServerKey)] });
          current = subscription();
          return Promise.resolve(current);
        },
      },
    };
    Object.defineProperty(window.navigator, "serviceWorker", {
      configurable: true,
      // `ready: "never"`: no worker ever activates, so serviceWorker.ready never settles.
      value: { controller: null, ready: spec.ready === "never" ? new Promise(() => {}) : Promise.resolve(registration), register: () => Promise.resolve(registration), addEventListener: () => {} },
    });
  }
}
// The /api/push routes are answered from `push_replies`, apart from `responses`, so they never shift them:
// it maps "METHOD /path" to a reply ({status, json}, or bare JSON for a 200). A list of replies answers in
// turn, the last one again once the rest are used. Anything else is a 404.
const pushRequests = [];
window.fetch = (url, options = {}) => {
  if (String(url).startsWith("/api/push/")) {
    const method = options.method || "GET";
    pushRequests.push({ url, method, headers: options.headers || {}, body: options.body === undefined ? null : JSON.parse(options.body) });
    const replies = (scenario.push_replies || {})[method + " " + String(url)];
    let next = Array.isArray(replies) ? (replies.length > 1 ? replies.shift() : replies[0]) : replies;
    if (next === "reject") return Promise.reject(new Error("offline"));
    if (next === undefined || next === null) next = { status: 404, json: { error: "not found" } };
    else if (typeof next.status !== "number") next = { status: 200, json: next };
    return Promise.resolve({ status: next.status, ok: next.status >= 200 && next.status < 300, json: () => Promise.resolve(next.json) });
  }
  if (String(url).startsWith("/auth/")) {
    authRequests.push({ url, method: options.method || "GET", headers: options.headers || {}, body: options.body === undefined ? null : JSON.parse(options.body) });
    // `auth_failures` maps an /auth path to an HTTP status it answers with, to {status, json} for a
    // refusal with a body, to "reject" for no answer at all, or to "hold" for a request still on its way.
    // `auth_sequence` answers /auth/status in turn, one entry per request, before falling back to the rest:
    // "reject", "badjson" (a 200 whose body is not JSON), "hold" (no answer until the request is aborted),
    // "hold_body" (a 200 whose body never arrives until aborted), "body_drops" (a 200 whose connection drops
    // while the body is read), an HTTP status, or the JSON a 200 answers with.
    if (String(url) === "/auth/status" && Array.isArray(scenario.auth_sequence) && scenario.auth_sequence.length > 0) {
      const turn = scenario.auth_sequence.shift();
      if (turn === "reject") return Promise.reject(new Error("offline"));
      const aborted = (reject) => { if (options.signal) options.signal.addEventListener("abort", () => reject(new window.DOMException("aborted", "AbortError"))); };
      if (turn === "hold") return new Promise((resolve, reject) => aborted(reject));
      if (turn === "hold_body") return Promise.resolve({ status: 200, ok: true, json: () => new Promise((resolve, reject) => aborted(reject)) });
      if (turn === "body_drops") return Promise.resolve({ status: 200, ok: true, json: () => Promise.reject(new TypeError("network error")) });
      if (turn === "badjson") return Promise.resolve({ status: 200, ok: true, json: () => Promise.reject(new SyntaxError("bad json")) });
      if (typeof turn === "number") return Promise.resolve({ status: turn, ok: turn >= 200 && turn < 300, json: () => Promise.resolve({}) });
      return Promise.resolve({ status: 200, ok: true, json: () => Promise.resolve(turn) });
    }
    const failure = (scenario.auth_failures || {})[String(url)];
    if (failure === "reject") return Promise.reject(new Error("offline"));
    if (failure === "hold") return new Promise(() => {});
    if (failure !== undefined && typeof failure === "object") return Promise.resolve({ status: failure.status, ok: false, json: () => Promise.resolve(failure.json || {}) });
    if (failure !== undefined) return Promise.resolve({ status: failure, ok: false, json: () => Promise.resolve({}) });
    const reply = String(url) === "/auth/status" ? scenario.auth : (scenario.auth_replies || {})[String(url)];
    const known = reply !== undefined && reply !== null;
    return Promise.resolve({ status: known ? 200 : 404, ok: known, json: () => Promise.resolve(known ? reply : {}) });
  }
  // The /api/storage routes are answered from `storage` in order, apart from `responses`, so a page that
  // reads them never shifts the other replies; with none left they answer 404, as with actions off.
  if (String(url).startsWith("/api/storage/")) {
    storageRequests.push({ url, method: options.method, headers: options.headers, body: options.body === undefined ? null : options.body });
    const next = storageReplies.shift() || { status: 404, json: { error: "not found" } };
    if (next.reject) return Promise.reject(new Error("offline"));
    return Promise.resolve({ status: next.status, ok: next.status >= 200 && next.status < 300, json: () => Promise.resolve(next.json) });
  }
  // The archive read is answered from `archived` in order, apart from `responses`, so a page that reads it
  // never shifts the other replies; with none left it answers 404.
  if (String(url).endsWith("/features/archived")) {
    requests.push({ url, method: options.method, headers: options.headers, body: null, get aborted() { return null; } });
    const next = archivedReplies.shift() || { status: 404, json: { error: "not found" } };
    if (next.reject) return Promise.reject(new Error("offline"));
    return Promise.resolve({ status: next.status, ok: next.status >= 200 && next.status < 300, json: () => Promise.resolve(next.json) });
  }
  // The Todo list and a draft's queue wish are answered from `todo` in order, apart from `responses`, so the
  // Dashboard and a feature's page read them without shifting the other replies; with none left they answer 404.
  if (String(url).startsWith("/api/todo") || String(url).endsWith("/queue-wish")) {
    todoRequests.push({ url, method: options.method || "GET", body: options.body === undefined ? null : options.body });
    const next = todoReplies.shift() || { status: 404, json: { error: "not found" } };
    if (next.reject) return Promise.reject(new Error("offline"));
    const answer = () => ({ status: next.status, ok: next.status >= 200 && next.status < 300, json: () => Promise.resolve(next.json) });
    // {"hold": "fetch"} keeps the answer back until a {"release": "todo:<n>"} step, n counting the Todo requests from 0.
    if (next.hold === "fetch") return new Promise((resolve) => { held["todo:" + (todoRequests.length - 1)] = () => resolve(answer()); });
    return Promise.resolve(answer());
  }
  const signal = options.signal;
  requests.push({ url, method: options.method, headers: options.headers, body: options.body === undefined ? null : options.body, get aborted() { return signal ? signal.aborted : null; } });
  const index = requests.length - 1;
  const next = responses.shift();
  if (!next || (next.reject && next.hold !== "fetch")) {
    return Promise.reject(new Error("offline"));
  }
  // A streamed body: {stream: [text chunks], end: "close" (default) | "hold" | "error"}.
  const body = () => {
    const chunks = [...next.stream];
    const aborted = () => signal && signal.aborted;
    return {
      getReader: () => ({
        read: () => {
          if (aborted()) return Promise.reject(new window.DOMException("aborted", "AbortError"));
          if (chunks.length > 0) return Promise.resolve({ done: false, value: new TextEncoder().encode(chunks.shift()) });
          if (next.end === "error") return Promise.reject(new Error("dropped"));
          if (next.end === "hold") return new Promise((resolve, reject) => { if (signal) signal.addEventListener("abort", () => reject(new window.DOMException("aborted", "AbortError"))); });
          return Promise.resolve({ done: true });
        },
      }),
    };
  };
  const reply = () => ({
    status: next.status,
    ok: next.status >= 200 && next.status < 300,
    body: next.stream ? body() : null,
    json: () => {
      if (next.hold === "json") {
        return new Promise((resolve) => {
          held[index] = () => resolve(next.json);
        });
      }
      if (next.badjson) return Promise.reject(new SyntaxError("bad json"));
      return Promise.resolve(next.json);
    },
  });
  if (next.hold === "fetch") {
    return new Promise((resolve, reject) => {
      held[index] = () => (next.reject ? reject(new Error("offline")) : resolve(reply()));
      if (signal) signal.addEventListener("abort", () => reject(new window.DOMException("aborted", "AbortError")));
    });
  }
  return Promise.resolve(reply());
};

// The page proper: inside the app shell when there is one, so its menu does not count as page content.
const page = () => root.querySelector(".content") || root;

function snapshot() {
  const texts = [];
  const inputs = [];
  const buttons = [];
  const links = [];
  for (const node of page().querySelectorAll("*")) {
    const own = [...node.childNodes].filter((child) => child.nodeType === 3).map((child) => child.data).join("");
    if (own) texts.push(own);
    if (node.tagName === "INPUT") inputs.push({ type: node.type, value: node.value, autocomplete: node.autocomplete });
    if (node.tagName === "BUTTON" && !node.hasAttribute("data-refresh")) buttons.push(node.textContent);
    if (node.tagName === "A") links.push({ href: node.getAttribute("href"), rel: node.getAttribute("rel"), target: node.getAttribute("target"), text: node.textContent, settings: node.hasAttribute("data-settings-link") });
  }
  const switchers = [...root.querySelectorAll("[data-project-switcher]")].map((el) => ({ value: el.getAttribute("data-value"), options: [...root.querySelectorAll("[data-project-option]")].map((o) => o.getAttribute("data-project-option")) }));
  const sidebarLinks = [...root.querySelectorAll(".sidebar nav a")].map((a) => a.getAttribute("href"));
  const kept = (name) => { try { return Object.keys(window[name]).length === 0 ? null : Object.fromEntries(Object.entries(window[name]).map(([k, v]) => [k, v === scenario.token ? "<the token>" : "<something else>"])); } catch (blocked) { return "blocked"; } };
  const checked = [...root.querySelectorAll("[data-last-checked]")].map((el) => el.textContent);
  // A digest of the real session entries, so a test sees any change to a stored value without the value being printed.
  let sessionDigest = "blocked";
  try { sessionDigest = createHash("sha256").update(JSON.stringify(Object.entries(window.sessionStorage).sort())).digest("hex"); } catch (blocked) { /* keep "blocked" */ }
  // Elements text must never create: any of these in the page came from markup in data.
  const injected = page().querySelectorAll("img,script,iframe,object,embed,b,i,u,style,marquee").length;
  // Every <time>: the label is the text of its parent around it, so a test can tell "Last activity" from "Started".
  const times = [...page().querySelectorAll("time")].map((el) => ({ label: [...el.parentNode.childNodes].filter((c) => c.nodeType === 3).map((c) => c.data).join("").trim(), text: el.textContent, title: el.getAttribute("title"), datetime: el.getAttribute("datetime") }));
  const doc = window.document;
  const a11y = { mains: doc.querySelectorAll("main").length, banners: [...doc.querySelectorAll("header")].filter((h) => h.closest("main") === null).length, navs: [...doc.querySelectorAll("nav")].map((n) => n.getAttribute("aria-label")), live: [...doc.querySelectorAll("[aria-live], [role=status], [role=log]")].map((el) => ({ live: el.getAttribute("aria-live"), role: el.getAttribute("role"), text: el.textContent })) };
  return { a11y, logTop: (root.querySelector(".log-lines") || {}).scrollTop === undefined ? null : root.querySelector(".log-lines").scrollTop, attempts: [...root.querySelectorAll(".attempt")].map((el) => ({ title: (el.querySelector(".attempt-title") || {}).textContent, failed: el.hasAttribute("data-failed"), text: el.textContent, events: [...el.querySelectorAll(".event strong")].map((x) => x.textContent), times: [...el.querySelectorAll("time")].map((x) => x.getAttribute("datetime")) })), matches: Object.fromEntries((scenario.selectors || []).map((sel) => [sel, root.querySelectorAll(sel).length])), styles: Object.fromEntries((scenario.styles || []).map((sel) => [sel, root.querySelector(sel) === null ? null : root.querySelector(sel).getAttribute("style")])), classes: [...new Set([...root.querySelectorAll("[class]")].flatMap((el) => [...el.classList]))].sort(), selected: [...root.querySelectorAll("[data-selected]")].map((el) => el.getAttribute("data-selected")), injected, times, passkeyNotes: [...root.querySelectorAll(".passkey-blocker")].map((el) => el.textContent), enrolButtons: [...root.querySelectorAll(".passkey-enrol button")].map((el) => el.textContent), focused: window.document.activeElement ? window.document.activeElement.id : "", focusMatches: Object.fromEntries((scenario.selectors || []).map((sel) => [sel, window.document.activeElement !== null && window.document.activeElement.matches(sel)])), scrolled: [...scrolled], sessionDigest, retries: timeouts.filter((t) => t.active).length, deadlines: deadlines.filter((t) => t.active).length, visibilityListeners: visibilityListeners.size, activeIntervals: intervals.filter((i) => i.active && i.delay !== CLOCK_MS).map((i) => i.delay), checked, sessionKept: kept("sessionStorage"), localKept: kept("localStorage"), localTheme: (() => { try { return window.localStorage.getItem("orq.theme"); } catch (blocked) { return "blocked"; } })(), brandLogos: root.querySelectorAll(".signin .brand svg").length, scrim: root.querySelector(".scrim") !== null, switchers, sidebarLinks, skeletons: root.querySelectorAll(".skeleton").length, refreshButtons: root.querySelectorAll("[data-refresh]").length, theme: window.document.documentElement.dataset.theme || "", toggles: root.querySelectorAll("[data-theme-toggle]").length, cards: root.querySelectorAll(".card").length, shell: root.querySelector("[data-shell]") !== null, texts, inputs, buttons, links, hash: window.location.hash === "" ? "" : window.location.hash, path: window.location.pathname + window.location.search, watched: watchedCount() };
}

// Any error the page raises fails the run, so a crashed render is never mistaken for an empty page.
const pageErrors = [];
window.addEventListener("error", (event) => pageErrors.push(event.error && event.error.stack ? event.error.stack : event.message));

// React and jsdom schedule work on timers, so wait a little for it to finish.
const settle = async () => {
  for (let i = 0; i < 10; i++) await new Promise((resolve) => setTimeout(resolve, 5));
};

const all = (tag) => [...page().querySelectorAll(tag)];

await (async () => {
  // A refresh keeps what the tab stored; storage that throws is what a locked-down browser does.
  if (scenario.storage_blocked) {
    for (const name of ["sessionStorage", "localStorage"]) Object.defineProperty(window, name, { get() { throw new Error("blocked"); } });
  } else {
    for (const [key, value] of Object.entries(scenario.session || {})) window.sessionStorage.setItem(key, value);
    for (const [key, value] of Object.entries(scenario.local || {})) window.localStorage.setItem(key, value);
  }
  // There is no layout: a scroller is a <pre> ten pixels a child line high and `client` pixels tall,
  // and its scrollTop is kept between 0 and the largest offset, as a browser does.
  if (scenario.scroller) {
    const tops = new WeakMap();
    const most = (el) => Math.max(0, el.children.length * 10 - scenario.scroller.client);
    Object.defineProperties(window.HTMLPreElement.prototype, {
      scrollHeight: { get() { return this.children.length * 10; }, configurable: true },
      clientHeight: { get() { return scenario.scroller.client; }, configurable: true },
      scrollTop: { get() { return Math.min(tops.get(this) || 0, most(this)); }, set(value) { tops.set(this, Math.max(0, Math.min(value, most(this)))); }, configurable: true },
    });
    // Content that shrank under a stored offset: the browser moves the offset and fires a scroll event.
    new window.MutationObserver(() => {
      for (const el of window.document.querySelectorAll("pre")) {
        if ((tops.get(el) || 0) > most(el)) {
          tops.set(el, most(el));
          el.dispatchEvent(new window.Event("scroll"));
        }
      }
    }).observe(window.document, { childList: true, subtree: true });
  }
  compile(bundlePath).runInContext(dom.getInternalVMContext());
  await settle();
  const frames = [{ step: "start", settled: snapshot() }];
  for (const step of scenario.steps) {
    let fieldAfter = null;
    if (step.submit !== undefined) {
      const field = all("input")[0];
      field.value = step.submit;
      all("button")[0].click();
      fieldAfter = field.value;
    } else if (step.clock !== undefined) {
      skew += step.clock;
    } else if (step.tick !== undefined) {
      // The interval of that length fires once.
      for (const interval of intervals.filter((i) => i.active && i.delay === step.tick)) interval.run();
    } else if (step.scrollto !== undefined) {
      const el = root.querySelector(step.scrollto);
      el.scrollTop = step.top;
      el.dispatchEvent(new window.Event("scroll"));
    } else if (step.rects !== undefined) {
      // The boxes move (the page scrolled or the window changed size, to `viewport` when given), then that event reaches `on` (the window when absent).
      scenario.rects = step.rects;
      if (step.viewport) resize(step.viewport);
      const target = step.on ? root.querySelector(step.on) : window;
      target.dispatchEvent(new window.Event(step.event));
    } else if (step.phone !== undefined) {
      phoneNow = step.phone === true;
      for (const listener of [...phoneListeners]) listener(new window.Event("change"));
    } else if (step.resize !== undefined) {
      scenario.rects = step.resize;
      for (const watcher of [...watchers]) watcher.run([...watcher.watched].map((target) => ({ target })), watcher);
    } else if (step.fire !== undefined) {
      for (const timer of timeouts.filter((t) => t.active)) { timer.active = false; timer.run(); }
    } else if (step.visibility !== undefined) {
      visibility = step.visibility;
      window.document.dispatchEvent(new window.Event("visibilitychange"));
    } else if (step.release !== undefined) {
      held[step.release]();
    } else if (step.go !== undefined) {
      // What Back and Forward do: the address changes and the page is told.
      window.history.pushState(null, "", step.go);
      window.dispatchEvent(new window.PopStateEvent("popstate"));
    } else if (step.nav_modified !== undefined) {
      root.querySelector(step.nav_modified).dispatchEvent(new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0, ctrlKey: true }));
    } else if (step.nav !== undefined) {
      // A click on a link anywhere in the page, shell included.
      root.querySelector(step.nav).dispatchEvent(new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0 }));
    } else if (step.set !== undefined) {
      // Types into a field or picks an option, the way React sees a real change.
      const el = root.querySelector(step.set);
      const proto = el.tagName === "SELECT" ? window.HTMLSelectElement.prototype : el.tagName === "TEXTAREA" ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, step.value);
      el.dispatchEvent(new window.Event(el.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
    } else if (step.swipe !== undefined) {
      // A finger moved sideways across an element by dx pixels: one touchstart, one touchend.
      const el = root.querySelector(step.swipe);
      const touch = (type, x) => {
        const event = new window.Event(type, { bubbles: true, cancelable: true });
        const points = [{ clientX: x, clientY: 300 }];
        Object.defineProperty(event, "touches", { value: type === "touchend" ? [] : points });
        Object.defineProperty(event, "changedTouches", { value: points });
        el.dispatchEvent(event);
      };
      touch("touchstart", 200);
      touch("touchend", 200 + step.dx);
    } else if (step.press !== undefined) {
      // A finger held on an element for ms (moved dy pixels down first when given), then lifted: touchstart,
      // touchmove, a wait, touchend and, when the finger did not move, the click a browser sends after it.
      const el = root.querySelector(step.press);
      const touch = (type, y) => {
        const event = new window.Event(type, { bubbles: true, cancelable: true });
        const points = [{ clientX: 200, clientY: y }];
        Object.defineProperty(event, "touches", { value: type === "touchend" ? [] : points });
        Object.defineProperty(event, "changedTouches", { value: points });
        el.dispatchEvent(event);
      };
      touch("touchstart", 300);
      if (step.dy) touch("touchmove", 300 + step.dy);
      await new Promise((resolve) => setTimeout(resolve, step.ms));
      touch("touchend", 300 + (step.dy || 0));
      if (!step.dy) el.dispatchEvent(new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0 }));
    } else if (step.select !== undefined) {
      root.querySelector(`[data-project-option="${step.select}"]`).click();
    } else if (step.keydown !== undefined) {
      // A key pressed on an element (or wherever focus is): one bubbling keydown, as a browser sends it.
      const el = step.on ? root.querySelector(step.on) : (window.document.activeElement || window.document.body);
      el.dispatchEvent(new window.KeyboardEvent("keydown", { key: step.keydown, shiftKey: step.shift === true, bubbles: true, cancelable: true }));
    } else if (step.focus !== undefined) {
      window.document.querySelector(step.focus).focus();
    } else if (step.remove !== undefined) {
      window.document.querySelector(step.remove).remove();
    } else if (step.expire !== undefined) {
      // The status deadline passes.
      for (const timer of deadlines.filter((t) => t.active)) { timer.active = false; timer.run(); }
    } else if (step.online) {
      // The device got its connection back.
      window.dispatchEvent(new window.Event("online"));
    } else if (step.update_found) {
      // The release `waiting: "later"` held back installs now, while the page is open.
      for (const found of worker.found) found();
    } else if (step.back) {
      window.history.back();
    } else {
      all(step.click).filter((el) => !el.hasAttribute("data-refresh"))[step.index || 0].click();
    }
    const sync = snapshot();
    await settle();
    frames.push({ step: JSON.stringify(step), fieldAfter, sync, settled: snapshot() });
  }
  // Blobs are read while the window is still open; a closed window never finishes a read.
  const saved = [];
  for (const d of downloads) saved.push({ name: d.name, type: d.entry ? d.entry.blob.type : null, text: d.entry ? await readBlob(d.entry.blob) : null, revoked: d.entry ? d.entry.revoked : null });
  window.close();
  if (pageErrors.length > 0) {
    throw new Error("the page raised " + pageErrors.length + " error(s):\n" + pageErrors.join("\n"));
  }
  io.out(JSON.stringify({ requests, authRequests, storageRequests, todoRequests, pushRequests, pushed, frames, downloads: saved, worker }));
})();
}

// One scenario, ended as a one-shot run ends it: the exit status, 0 or 1, with what went wrong on io.err.
async function runScenario(bundlePath, scenarioText, io) {
  try {
    await play(bundlePath, scenarioText, io);
    return 0;
  } catch (error) {
    io.err(String(error && error.stack ? error.stack : error));
    return 1;
  }
}

// A server's worker thread: runs each scenario it is sent and answers {status, stdout, stderr}. The server sends it
// one at a time.
function work() {
  parentPort.on("message", async ({ bundle, scenario }) => {
    const out = [];
    const err = [];
    const status = await runScenario(bundle, scenario, { out: (text) => out.push(text), err: (text) => err.push(text) });
    // A rejection the page left unhandled surfaces before the answer and fails the scenario, as it ends a one-shot run.
    await new Promise((resolve) => setImmediate(resolve));
    parentPort.postMessage({ status, stdout: out.join(""), stderr: err.join("") });
  });
}

// How long a server waits for its next scenario before it stops; the next test that needs one starts another.
const IDLE_MS = 30000;
// A number from the environment, for the server's own tests; the default otherwise.
const setting = (name, fallback) => {
  const value = Number.parseInt(process.env[name] || "", 10);
  return Number.isFinite(value) && value > 0 ? value : fallback;
};
// A scenario still running this long after a worker took it fails, and its worker is replaced. A test is stopped
// after 180 s anyway.
const SCENARIO_LIMIT_MS = setting("ORQ_WEB_HARNESS_SCENARIO_LIMIT_MS", 150000);
// A worker is replaced after this many scenarios, so whatever closed windows leave behind does not pile up.
const RECYCLE_AFTER = 200;

// The server: takes one scenario per connection on <dir>/server.sock. A request is {bundle, scenario} (the scenario
// as its JSON text) on one line. Scenarios wait in turn for a free worker; the server answers "accepted\n" when a
// worker takes one, so the scenario's time starts then, and then the scenario's {status, stdout, stderr} as one line.
// A client that gets no "accepted" knows the scenario never ran, as when it reached a server that was stopping, and
// may send it again.
function serve(dir) {
  const socketPath = join(dir, "server.sock");
  const size = setting("ORQ_WEB_HARNESS_WORKERS", Math.max(1, Math.min(availableParallelism(), 8)));
  const slots = new Set();
  const waiting = [];
  let connections = 0;
  let idle = null;
  let stopping = false;

  const answer = (slot, result) => {
    const job = slot.job;
    if (!job) return;
    slot.job = null;
    clearTimeout(job.timer);
    job.reply(result);
  };
  // A worker that failed a scenario may still have its window running, so it is not given another.
  const retire = (slot) => {
    if (slot.retired) return;
    slot.retired = true;
    slot.worker.terminate();
  };
  const next = () => {
    for (const slot of slots) {
      if (waiting.length === 0) return;
      if (slot.job || slot.retired) continue;
      const job = waiting.shift();
      slot.job = job;
      job.accept();
      job.timer = setTimeout(() => {
        answer(slot, { status: 1, stdout: "", stderr: `the web harness: the scenario did not finish within ${SCENARIO_LIMIT_MS / 1000} s` });
        retire(slot);
      }, SCENARIO_LIMIT_MS);
      slot.worker.postMessage({ bundle: job.bundle, scenario: job.scenario });
    }
  };
  const start = () => {
    const slot = { worker: new Worker(fileURLToPath(import.meta.url), { workerData: { role: "worker" } }), job: null, runs: 0, retired: false };
    slot.worker.on("message", (result) => {
      answer(slot, result);
      slot.runs += 1;
      if (result.status !== 0 || slot.runs >= RECYCLE_AFTER) retire(slot);
      next();
    });
    // What a one-shot run prints when the page's error escapes it: the error, and status 1.
    slot.worker.on("error", (error) => answer(slot, { status: 1, stdout: "", stderr: String(error && error.stack ? error.stack : error) }));
    slot.worker.on("exit", (code) => {
      answer(slot, { status: 1, stdout: "", stderr: `the web harness: its worker stopped (exit code ${code}) before the scenario finished` });
      slots.delete(slot);
      if (!stopping) start();
      next();
    });
    slots.add(slot);
  };

  const rest = () => {
    clearTimeout(idle);
    idle = setTimeout(stop, IDLE_MS);
  };
  const stop = () => {
    if (connections > 0) return;
    stopping = true;
    // The socket goes first, so a test that comes now starts a new server instead of reaching this one.
    try { unlinkSync(socketPath); } catch { /* already gone */ }
    server.close();
    process.exit(0);
  };

  const server = createServer((socket) => {
    connections += 1;
    clearTimeout(idle);
    let text = "";
    let job = null;
    socket.setEncoding("utf8");
    socket.on("data", (chunk) => {
      if (job) return;
      text += chunk;
      const end = text.indexOf("\n");
      if (end < 0) return;
      let request = null;
      try { request = JSON.parse(text.slice(0, end)); } catch { /* answered below */ }
      if (!request || typeof request.bundle !== "string" || typeof request.scenario !== "string") {
        socket.end();
        return;
      }
      job = {
        bundle: request.bundle,
        scenario: request.scenario,
        accept: () => socket.write("accepted\n"),
        reply: (result) => socket.end(JSON.stringify(result) + "\n"),
      };
      waiting.push(job);
      next();
    });
    socket.on("error", () => { /* the test went away; its scenario's answer has nowhere to go */ });
    // A test that went away while its scenario waited for a worker takes the scenario out of the queue.
    socket.on("close", () => {
      const queued = job ? waiting.indexOf(job) : -1;
      if (queued >= 0) waiting.splice(queued, 1);
      connections -= 1;
      if (connections === 0) rest();
    });
  });
  server.on("error", (error) => {
    process.stderr.write(`the web harness server cannot listen on ${socketPath}: ${error && error.stack ? error.stack : error}\n`);
    process.exit(1);
  });
  for (let i = 0; i < size; i += 1) start();
  server.listen(socketPath, rest);
}

if (!isMainThread) {
  if (workerData && workerData.role === "worker") work();
} else if (process.argv[2] === "--serve") {
  serve(process.argv[3]);
} else {
  const [, , bundlePath, scenarioText] = process.argv;
  const status = await runScenario(bundlePath, scenarioText, { out: (text) => process.stdout.write(text), err: (text) => process.stderr.write(text) });
  if (status !== 0) process.exit(1);
}
