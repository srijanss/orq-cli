// Every request the page sends that changes something (a POST, PUT, PATCH or DELETE) leaves from this module, and
// only to a route declared in ROUTES: a request to any other route is refused here (it throws) before anything is
// sent. ROUTES is the server's own list of routes that change something, no more and no fewer
// (tests/web_no_mutation_guard.rs holds the two together), so a new web action adds its route here.
import { authStatus, confirmWithPasskey, stepUpWithPasskey } from "./passkey.js";

// The routes that change something, under their method. {name} stands for one path segment, {name...} for one or
// more; a query is not part of the route.
export const ROUTES = {
  post: [
    // A feature: start a run, promote, set its kind, drop its queue wish, draft it with orq, add or save it, archive.
    "/api/projects/{project}/features/{feature}/runs",
    "/api/projects/{project}/features/{feature}/promote",
    "/api/projects/{project}/features/{feature}/kind",
    "/api/projects/{project}/features/{feature}/queue-wish",
    "/api/projects/{project}/features/{feature}/draft-with-claude",
    "/api/projects/{project}/features",
    "/api/projects/{project}/features/{feature}",
    "/api/projects/{project}/features/archive",
    // A run.
    "/api/projects/{project}/runs/{run}/pause",
    "/api/projects/{project}/runs/{run}/resume",
    "/api/projects/{project}/runs/{run}/review-again",
    "/api/projects/{project}/runs/{run}/stop",
    "/api/projects/{project}/runs/{run}/accept",
    "/api/projects/{project}/runs/{run}/push-ci",
    "/api/projects/{project}/runs/{run}/merge-set-aside",
    "/api/projects/{project}/runs/{run}/merge-anyway",
    "/api/projects/{project}/runs/{run}/send-back",
    "/api/projects/{project}/runs/{run}/build-report",
    "/api/projects/{project}/runs/{run}/discard",
    "/api/projects/{project}/runs/{run}/cleanup",
    "/api/projects/{project}/runs/{run}/model",
    "/api/projects/{project}/runs/{run}/design-issues",
    "/api/projects/{project}/runs/{run}/plan-replace",
    "/api/projects/{project}/runs/{run}/plan-discard",
    // A review.
    "/api/reviews/{run}/resolve",
    "/api/reviews/{run}/dismiss",
    "/api/reviews/{run}/reopen",
    "/api/projects/{project}/reviews/{run}/resolve",
    "/api/projects/{project}/reviews/{run}/dismiss",
    "/api/projects/{project}/reviews/{run}/reopen",
    // A project: its settings, its queue, its target's pull and push, a design package.
    "/api/projects/{project}/settings",
    "/api/projects/{project}/queue",
    "/api/projects/{project}/queue/remove",
    "/api/projects/{project}/queue/reorder",
    "/api/projects/{project}/queue/pause",
    "/api/projects/{project}/queue/resume",
    "/api/projects/{project}/pull",
    "/api/projects/{project}/push-target",
    "/api/projects/{project}/design-packages",
    // Ask orq's chats.
    "/api/projects/{project}/chats",
    "/api/projects/{project}/chats/{chat}/messages",
    "/api/projects/{project}/chats/{chat}/stop",
    "/api/projects/{project}/chats/{chat}/tools/{tool}",
    "/api/projects/{project}/chats/{chat}/actions/{tool}",
    "/api/projects/{project}/chats/{chat}/chips/{chip}/tap",
    "/api/projects/{project}/chats/{chat}/proposals/{proposal}/confirm",
    "/api/projects/{project}/chats/{chat}/proposals/{proposal}/dismiss",
    // The Todo list.
    "/api/todo",
    "/api/todo/{item}",
    "/api/todo/{item}/delete",
    "/api/todo/{item}/move",
    "/api/todo/{item}/draft-with-claude",
    // Storage, settings and the server.
    "/api/storage/worktrees/delete-merged",
    "/api/storage/worktrees/{project}/{branch...}/delete",
    "/api/settings/storage/prune",
    "/api/settings/remote-actions",
    "/api/settings/sessions",
    "/api/settings/agents",
    "/api/server/restart",
    "/api/server/restart/cancel",
    // Web push.
    "/api/push/subscriptions",
    "/api/push/subscriptions/{id}/test",
    // Passkeys and sign-in.
    "/auth/register/begin",
    "/auth/register/finish",
    "/auth/login/begin",
    "/auth/login/finish",
    "/auth/confirm/begin",
    "/auth/step-up",
    "/auth/logout",
    "/auth/token/rotate",
    "/auth/sessions/end-all",
    "/auth/sessions/{id}/revoke",
    "/auth/passkeys/{id}/label",
    "/auth/passkeys/{id}/remove",
  ],
  put: [
    "/api/push/kinds",
    "/api/push/mutes/{id}",
  ],
  delete: [
    "/api/projects/{project}/chats/{chat}",
    "/api/push/subscriptions/{id}",
    "/api/push/mutes/{id}",
  ],
};

