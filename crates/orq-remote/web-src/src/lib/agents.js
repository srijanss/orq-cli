import { isTextList } from "./replies.js";

export const SETTING_FIELDS = [["Harness", "harness"], ["Model", "model"], ["Effort", "effort"]];

// The icon of an agent's settings card: the implementer writes code, the reviewer looks it over.
export function roleIcon(role) {
  return role === "implementer" ? "code" : role === "reviewer" ? "eye" : "cpu";
}

// The options as the server lists them: a harness, the models it allows and, when it has any, the effort
// levels it takes and the only roles it can have; nothing else drawn.
export function parseOptions(data) {
  const options = data && data.options;
  const textsOrNone = (list) => list === undefined || isTextList(list);
  const ok = (option) => option !== null && typeof option === "object" && typeof option.harness === "string" && isTextList(option.models) && textsOrNone(option.efforts) && textsOrNone(option.roles);
  return Array.isArray(options) && options.every(ok) ? options.filter((option) => option.models.length > 0) : null;
}

// The options `role` can have: one that names no roles can have any.
export function optionsFor(options, role) {
  return options.filter((option) => option.roles === undefined || option.roles.includes(role));
}

// The effort levels a harness option takes; none when it lists none.
export function effortsOf(option) {
  return option && Array.isArray(option.efforts) ? option.efforts : [];
}

// An effort kept for `option`: the level when it takes it, else not set ("").
export function keptEffort(option, effort) {
  return typeof effort === "string" && effortsOf(option).includes(effort) ? effort : "";
}
