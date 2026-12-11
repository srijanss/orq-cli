import { isPagePath } from "../router.js";

// The tab's title with no page open, as on the sign-in page; index.html starts with the same one.
export const APP_TITLE = "Orq";

const NOT_FOUND = "Page not found";
const PAGES = { dashboard: "Dashboard", todos: "Todos", features: "Features", orchestrations: "Orchestrations", queue: "Queue", reviews: "Reviews", stats: "Stats", archived: "Archived", settings: "Settings" };
// The sections with a page for one of their items, which the title then names.
const ITEMS = { features: "Feature", orchestrations: "Run", reviews: "Review" };

function pageName(path) {
  if (path === null || !isPagePath(path)) return NOT_FOUND;
  const parts = path.split("/");
  const inProject = parts[1] === "projects";
  // A project's bare address opens its Features.
  const [section = "features", item] = parts.slice(inProject ? 3 : 1);
  if (section === "settings" && inProject) return "Project settings";
  if (section === "settings" && item === "audit") return "Audit";
  if (item === undefined) return PAGES[section] ?? NOT_FOUND;
  try {
    return ITEMS[section] + " " + decodeURIComponent(item);
  } catch (malformed) {
    return NOT_FOUND;
  }
}

// What the tab, the history entry and the phone's app card read for the page at `path`: "Run run-1842 · alpha ·
// Orq". `project` is the project's name, or null outside one; a null `path` is a page that does not exist.
export function tabTitle(path, project) {
  return [pageName(path), project, APP_TITLE].filter((part) => part !== null).join(" · ");
}
