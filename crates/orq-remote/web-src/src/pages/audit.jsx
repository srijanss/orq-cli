// The Audit page.
import { useState } from "react";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { Loaded } from "../components/loaded.jsx";
import { Moment } from "../components/moment.jsx";

const API_AUDIT = "/api/audit";

// The audit: every entry is a readable line or a damaged one; anything else is not drawn.
function parseAudit(data) {
  const lines = data && data.audit;
  const ok = Array.isArray(lines) && lines.every((line) => line !== null && typeof line === "object" && (line.damaged === true || (Number.isFinite(line.time) && typeof line.identity === "string" && typeof line.action === "string" && typeof line.project === "string" && typeof line.outcome === "string")));
  return ok ? lines : null;
}

// The entry's time as the page draws times, or null for a damaged entry or a time outside what a date can hold.
function auditTime(line) {
  if (line.damaged === true) return null;
  const when = new Date(line.time * 1000);
  return Number.isNaN(when.getTime()) ? null : when.toISOString().replace(".000Z", "Z");
}

// A local day ("2026-11-27") as the epoch seconds it starts and ends at, both inclusive; null when it is not a day.
function dayBounds(day) {
  const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  if (parts === null) return null;
  const start = new Date(Number(parts[1]), Number(parts[2]) - 1, Number(parts[3]));
  const next = new Date(Number(parts[1]), Number(parts[2]) - 1, Number(parts[3]) + 1);
  if (Number.isNaN(start.getTime())) return null;
  return { since: Math.floor(start.getTime() / 1000), until: Math.floor(next.getTime() / 1000) - 1 };
}

// Today in this browser's time zone, as a date field holds it.
function localToday() {
  const now = new Date();
  const two = (n) => String(n).padStart(2, "0");
  return now.getFullYear() + "-" + two(now.getMonth() + 1) + "-" + two(now.getDate());
}

// The audit address for `filter`: source, identity, action (or its kind) and a local day, each only when set.
function auditPath(filter) {
  const query = [];
  if (filter.source !== "") query.push("source=" + encodeURIComponent(filter.source));
  if (filter.identity.trim() !== "") query.push("identity=" + encodeURIComponent(filter.identity.trim()));
  if (filter.action.trim() !== "") query.push("action=" + encodeURIComponent(filter.action.trim()));
  const day = dayBounds(filter.day);
  if (day !== null) query.push("since=" + day.since, "until=" + day.until);
  return query.length === 0 ? API_AUDIT : API_AUDIT + "?" + query.join("&");
}

const NO_AUDIT_FILTER = { source: "", identity: "", action: "", day: "" };

// The audit with its filters: what is typed applies on Filter; "Today from the web" applies at once.
export function AuditPage({ reloads, token }) {
  const [draft, setDraft] = useState(NO_AUDIT_FILTER);
  const [applied, setApplied] = useState(NO_AUDIT_FILTER);
  const apply = (filter) => {
    setDraft(filter);
    setApplied(filter);
  };
  const path = auditPath(applied);
  const field = (key) => (event) => setDraft({ ...draft, [key]: event.target.value });
  return (
    <>
      <form className="card audit-filters" onSubmit={(event) => { event.preventDefault(); apply(draft); }}>
        <label>
          <span>Source</span>
          <select data-audit-source value={draft.source} onChange={field("source")}>
            <option value="">Any</option>
            <option value="web">Web</option>
            <option value="cli">Terminal</option>
          </select>
        </label>
        <label>
          <span>Who</span>
          <input type="text" data-audit-identity placeholder="Passkey device or token" value={draft.identity} onChange={field("identity")} />
        </label>
        <label>
          <span>Action</span>
          <input type="text" data-audit-action placeholder="run, or run.discard" value={draft.action} onChange={field("action")} />
        </label>
        <label>
          <span>Day</span>
          <input type="date" data-audit-date value={draft.day} onChange={field("day")} />
        </label>
        <button type="submit" className="primary-button" data-audit-apply>
          <Icon name="search" size={16} />
          Filter
        </button>
        <button type="button" data-audit-today-web onClick={() => apply({ ...NO_AUDIT_FILTER, source: "web", day: localToday() })}>
          Today from the web
        </button>
        <button type="button" data-audit-clear onClick={() => apply(NO_AUDIT_FILTER)}>
          Clear
        </button>
      </form>
      <Loaded key={path} reloads={reloads} token={token} path={path} loading="Loading the audit…" parse={parseAudit} draw={(lines) => <AuditView lines={lines} />} />
    </>
  );
}

function AuditView({ lines }) {
  if (lines.length === 0) return <section className="card"><p>No actions recorded yet.</p></section>;
  return (
    <section className="card audit-card">
      <ul className="audit-lines">
        {lines.map((line, index) => auditTime(line) === null ? (
          <li key={index} className="audit-entry audit-damaged muted">Unreadable entry</li>
        ) : (
          <li key={index} className="audit-entry" data-outcome={line.outcome}>
            <div className="audit-head">
              <strong className="audit-action">{line.action}</strong>
              {line.outcome === "allowed" ? <StatusPill label={line.outcome} icon="check" tone="status-completed" /> : line.outcome === "refused" ? <StatusPill label={line.outcome} icon="close" tone="status-failed" /> : <StatusPill label={String(line.outcome)} icon="flag" tone="neutral" />}
              <Moment at={auditTime(line)} />
            </div>
            <dl className="audit-meta">
              {[["By", line.identity], ["Project", line.project], ["Run", line.run]].filter(([, value]) => typeof value === "string").map(([label, value]) => (
                <div key={label}>
                  <dt>{label}</dt>
                  <dd>{value}</dd>
                </div>
              ))}
            </dl>
            {typeof line.reason === "string" ? <p className={"audit-reason" + (line.outcome === "refused" ? " audit-reason-refused" : "")}>{line.reason}</p> : null}
          </li>
        ))}
      </ul>
    </section>
  );
}
