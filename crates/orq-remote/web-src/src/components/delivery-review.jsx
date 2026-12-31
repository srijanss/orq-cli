// A run's delivery review: its summary and recommendation (or, for a review from before them, its verdict),
// what was found where, by what to do about it when the reviewer said so, and a line naming the areas without
// a finding. A review that says what it checked in each area has a row per area first (those with findings
// first and by severity, the ones that do not apply collapsed).
import { useState } from "react";
import { actionRequest, controlPath, jsonOrNull } from "../api.js";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { Confirm } from "./dialogs.jsx";

const VERDICTS = { ready: "Ready", "check findings": "Check findings", hold: "Hold" };
const RECOMMENDATIONS = { keep: "Keep", "keep, fix later": "Keep, fix later", "fix now": "Fix now" };
// What a finding calls for, in the order the page lists them, each with its heading.
const ACTIONS = [["fix now", "Fix now"], ["new feature", "New feature"], ["optional", "Optional"], ["no action", "No action"]];
const AREA_VERDICTS = { ok: "OK", findings: "Findings", "not applicable": "Not applicable" };
const SEVERITIES = ["critical", "high", "medium", "low"];
const SEVERITY_NAMES = { critical: "Critical", high: "High", medium: "Medium", low: "Low" };

const named = (names, value) => (Object.hasOwn(names, value) ? names[value] : String(value));

const VERDICT_PILLS = { ready: ["check", "status-completed"], "check findings": ["alert", "status-waiting"], hold: ["pause", "status-failed"], unavailable: ["flag", "neutral"] };

const RECOMMENDATION_PILLS = { keep: ["check", "status-completed"], "keep, fix later": ["alert", "status-waiting"], "fix now": ["pause", "status-failed"] };

