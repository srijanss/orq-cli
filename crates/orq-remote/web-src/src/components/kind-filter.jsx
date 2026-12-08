import { useState } from "react";
import { StatusPill } from "../badge.jsx";

// A feature is frontend or standard; a missing or unknown kind is standard.
export function kindOf(kind) {
  return kind === "frontend" ? "frontend" : "standard";
}

// The kind filter's choice, kept in the URL as ?kind=frontend|standard so a link or a reload keeps it; All is no
// kind in the URL, and anything else there reads as All.
export function useKindFilter() {
  const [kind, setKind] = useState(() => {
    const asked = new URLSearchParams(window.location.search).get("kind");
    return asked === "frontend" || asked === "standard" ? asked : "all";
  });
  const choose = (next) => {
    setKind(next);
    const params = new URLSearchParams(window.location.search);
    if (next === "all") params.delete("kind");
    else params.set("kind", next);
    const search = params.toString();
    window.history.replaceState(window.history.state, "", window.location.pathname + (search === "" ? "" : "?" + search) + window.location.hash);
  };
  return [kind, choose];
}

export function matchesKind(filter, kind) {
  return filter === "all" || kindOf(kind) === filter;
}

// The kind filter: one select, on a phone as on a wide screen.
export function KindFilter({ value, onChange, attribute }) {
  return (
    <select {...{ [attribute]: "" }} aria-label="Kind" value={value} onChange={(event) => onChange(event.target.value)}>
      <option value="all">Kind: All</option>
      <option value="frontend">Frontend</option>
      <option value="standard">Standard</option>
    </select>
  );
}

export function FrontendBadge({ kind }) {
  return kindOf(kind) === "frontend" ? <StatusPill label="Frontend" icon="monitor" tone="status-running" data-frontend-badge /> : null;
}
