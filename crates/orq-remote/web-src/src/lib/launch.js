// The model profiles a launch picker offers.
import { controlPath, get, jsonOrNull } from "../api.js";

const textsOf = (list) => (Array.isArray(list) ? list.filter((name) => typeof name === "string") : []);

// Reads the profiles the launch picker offers: {reply} with at least one profile, or with none when
// `startsRuns` and the server offers Project default, {signedOut} on a refused sign-in, or the reason to
// show: none defined, not allowed, the server's error, or unreachable. A start names both agents, so it
// needs a profile for each; a switch names one, so a profile for either role is enough.
export async function readLaunchProfiles(control, startsRuns = false) {
  let text = "The model profiles could not be read.";
  try {
    const response = await get(controlPath(control, "launch-profiles"), control.token);
    if (response.status === 401) return { signedOut: true, reply: null, text: "" };
    const body = await jsonOrNull(response);
    if (response.ok && body !== null && Array.isArray(body.profiles)) {
      const reply = {
        ...body,
        profiles: textsOf(body.profiles),
        implementer_profiles: textsOf(body.implementer_profiles),
        reviewer_profiles: textsOf(body.reviewer_profiles),
      };
      const choice = startsRuns
        ? body.project_default === true || namesBoth(reply)
        : ["implementer", "reviewer"].some((role) => profilesFor(reply, role).length > 0);
      if (choice) return { signedOut: false, reply, text: "" };
      text = "No model profiles are defined.";
    } else if (response.status === 403) text = "Not allowed.";
    else if (body !== null && typeof body.error === "string") text = body.error;
  } catch (unreachable) {
    text = "The server could not be reached.";
  }
  return { signedOut: false, reply: null, text };
}

// The profiles `role` can have: the ones for every role, then the ones offered for this role alone.
export function profilesFor(reply, role) {
  return [...reply.profiles, ...(role === "reviewer" ? reply.reviewer_profiles : reply.implementer_profiles)];
}

// Whether there is a profile for each role, as a start names both agents or neither.
export function namesBoth(reply) {
  return ["implementer", "reviewer"].every((role) => profilesFor(reply, role).length > 0);
}

// The role's default when the server names one it offers, else the first profile.
export function preselect(reply, role) {
  const profiles = profilesFor(reply, role);
  return typeof reply[role] === "string" && profiles.includes(reply[role]) ? reply[role] : profiles[0];
}
