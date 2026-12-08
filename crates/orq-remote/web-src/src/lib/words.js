import { PILLS } from "../badge.jsx";

export const pillWord = (kind, value) => (Object.hasOwn(PILLS, kind) ? PILLS[kind].label : value);

// A word the pills do not know, as a label: "on_hold" reads "On hold".
export function sentenceWord(word) {
  const text = String(word).replace(/_/g, " ").trim();
  return text === "" ? "Unknown" : text[0].toUpperCase() + text.slice(1);
}