// The recommendation beside a run in a list, or for a review from before them its verdict, in words and an
// icon; nothing for a run without a delivery review.
export function DeliveryPill({ verdict, recommendation }) {
  if (Object.hasOwn(RECOMMENDATION_PILLS, recommendation)) {
    const [icon, tone] = RECOMMENDATION_PILLS[recommendation];
    return <StatusPill label={"Delivery: " + RECOMMENDATIONS[recommendation].toLowerCase()} icon={icon} tone={tone} data-delivery-recommendation={recommendation} />;
  }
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

// One line naming the areas with `verdict`; nothing when there are none.
function CleanAreas({ verdict, areas }) {
  const titles = areas.filter((area) => area.verdict === verdict).map((area) => area.title);
  if (titles.length === 0) return null;
  return <p className="muted" data-delivery-areas={verdict}>{AREA_VERDICTS[verdict] + ": " + titles.join(", ")}</p>;
}

// The tokens used, named by `label`, and what they cost when that is known; nothing without the numbers.
export function Usage({ usage, label }) {
  if (usage === null || typeof usage !== "object") return null;
  const parts = [["input", "input"], ["cached_input", "cached input"], ["output", "output"]];
  if (!parts.every(([key]) => Number.isFinite(usage[key]))) return null;
  const tokens = parts.map(([key, name]) => usage[key].toLocaleString("en-US") + " " + name).join(", ");
  const cost = !Number.isFinite(usage.cost_usd) ? "" : usage.cost_usd < 0.01 ? " · under $0.01" : " · $" + usage.cost_usd.toFixed(2);
  return <p className="muted" data-delivery-usage>{label + ": " + tokens + cost}</p>;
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

// A finding in one plain sentence: its problem, for a review from before them.
const sentenceOf = (finding) => (typeof finding.plain === "string" ? finding.plain : finding.problem);

// A finding in its plain sentence, with what the second look said of it, and the rest folded under Details;
// with `choose`, a checkbox that picks it (by `index`, its place in the review) for a send back.
function Finding({ finding, title, index, choose }) {
  const looked = finding.second_look;
  const plain = typeof finding.plain === "string";
  const sentence = sentenceOf(finding);
  return (
    <li data-delivery-finding>
      <p className="delivery-area-head">
        {choose !== null ? <input type="checkbox" data-send-back-finding={index} aria-label={"Send back: " + sentence} checked={choose.chosen.has(index)} onChange={() => choose.toggle(index)} /> : null}
        <Severity severity={finding.severity} />
        <strong>{sentence}</strong>
      </p>
      {looked ? <p data-second-look={looked.answer}>{"Second look: " + looked.answer + ". " + looked.reason + (typeof looked.decision === "string" ? " To decide: " + looked.decision : "")}</p> : null}
      <details data-delivery-details>
        <summary>Details</summary>
        <p className="muted">{title}</p>
        <Place place={finding} />
        {plain ? <p>{finding.problem}</p> : null}
        {typeof finding.why === "string" ? <p className="muted" data-delivery-why>{finding.why}</p> : null}
        <dl>
          <dt>Failure scenario</dt>
          <dd>{finding.failure_scenario}</dd>
          <dt>What to check</dt>
          <dd>{finding.check}</dd>
        </dl>
      </details>
    </li>
  );
}

// The groups of findings that are folded away, each with its heading.
const FOLDED = [["skipped", "Skipped by the second look"], ["optional", "Optional or no action"]];

// A folded group of findings with how many it holds; it stays open while one of them is `ticked`.
function Folded({ group, heading, count, ticked, children }) {
  const [open, setOpen] = useState(false);
  return (
    <details data-delivery-folded={group} open={open || ticked} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary onClick={(event) => { if (ticked) event.preventDefault(); }}>{heading + " (" + count + ")"}</summary>
      {children}
    </details>
  );
}

// `title` folded away, with what it holds.
function Fold({ title, children, ...rest }) {
  return (
    <details {...rest}>
      <summary>{title}</summary>
      {children}
    </details>
  );
}

// The longest note a send back takes.
export const NOTE_LIMIT = 2000;

// How many more times the run of `review` can be sent back, or null when the review does not say.
const sendsLeft = (review) => (review.send_back !== null && typeof review.send_back === "object" && Number.isInteger(review.send_back.left) ? review.send_back.left : null);

// Whether the page of a run with `review` offers Send back: there are sends left, actions and findings to choose.
export const offersSendBack = (review, control) => review.status !== "unavailable" && sendsLeft(review) > 0 && control !== null && Array.isArray(review.findings) && review.findings.length > 0;

// Sends the run back to a session with the chosen findings (by their place in the review) and an optional
// note, after asking; the run may be sent back `left` more times. The page keeps the note, as it can fill it in.
function SendBack({ runId, control, chosen, left, note, setNote }) {
  const [phase, setPhase] = useState("idle");
  const [said, setSaid] = useState("");
  const findings = [...chosen].sort((a, b) => a - b);
  const send = async () => {
    setPhase("sending");
    let why = "The action could not be completed.";
    try {
      const response = await actionRequest(controlPath(control, "runs/" + encodeURIComponent(runId) + "/send-back"), control.token, { findings, note: note.trim() });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        const next = body !== null && typeof body.run === "string" ? body.run : "";
        setSaid(next === "" ? "Sent back." : "Sent back as run " + next + ".");
        setPhase("done");
        control.onDone();
        return;
      }
      if (response.status === 403) why = "Not allowed.";
      else if (body !== null && typeof body.error === "string") why = body.error;
    } catch (unreachable) {
      why = "The server could not be reached.";
    }
    setSaid(why);
    setPhase("asking");
  };
  const times = left === 1 ? "once more" : left + " more times";
  return (
    <div className="run-action delivery-send-back" data-send-back-left={left}>
      <p className="muted">{"Tick the findings to fix and send the run back to a session; it can be sent back " + times + "."}</p>
      <label className="field">
        <span>Note (optional)</span>
        <textarea data-send-back-note rows={2} value={note} maxLength={NOTE_LIMIT} onChange={(event) => setNote(event.target.value)} />
      </label>
      {phase === "idle" ? <button type="button" data-send-back disabled={findings.length === 0} onClick={() => { setSaid(""); setPhase("asking"); }}><Icon name="rotate" size={16} />Send back</button> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={"Send " + runId + " back to fix " + (findings.length === 1 ? "1 finding" : findings.length + " findings") + "?"} answer="Yes, send back" tone="primary" busy={phase === "sending"} blocked={findings.length === 0} onConfirm={send} onCancel={() => setPhase("idle")} />
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {said !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{said}</span> : null}
    </div>
  );
}

// The reviewer's summary, then what it recommends, with why folded; with `worth`, how many findings are worth
// fixing.
export function DeliverySummary({ summary, recommendation, reason, worth }) {
  return (
    <div data-delivery-summary>
      {typeof summary === "string" ? <p>{summary}</p> : null}
      <p data-delivery-recommendation={recommendation}>
        <strong>{named(RECOMMENDATIONS, recommendation) + (typeof worth === "string" ? ": " + worth : "")}</strong>
      </p>
      {typeof reason === "string" ? <Fold title="Why"><p className="muted">{reason}</p></Fold> : null}
    </div>
  );
}

// How many findings of `review` are worth fixing: what the second look says, or else how many the reviewer
// says to fix now.
function worthFixing(review) {
  const said = review.second_look?.worth_fixing;
  if (typeof said === "string") return said;
  const count = Array.isArray(review.findings) ? review.findings.filter((finding) => finding.action === "fix now").length : 0;
  return count === 0 ? "none to fix now" : count + " to fix now";
}

// Who did the review, its second look or a run's advice and, when that was the project's backup reviewer, why.
export function ReviewedBy({ title, by }) {
  if (by === null || typeof by !== "object" || typeof by.harness !== "string" || typeof by.model !== "string") return null;
  const backup = by.backup === true;
  const why = backup ? ", the backup reviewer" + (typeof by.why === "string" ? ", because " + by.why : "") : "";
  return <p className="muted" data-reviewed-by={backup ? "backup" : "reviewer"}>{title + " by " + by.harness + " " + by.model + why}</p>;
}

export function DeliveryReview({ review, runId, control, note, setNote }) {
  if (review.status === "unavailable") {
    return (
      <section className="delivery-review" data-delivery-review aria-label="Delivery review">
        <p data-delivery-unavailable>{"Delivery review unavailable: " + review.reason}</p>
      </section>
    );
  }
  return <Reviewed review={review} runId={runId} control={control} note={note} setNote={setNote} />;
}

function Reviewed({ review, runId, control, note, setNote }) {
  const areas = Array.isArray(review.areas) ? review.areas : [];
  // Each finding keeps its place in the review, which a send back names, however the page orders them.
  const found = Array.isArray(review.findings) ? review.findings.map((finding, index) => ({ finding, index })).sort((a, b) => rank(a.finding.severity) - rank(b.finding.severity)) : [];
  const looked = review.second_look ?? null;
  const byOrq = Array.isArray(review.sent_back_by_orq) ? found.filter(({ index }) => review.sent_back_by_orq.includes(index)) : [];
  // A send back starts with the findings to fix now, but for those the second look says to skip.
  const [chosen, setChosen] = useState(() => new Set(Array.isArray(review.preselected) ? review.preselected.filter((index) => Number.isInteger(index) && index >= 0 && index < found.length) : []));
  const toggle = (index) => setChosen((was) => {
    const now = new Set(was);
    if (now.has(index)) now.delete(index);
    else now.add(index);
    return now;
  });
  const left = sendsLeft(review);
  const sending = offersSendBack(review, control);
  const choose = sending ? { chosen, toggle } : null;
  const titles = new Map(areas.map((area) => [area.area, area.title]));
  const look = Array.isArray(review.where_to_look) ? review.where_to_look : [];
  const fixes = Array.isArray(review.fix_commits) ? review.fix_commits : [];
  // A review that says what it checked in each area shows them all; a later one only names those without a finding.
  const described = areas.some((area) => typeof area.checked === "string");
  const apply = areas.filter((area) => area.verdict !== "not applicable");
  const rest = areas.filter((area) => area.verdict === "not applicable");
  const clean = (area) => (area.verdict === "findings" ? 0 : 1);
  const ordered = [...apply].sort((a, b) => clean(a) - clean(b) || rank(a.severity) - rank(b.severity));
  // A review from before recommendations has none, and shows its verdict and its findings by severity.
  const recommended = typeof review.recommendation === "string";
  const shownFinding = ({ finding, index }) => <Finding key={index} finding={finding} index={index} choose={choose} title={titles.get(finding.area) ?? finding.area} />;
  const known = (action) => ACTIONS.some(([name]) => name === action);
  // The server says which findings are folded away; the rest show open.
  const open = found.filter(({ finding }) => !FOLDED.some(([group]) => group === finding.fold));
  const groups = ACTIONS.map(([action, heading]) => [action, heading, open.filter(({ finding }) => (known(finding.action) ? finding.action : "no action") === action)]).filter(([, , items]) => items.length > 0);
  const folded = FOLDED.map(([group, heading]) => [group, heading, found.filter(({ finding }) => finding.fold === group)]).filter(([, , items]) => items.length > 0);
  // Of a described review's areas, those without a finding are folded.
  const flagged = ordered.filter((area) => area.verdict === "findings");
  const passed = ordered.filter((area) => area.verdict !== "findings");
  const areaList = (list) => <ul className="delivery-areas">{list.map((area) => <Area key={area.area} area={area} />)}</ul>;
  return (
    <section className="delivery-review" data-delivery-review aria-label="Delivery review">
      <h3>Delivery review</h3>
      <ReviewedBy title="Reviewed" by={review.reviewed_by} />
      <ReviewedBy title="Second look" by={looked?.reviewed_by} />
      {recommended ? (
        <DeliverySummary summary={review.summary} recommendation={review.recommendation} reason={review.recommendation_reason} worth={worthFixing(review)} />
      ) : (
        <p data-delivery-verdict={review.verdict}><strong>{named(VERDICTS, review.verdict)}</strong></p>
      )}
      {looked?.status === "missing" ? <p className="muted" data-second-look-missing>{"The second look is missing: " + looked.reason}</p> : null}
      {byOrq.length > 0 ? (
        <div data-sent-back-by-orq>
          <p>orq sent this run back by itself, with:</p>
          <ul>{byOrq.map(({ finding, index }) => <li key={index}>{sentenceOf(finding)}</li>)}</ul>
        </div>
      ) : null}
      {typeof review.not_posted === "string" ? <p className="muted" data-delivery-not-posted>{"Not posted to the MR: " + review.not_posted}</p> : null}
      {described && flagged.length > 0 ? areaList(flagged) : null}
      {described && passed.length > 0 ? <Fold title={"Areas without findings (" + passed.length + ")"}>{areaList(passed)}</Fold> : null}
      {described && rest.length > 0 ? <Fold title={"Not applicable (" + rest.length + ")"} data-delivery-not-applicable>{areaList(rest)}</Fold> : null}
      {found.length > 0 ? (
        <>
          <h4>Findings</h4>
          {recommended ? groups.map(([action, heading, items]) => (
            <div key={action} data-delivery-action-group={action}>
              <h5>{heading}</h5>
              <ul className="delivery-findings">{items.map(shownFinding)}</ul>
            </div>
          )) : <ul className="delivery-findings">{open.map(shownFinding)}</ul>}
          {folded.map(([group, heading, items]) => (
            <Folded key={group} group={group} heading={heading} count={items.length} ticked={sending && items.some(({ index }) => chosen.has(index))}>
              <ul className="delivery-findings">{items.map(shownFinding)}</ul>
            </Folded>
          ))}
          {sending ? <SendBack runId={runId} control={control} chosen={chosen} left={left} note={note} setNote={setNote} /> : null}
          {left === 0 ? <p className="muted" data-send-back-spent>Sent back twice already: it cannot be sent back again.</p> : null}
        </>
      ) : null}
      {!described && areas.some((area) => area.verdict !== "findings") ? (
        <Fold title="Areas without findings">
          <CleanAreas verdict="ok" areas={areas} />
          <CleanAreas verdict="not applicable" areas={areas} />
        </Fold>
      ) : null}
      {look.length > 0 ? (
        <Fold title={"Where to look (" + look.length + ")"}>
          <ul className="delivery-findings">
            {look.map((place, index) => (
              <li key={index} data-delivery-look>
                <Place place={place} />
                <p>{place.why}</p>
              </li>
            ))}
          </ul>
        </Fold>
      ) : null}
      {fixes.length > 0 ? (
        <Fold title={"Commits made after the in-run review (" + fixes.length + ")"}>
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
        </Fold>
      ) : null}
      {review.usage || looked?.usage ? (
        <Fold title="Token numbers">
          <Usage usage={review.usage} label="Tokens" />
          <Usage usage={looked?.usage} label="Second look tokens" />
        </Fold>
      ) : null}
    </section>
  );
}
