// The model profiles a launch picker offers.
import { controlPath, get, jsonOrNull } from "../api.js";

// Reads the profiles the launch picker offers: {reply} with at least one profile, or with none when
// `startsRuns` and the server offers Project default, {signedOut} on a refused sign-in, or the reason to
// show: none defined, not allowed, the server's error, or unreachable.
export async function readLaunchProfiles(control, startsRuns = false) {
  let text = "The model profiles could not be read.";
  try {
    const response = await get(controlPath(control, "launch-profiles"), control.token);
    if (response.status === 401) return { signedOut: true, reply: null, text: "" };
    const body = await jsonOrNull(response);
    const names = response.ok && body !== null && Array.isArray(body.profiles) ? body.profiles.filter((name) => typeof name === "string") : null;
    const choice = names !== null && (names.length > 0 || (startsRuns && body.project_default === true));
    if (choice) return { signedOut: false, reply: { ...body, profiles: names }, text: "" };
    if (names !== null) text = "No model profiles are defined.";
    else if (response.status === 403) text = "Not allowed.";
    else if (body !== null && typeof body.error === "string") text = body.error;
  } catch (unreachable) {
    text = "The server could not be reached.";
  }
  return { signedOut: false, reply: null, text };
}

// The role's default when the server names one it offers, else the first profile.
export function preselect(reply, role) {
  return typeof reply[role] === "string" && reply.profiles.includes(reply[role]) ? reply[role] : reply.profiles[0];
}
