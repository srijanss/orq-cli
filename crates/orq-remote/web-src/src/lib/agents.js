import { isTextList } from "./replies.js";

export const SETTING_FIELDS = [["Harness", "harness"], ["Model", "model"], ["Effort", "effort"]];

// The icon of an agent's settings card: the implementer writes code, the reviewer looks it over.
export function roleIcon(role) {
  return role === "implementer" ? "code" : role === "reviewer" ? "eye" : "cpu";
}

// The options as the server lists them: a harness, the models it allows and, when it has any, the effort
// levels it takes; nothing else drawn.
export function parseOptions(data) {
  const options = data && data.options;
  const ok = (option) => option !== null && typeof option === "object" && typeof option.harness === "string" && isTextList(option.models) && (option.efforts === undefined || isTextList(option.efforts));
  return Array.isArray(options) && options.every(ok) ? options.filter((option) => option.models.length > 0) : null;
}

// The effort levels a harness option takes; none when it lists none.
export function effortsOf(option) {
  return option && Array.isArray(option.efforts) ? option.efforts : [];
}

// An effort kept for `option`: the level when it takes it, else not set ("").
export function keptEffort(option, effort) {
  return typeof effort === "string" && effortsOf(option).includes(effort) ? effort : "";
}
