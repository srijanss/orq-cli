import { RUN_ID } from "./paths.js";

export function isCount(value) {
  return value === null || (Number.isInteger(value) && value >= 0);
}

function isProject(project) {
  const limit = project && project.max_active_runs;
  const blocked = project && project.start_blocked;
  return project !== null && typeof project === "object" && typeof project.id === "string" && RUN_ID.test(project.id) && typeof project.name === "string" && typeof project.available === "boolean" && ["features", "active_runs", "reviews_waiting", "failed_runs"].every((key) => isCount(project[key]))
    && (limit === undefined || limit === null || (Number.isInteger(limit) && limit > 0)) && (blocked === undefined || blocked === null || typeof blocked === "string");
}

// Why the project's settings refuse a run start now (its run limit or disk floor), or null when a start may go.
export function startBlockedOf(project) {
  return project && typeof project.start_blocked === "string" && project.start_blocked !== "" ? project.start_blocked : null;
}

export function parseProjects(data) {
  return data && Array.isArray(data.projects) && data.projects.every(isProject) ? data.projects : null;
}

// A project's name is its path from the scan root ("group/alpha"); the web shows only its folder.
export function projectLabel(project) {
  const name = typeof project.name === "string" ? project.name : "";
  return name.split("/").filter((part) => part !== "").pop() || project.id;
}
