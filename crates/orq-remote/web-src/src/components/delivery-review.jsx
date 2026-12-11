// A run's delivery review: its verdict, a row per area (those with findings first and by severity, the
// ones that do not apply collapsed) and what was found where.
import { useState } from "react";
import { controlPath } from "../api.js";
import { StatusPill } from "../badge.jsx";
import { RunAction } from "./run-action.jsx";

const VERDICTS = { ready: "Ready", "check findings": "Check findings", hold: "Hold" };
const AREA_VERDICTS = { ok: "OK", findings: "Findings", "not applicable": "Not applicable" };
const SEVERITIES = ["critical", "high", "medium"];
const SEVERITY_NAMES = { critical: "Critical", high: "High", medium: "Medium" };

const named = (names, value) => (Object.hasOwn(names, value) ? names[value] : String(value));

const VERDICT_PILLS = { ready: ["check", "status-completed"], "check findings": ["alert", "status-waiting"], hold: ["pause", "status-failed"], unavailable: ["flag", "neutral"] };

// The verdict beside a run in a list, in words and an icon; nothing for a run without a delivery review.
export function DeliveryPill({ verdict }) {
  if (!Object.hasOwn(VERDICT_PILLS, verdict)) return null;
  const [icon, tone] = VERDICT_PILLS[verdict];
  const word = verdict === "unavailable" ? "Unavailable" : VERDICTS[verdict];
  return <StatusPill label={"Delivery: " + word} icon={icon} tone={tone} data-delivery-verdict={verdict} />;
}

// Where a severity comes among the others, one the page does not know last.
const rank = (severity) => (SEVERITIES.includes(severity) ? SEVERITIES.indexOf(severity) : SEVERITIES.length);

function Severity({ severity }) {
  return <span className="delivery-severity" data-severity={severity}>{named(SEVERITY_NAMES, severity)}</span>;
}

function Area({ area }) {
  return (
    <li data-delivery-area={area.area} data-area-verdict={area.verdict}>
      <p className="delivery-area-head">
        <Severity severity={area.severity} />
        <strong>{area.title}</strong>
        <span className="muted">{named(AREA_VERDICTS, area.verdict)}</span>
      </p>
      <p className="muted">{area.checked}</p>
    </li>
  );
}

// A place in the diff: a link to its line in the review request, or a button that opens its hunk here.
function Place({ place }) {
  const [open, setOpen] = useState(false);
  const label = place.file + ":" + place.line;
  if (typeof place.link === "string" && /^https?:\/\//.test(place.link)) {
    return <p><a data-delivery-place href={place.link} target="_blank" rel="noreferrer">{label}</a></p>;
  }
  if (typeof place.hunk !== "string") return <p><code data-delivery-place>{label}</code></p>;
  return (
    <>
      <button type="button" className="delivery-place" data-delivery-place data-delivery-hunk-toggle aria-expanded={open ? "true" : "false"} onClick={() => setOpen(!open)}>{label}</button>
      {open ? <pre className="delivery-hunk" data-delivery-hunk>{place.hunk}</pre> : null}
    </>
  );
}

function Finding({ finding, title }) {
  return (
    <li data-delivery-finding>
      <p className="delivery-area-head">
        <Severity severity={finding.severity} />
        <strong>{title}</strong>
      </p>
      <Place place={finding} />
      <p>{finding.problem}</p>
      <dl>
        <dt>Failure scenario</dt>
        <dd>{finding.failure_scenario}</dd>
        <dt>What to check</dt>
        <dd>{finding.check}</dd>
      </dl>
    </li>
  );
}

// What the owner does about a merge-local run the review holds. Keeping it held changes nothing: the
// buttons go and the page says where the work stays.
function Held({ runId, control }) {
  const [kept, setKept] = useState(false);
  if (kept) return <p className="muted" role="status" data-delivery-kept>Kept held: its branch and worktree stay as they are.</p>;
  return (
    <div className="delivery-held">
      <RunAction kind="merge-anyway" label="Merge anyway" icon="check" question="Merge this run although the delivery review held it?" path={controlPath(control, "runs/" + encodeURIComponent(runId) + "/merge-anyway")} token={control.token} onDone={control.onDone} done={() => "Merging."} />
      <button type="button" data-keep-held onClick={() => setKept(true)}>Keep held</button>
    </div>
  );
}

export function DeliveryReview({ review, runId, control }) {
  if (review.status === "unavailable") {
    return (
      <section className="delivery-review" data-delivery-review aria-label="Delivery review">
        <p data-delivery-unavailable>{"Delivery review unavailable: " + review.reason}</p>
      </section>
    );
  }
  return <Reviewed review={review} runId={runId} control={control} />;
}

function Reviewed({ review, runId, control }) {
  const areas = Array.isArray(review.areas) ? review.areas : [];
  const found = Array.isArray(review.findings) ? [...review.findings].sort((a, b) => rank(a.severity) - rank(b.severity)) : [];
  const titles = new Map(areas.map((area) => [area.area, area.title]));
  const look = Array.isArray(review.where_to_look) ? review.where_to_look : [];
  const fixes = Array.isArray(review.fix_commits) ? review.fix_commits : [];
  const apply = areas.filter((area) => area.verdict !== "not applicable");
  const rest = areas.filter((area) => area.verdict === "not applicable");
  const clean = (area) => (area.verdict === "findings" ? 0 : 1);
  const ordered = [...apply].sort((a, b) => clean(a) - clean(b) || rank(a.severity) - rank(b.severity));
  return (
    <section className="delivery-review" data-delivery-review aria-label="Delivery review">
      <h3>Delivery review</h3>
      <p data-delivery-verdict={review.verdict}><strong>{named(VERDICTS, review.verdict)}</strong></p>
      {typeof review.not_posted === "string" ? <p className="muted" data-delivery-not-posted>{"Not posted to the MR: " + review.not_posted}</p> : null}
      {review.held === true && control !== null ? <Held runId={runId} control={control} /> : null}
      <ul className="delivery-areas">{ordered.map((area) => <Area key={area.area} area={area} />)}</ul>
      {rest.length > 0 ? (
        <details data-delivery-not-applicable>
          <summary>{"Not applicable (" + rest.length + ")"}</summary>
          <ul className="delivery-areas">{rest.map((area) => <Area key={area.area} area={area} />)}</ul>
        </details>
      ) : null}
      {found.length > 0 ? (
        <>
          <h4>Findings</h4>
          <ul className="delivery-findings">{found.map((finding, index) => <Finding key={index} finding={finding} title={titles.get(finding.area) ?? finding.area} />)}</ul>
        </>
      ) : null}
      {look.length > 0 ? (
        <>
          <h4>Where to look</h4>
          <ul className="delivery-findings">
            {look.map((place, index) => (
              <li key={index} data-delivery-look>
                <Place place={place} />
                <p>{place.why}</p>
              </li>
            ))}
          </ul>
        </>
      ) : null}
      {fixes.length > 0 ? (
        <>
          <h4>Commits made after the in-run review</h4>
          <ul className="delivery-findings">
            {fixes.map((fix) => (
              <li key={fix.sha} data-delivery-fix-commit>
                <p className="delivery-area-head">
                  <span className="delivery-severity">{String(fix.stage).replace("_", "-")}</span>
                  <code>{String(fix.sha).slice(0, 8)}</code>
                  <span>{fix.subject}</span>
                </p>
              </li>
            ))}
          </ul>
        </>
      ) : null}
    </section>
  );
}
