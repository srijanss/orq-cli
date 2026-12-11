// The place lives in the address path and query, so reload, Back and Forward restore it.
// Moving forward adds a history entry; the page is told through one event, Back and Forward
// through popstate.
const NAVIGATED = "orq:navigate";

// Every address the page draws, kept beside the router that draws them (`SignedIn` and `ProjectPage` in
// main.jsx); {name} stands for one segment. An address not listed here shows "Page not found", so a new page
// must be added here, and a test then checks that the server answers it with the page.
const PAGE_PATHS = [
  "/",
  "/dashboard",
  "/todos",
  "/features",
  "/orchestrations",
  "/queue",
  "/stats",
  "/reviews",
  "/reviews/{run}",
  "/settings",
  "/settings/audit",
  "/projects",
  "/projects/{project}",
  "/projects/{project}/archived",
  "/projects/{project}/features",
  "/projects/{project}/features/{name}",
  "/projects/{project}/orchestrations",
  "/projects/{project}/orchestrations/{run}",
  "/projects/{project}/orchestrations/{run}/after/{cursor}",
  "/projects/{project}/orchestrations/{run}/logs",
  "/projects/{project}/orchestrations/{run}/logs/{file}",
  "/projects/{project}/orchestrations/{run}/logs/{file}/after/{line}",
  "/projects/{project}/orchestrations/{run}/logs/{file}/after/{line}/line/{mark}",
  "/projects/{project}/queue",
  "/projects/{project}/reviews",
  "/projects/{project}/reviews/{run}",
  "/projects/{project}/settings",
  "/projects/{project}/stats",
];

// Whether `path` has the shape of one of the PAGE_PATHS.
export function isPagePath(path) {
  const parts = path.split("/");
  return PAGE_PATHS.some((pattern) => {
    const wanted = pattern.split("/");
    return wanted.length === parts.length && wanted.every((part, at) => (part.startsWith("{") ? parts[at] !== "" : part === parts[at]));
  });
}

export function currentLocation() {
  return window.location.pathname + window.location.search;
}

export function currentPath() {
  return window.location.pathname;
}

export function subscribeToLocation(notify) {
  const moved = (event) => {
    if (event.type === "popstate") arrivedAt = null;
    openAtDashboard();
    notify();
  };
  window.addEventListener("popstate", moved);
  window.addEventListener(NAVIGATED, moved);
  return () => {
    window.removeEventListener("popstate", moved);
    window.removeEventListener(NAVIGATED, moved);
  };
}

// True from a move to another page until that page is drawn. Back and Forward never set it, and neither does a
// change of the query alone, which stays on the page.
let arriving = false;
// The heading the last page opened gave the focus to; null after Back or Forward.
let arrivedAt = null;

export function navigate(target) {
  const from = currentPath();
  if (currentLocation() !== target) window.history.pushState(null, "", target);
  if (currentPath() !== from) arriving = true;
  window.dispatchEvent(new Event(NAVIGATED));
}

function arriveAt(heading) {
  arrivedAt = heading;
  if (heading !== null) heading.focus({ preventScroll: true });
}

// A page just opened starts as one the browser loads does: at its top, with the focus on its title (a page that
// is not found has only its card's heading), so the keyboard and a screen reader continue there and not from a
// button that is gone. Called once the page is drawn; after Back or Forward it does nothing, as the browser
// restores those.
export function startArrivedPage() {
  if (!arriving) return;
  arriving = false;
  window.scrollTo(0, 0);
  arriveAt(document.querySelector("main h1, main .not-found h2"));
}

// The page just opened turned out not to exist, and its title went with the focus: `heading`, shown in its
// place, takes it. A focus that is anywhere else by then stays there.
export function replaceArrivedPage(heading) {
  if (arrivedAt !== null && !arrivedAt.isConnected && document.activeElement === document.body) arriveAt(heading);
}

// A plain left click is ours to handle; a modified one belongs to the browser (new tab, window...).
export function isPlainLeftClick(event) {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey && !event.defaultPrevented;
}

// Addresses shared before the place moved into the path look like /#/reviews/<id>. Rewrite a
// recognised one to its path in place (no new history entry) so the old link still opens.
export function migrateLegacyHash() {
  const match = /^#(\/(?:dashboard|settings|projects(?:\/[^/]+){0,2}|reviews\/[^/]+))$/.exec(window.location.hash);
  if (match && window.location.pathname === "/") window.history.replaceState(null, "", match[1] + window.location.search);
}

// The bare address and /projects, which has no page of its own, open the dashboard, where the projects are; the
// rewrite adds no history entry.
export function openAtDashboard() {
  if (["/", "/projects"].includes(window.location.pathname)) window.history.replaceState(null, "", "/dashboard" + window.location.search);
}
