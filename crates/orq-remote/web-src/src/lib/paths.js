export const API_SETTINGS = "/api/settings";
export const API_PROJECTS = "/api/projects";
export const API_TODO = "/api/todo";
// The reviews list's ?status= value for the reviews still waiting for a person.
export const WAITING = "waiting";
// The same plain identifiers the server accepts, checked before one is put in a
// path or an address.
export const RUN_ID = /^[A-Za-z0-9_-]{1,128}$/;

// A provider link is offered only when it is a plain https address without
// credentials.
export function safeHttpsLink(value) {
  if (typeof value !== "string" || !value.startsWith("https://")) {
    return null;
  }
  try {
    const url = new URL(value);
    return url.protocol === "https:" && url.username === "" && url.password === "" && url.hostname !== "" ? url.href : null;
  } catch (invalid) {
    return null;
  }
}

export function featureHref(projectId, name) {
  return "/projects/" + encodeURIComponent(projectId) + "/features/" + encodeURIComponent(name);
}

export function runHref(projectId, runId) {
  return "/projects/" + encodeURIComponent(projectId) + "/orchestrations/" + encodeURIComponent(runId);
}