// Whether `part` can stand for a name: not empty, and not "." or "..", which the browser would resolve to
// another route before sending.
function named(part) {
  return part !== "" && part !== "." && part !== "..";
}

// Whether the path's segments fit the route's, from the first.
function fits(route, parts) {
  if (route.length === 0) return parts.length === 0;
  const [head, ...rest] = route;
  if (head.startsWith("{") && head.endsWith("...}")) {
    for (let taken = 1; taken <= parts.length - rest.length; taken += 1) {
      if (!named(parts[taken - 1])) return false;
      if (fits(rest, parts.slice(taken))) return true;
    }
    return false;
  }
  if (parts.length === 0) return false;
  if (head.startsWith("{")) return named(parts[0]) && fits(rest, parts.slice(1));
  return head === parts[0] && fits(rest, parts.slice(1));
}

// Whether `path` is already in the form the browser sends: a path on this origin that resolving leaves as it is.
// A dot segment (encoded or not), a backslash, a fragment or another origin would send a route other than the one
// read here, so such a path is never taken as declared.
function canonical(path) {
  if (typeof path !== "string" || !path.startsWith("/") || path.startsWith("//") || /[\\#]/.test(path)) return false;
  const pathname = path.split("?")[0];
  if (/%2e/i.test(pathname)) return false;
  try {
    return new URL(path, "http://orq.invalid").pathname === pathname;
  } catch (unparsable) {
    return false;
  }
}

// Whether ROUTES declares `path` (its query aside) under `method`, in any case.
export function declared(method, path) {
  const name = String(method).toLowerCase();
  if (!Object.prototype.hasOwnProperty.call(ROUTES, name) || !canonical(path)) return false;
  const parts = path.split("?")[0].split("/");
  return ROUTES[name].some((route) => fits(route.split("/"), parts));
}

// Refuses (throws) a request that changes something at a route ROUTES does not declare.
export function checkRoute(method, path) {
  if (!declared(method, path)) throw new Error("refused: " + String(method).toUpperCase() + " " + path + " is not a route the page may change");
}

// A passkey session is the cookie alone, so it sends no header; the token path sends the token.
export const SESSION = Symbol("passkey session");

// A refused sign-in (401) is handled here, once, whatever page sent the request: the app shell says what it does
// (back to the token entry), and is told which sign-in was refused, so a late answer for an older one is ignored.
let signedOut = () => {};

export function whenSignedOut(handler) {
  signedOut = handler;
}

// `response`, after a 401 has signed `token` out.
function checked(response, token) {
  if (response.status === 401) signedOut(token);
  return response;
}

// The one read: a GET of a same-origin path, the token in a header (a passkey session is the cookie alone).
export async function get(path, token, signal) {
  const headers = token === SESSION ? {} : { Authorization: "Bearer " + token };
  return checked(await fetch(path, { method: "GET", headers, cache: "no-store", referrerPolicy: "no-referrer", signal }), token);
}

// The passkey's answer for a change that carries one (confirmWithPasskey's): a 401 to its challenge signs out.
export async function passkeyAnswer(purpose, token) {
  const assertion = await confirmWithPasskey(purpose);
  if (assertion !== null && assertion.status === 401) signedOut(token);
  return assertion;
}

// The reply's JSON, or null when it has none.
export async function jsonOrNull(response) {
  try {
    return await response.json();
  } catch (unreadable) {
    return null;
  }
}

// The one request that changes something with a JSON body: to a declared route, with the headers it is given.
export async function sendJson(method, path, headers, body) {
  checkRoute(method, path);
  return fetch(path, { method: method, headers, body: JSON.stringify(body === undefined ? {} : body), cache: "no-store", referrerPolicy: "no-referrer" });
}

export const API_SERVER_RESTART = "/api/server/restart";

// A GitHub project's push of its target's commits.
export function pushTargetPath(projectId) {
  return "/api/projects/" + encodeURIComponent(projectId) + "/push-target";
}

// The things the page can ask the server to do. Each is a button that asks first, naming
// what it will touch; nothing is sent until it is confirmed. The answer is the server's reason when it
// refuses, and a refused sign-in goes back to the token screen.
export function controlPath(control, tail) {
  return "/api/projects/" + encodeURIComponent(control.projectId) + "/" + tail;
}

// A run's own route `tail` in the control's project.
export function runPath(control, runId, tail) {
  return controlPath(control, "runs/" + encodeURIComponent(runId) + "/" + tail);
}

// A confirmed action. `answered` marks one that carries its own passkey answer: a 401 then refuses that answer,
// not the sign-in, so it does not sign out.
export async function actionRequest(path, token, body, answered = false) {
  return sendAction("POST", path, token, body, answered);
}

// Ask orq's chat delete, sent like an action.
export async function deleteRequest(path, token, body) {
  return sendAction("DELETE", path, token, body);
}

// A risky action from a passkey session needs a recent step-up: when the server answers step_up_required,
// the page asks for the passkey and sends the action once more. A step-up that did not happen answers 403
// with its reason, so the caller shows it and does not take it for a signed-out session. Any other 401 signs out.
async function sendAction(method, path, token, body, answered = false) {
  const settle = (response) => (answered ? response : checked(response, token));
  const response = await sendActionOnce(method, path, token, body);
  if (token !== SESSION || response.status !== 401) return settle(response);
  const data = await jsonOrNull(response);
  // The body is read here, so the caller gets a reply that answers json() with it (or fails as it did).
  const replied = (status, json) => ({ status, ok: false, json: () => (json === null ? Promise.reject(new SyntaxError("no JSON body")) : Promise.resolve(json)) });
  if (data === null || typeof data !== "object" || data.error !== "step_up_required") return settle(replied(401, data));
  const refused = await stepUpWithPasskey();
  if (refused !== null) return replied(403, { error: refused });
  return settle(await sendActionOnce(method, path, token, body));
}

async function sendActionOnce(method, path, token, body) {
  const headers = { "Content-Type": "application/json" };
  if (token === SESSION) {
    // Only a passkey session carries a CSRF token; a bearer token goes straight out.
    const status = await authStatus();
    if (status !== null && typeof status.csrf === "string") headers["X-CSRF-Token"] = status.csrf;
  } else {
    headers.Authorization = "Bearer " + token;
  }
  return sendJson(method, path, headers, body);
}

// Posts body to path; null when it went through, otherwise what to say. A refused sign-in signs out (undefined).
export async function todoSend(path, token, body, fallback) {
  try {
    const response = await actionRequest(path, token, body);
    if (response.status === 401) return undefined;
    const reply = await jsonOrNull(response);
    if (response.ok) return null;
    if (response.status === 403) return "Not allowed.";
    return reply !== null && typeof reply.error === "string" ? reply.error : fallback;
  } catch (unreachable) {
    return "The server could not be reached.";
  }
}

// Posts a Blob (a design package zip) as the body, signed in as an action is, and tells onProgress the part sent
// (0 to 1) as it goes; XMLHttpRequest, because fetch cannot report an upload's progress. The answer is
// {status, ok, body} with the reply's JSON (null when it has none); no answer at all rejects. A passkey session's
// step-up is asked for and the upload sent once more, as sendAction does.
export async function uploadRequest(path, token, blob, onProgress) {
  checkRoute("post", path);
  const once = async () => {
    const headers = { "Content-Type": "application/zip" };
    if (token === SESSION) {
      const status = await authStatus();
      if (status !== null && typeof status.csrf === "string") headers["X-CSRF-Token"] = status.csrf;
    } else {
      headers.Authorization = "Bearer " + token;
    }
    return new Promise((resolve, reject) => {
      const request = new XMLHttpRequest();
      request.open("POST", path);
      for (const [name, value] of Object.entries(headers)) request.setRequestHeader(name, value);
      request.upload.addEventListener("progress", (event) => {
        if (event.lengthComputable && event.total > 0) onProgress(event.loaded / event.total);
      });
      request.addEventListener("load", () => {
        let body = null;
        try {
          body = JSON.parse(request.responseText);
        } catch (unreadable) {
          body = null;
        }
        resolve({ status: request.status, ok: request.status >= 200 && request.status < 300, body });
      });
      request.addEventListener("error", () => reject(new Error("offline")));
      request.addEventListener("abort", () => reject(new Error("aborted")));
      request.send(blob);
    });
  };
  const first = await once();
  if (token !== SESSION || first.status !== 401) return checked(first, token);
  if (first.body === null || typeof first.body !== "object" || first.body.error !== "step_up_required") return checked(first, token);
  const refused = await stepUpWithPasskey();
  if (refused !== null) return { status: 403, ok: false, body: { error: refused } };
  return checked(await once(), token);
}

// Web push. Every /api/push route needs a passkey session (or the token where it stands in for one); a
// change carries the session's CSRF token and goes only to a declared route. Resolves { status, ok, data } with
// the reply's JSON (or null). Its 401 does not sign out: it says this sign-in cannot use notifications here.
export async function pushRequest(token, method, tail, body) {
  if (method !== "GET") checkRoute(method, "/api/push/" + tail);
  const headers = token === SESSION ? {} : { Authorization: "Bearer " + token };
  if (method !== "GET" && token === SESSION) {
    const status = await authStatus();
    if (status !== null && typeof status.csrf === "string") headers["X-CSRF-Token"] = status.csrf;
  }
  const options = { method, headers, cache: "no-store", referrerPolicy: "no-referrer" };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(body);
  }
  const response = await fetch("/api/push/" + tail, options);
  return { status: response.status, ok: response.ok, data: await jsonOrNull(response) };
}

// A part of a Blob, read as a Response through an object URL: a load the page waits on like any other (a headless
// browser's virtual time runs ahead of a bare Blob read). It never leaves the browser.
export async function blobPart(blob, from, to) {
  const url = URL.createObjectURL(blob.slice(from, to));
  try {
    const response = await fetch(url);
    return new Response(await response.arrayBuffer());
  } finally {
    URL.revokeObjectURL(url);
  }
}
