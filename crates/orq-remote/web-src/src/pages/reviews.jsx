// The Reviews page: the review inbox and a review's report.
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { PILLS, StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { Markdown } from "../markdown.jsx";
import { actionRequest, get, jsonOrNull } from "../api.js";
import { navigate, subscribeToLocation } from "../router.js";
import { API_PROJECTS, RUN_ID, WAITING, safeHttpsLink } from "../lib/paths.js";
import { parseProjects } from "../lib/projects.js";
import { isTextList } from "../lib/replies.js";
import { UTC_TIME, validTime } from "../lib/time.js";
import { pillWord, sentenceWord } from "../lib/words.js";
import { DeliveryPill, DeliverySummary } from "../components/delivery-review.jsx";
import { Confirm, toneClass } from "../components/dialogs.jsx";
import { Loaded } from "../components/loaded.jsx";
import { Moment } from "../components/moment.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { Pager } from "../components/pager.jsx";
import { ProjectSelect } from "../components/project-select.jsx";

export const API_REVIEWS = "/api/reviews";
const STALE_MARKER = "stale, may be out of date";
const UNVERIFIED_MARKER = "unverified, could not be checked";
const DETAIL_PREFIX = "/reviews/";
const DETAIL_SECTIONS = ["summary", "risks", "files", "tests", "rounds"];

function Generated({ at }) {
  if (validTime(at) === null) return null;
  return (
    <span className="generated">
      Reviewed <Moment at={at} />
    </span>
  );
}

function isRun(run) {
  return run !== null && typeof run === "object" && typeof run.feature === "string" && typeof run.status === "string";
}

function parseRuns(data) {
  return data && Array.isArray(data.reviews) && data.reviews.every(isRun) ? data.reviews : null;
}

function parseDetail(data) {
  const ok = data !== null && typeof data === "object" && typeof data.stale === "boolean" && DETAIL_SECTIONS.every((key) => isTextList(data[key]));
  return ok ? data : null;
}

// A risk the reference knows gets its coloured pill. A placeholder such as "-" means the review gave
// no rating, which a muted pill says plainly; any other word is shown as it came, in the same shape.
// "resolved" means the review found risks and every one is fixed; its label names the worst of them.
const RISK_KINDS = ["risk-high", "risk-medium", "risk-low"];

function RiskBadge({ risk, fixed }) {
  if (risk === undefined || risk === null) return null;
  const word = String(risk).trim();
  const kind = "risk-" + word.toLowerCase();
  if (kind === "risk-resolved") {
    const worst = typeof fixed === "string" ? fixed.trim() : "";
    return <StatusPill kind={kind} title={worst === "" ? "Risks fixed" : "Risks fixed (highest was " + worst + ")"} data-risk={kind} />;
  }
  if (RISK_KINDS.includes(kind)) return <StatusPill kind={kind} data-risk={kind} />;
  const unrated = word === "" || /^(-+|none|n\/a|unknown)$/i.test(word);
  return unrated ? <StatusPill kind="risk-none" data-risk="risk-none" /> : <StatusPill label={word + " risk"} icon="alert" tone="neutral" data-risk="risk-other" />;
}

// The short pill reads "Current", "Stale" or "Unverified"; for the last two a screen reader hears the
// full marker instead.
function FreshnessPill({ freshness }) {
  if (freshness !== "current" && freshness !== "stale" && freshness !== "unverified") return null;
  const marker = freshness === "stale" ? STALE_MARKER : freshness === "unverified" ? UNVERIFIED_MARKER : null;
  return (
    <StatusPill kind={freshness} data-freshness-pill={freshness}>
      {marker === null ? undefined : (
        <>
          <span aria-hidden="true">{PILLS[freshness].label}</span>
          <span className="sr-only">{marker}</span>
        </>
      )}
    </StatusPill>
  );
}

// A review's status as a pill: the words for a status the page knows, else the status itself in
// sentence case, neutral.
function ReviewStatus({ status }) {
  return <StatusPill kind={String(status)} data-review-status={String(status)} />;
}

function ReviewRow({ run, detailPrefix, selected = false, showProject = false }) {
  const open = typeof run.run_id === "string" && RUN_ID.test(run.run_id);
  const freshness = rowFreshness(run);
  // The server allows a link only for a live MR/PR; one merged here has none.
  const href = run.link_allowed === true && (run.merged_locally === undefined || run.merged_locally === null) ? safeHttpsLink(run.link) : null;
  const body = (
    <>
      <span className="review-row-title">{String(run.feature)}</span>
      <span className="review-row-meta">
        {open ? <code>{run.run_id}</code> : null}
        {showProject && typeof run.project === "string" ? <span>{run.project}</span> : null}
        <Generated at={run.generated_at} />
        {freshness === "stale" && changeSummary(run.change_since_review) !== null ? <span className="review-row-change" data-change-since-review>{changeSummary(run.change_since_review)}</span> : null}
      </span>
      <span className="review-tags">
        <ReviewStatus status={run.status} />
        <RiskBadge risk={run.risk} fixed={run.fixed_risk} />
        <FreshnessPill freshness={freshness} />
        <DeliveryPill verdict={run.delivery_verdict} recommendation={run.delivery_recommendation} />
      </span>
    </>
  );
  return (
    <li className={freshness === "stale" ? "review-row stale" : "review-row"} data-selected={selected ? run.run_id : undefined}>
      {open ? (
        <button type="button" className="review-row-open" data-open-run={run.run_id} aria-current={selected ? "true" : undefined} onClick={() => navigate(detailPrefix + run.run_id + window.location.search)}>
          {body}
        </button>
      ) : (
        <div className="review-row-open">{body}</div>
      )}
      {href !== null ? (
        <a className="review-row-link" data-row-link href={href} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
          {rowLinkLabel(href) + (freshness === "stale" ? CHANGED_SINCE_REVIEW : "")}
          <Icon name="external" size={14} />
        </a>
      ) : null}
    </li>
  );
}

// A row's freshness: the server's word when it gives one, else stale or current from its flag.
function rowFreshness(run) {
  if (run.freshness === "current" || run.freshness === "stale" || run.freshness === "unverified") return run.freshness;
  return run.stale === true ? "stale" : "current";
}

function reviewTime(run) {
  const when = typeof run.generated_at === "string" && UTC_TIME.test(run.generated_at) ? Date.parse(run.generated_at) : NaN;
  return Number.isNaN(when) ? -Infinity : when;
}

function reviewedToday(run, now) {
  const when = validTime(run.generated_at);
  return when !== null && when.getFullYear() === now.getFullYear() && when.getMonth() === now.getMonth() && when.getDate() === now.getDate();
}

// Risk choices go from most to least severe, then "resolved"; anything else follows by name.
const RISK_ORDER = ["critical", "high", "medium", "low", "resolved"];
const riskRank = (value) => (RISK_ORDER.includes(value) ? RISK_ORDER.indexOf(value) : RISK_ORDER.length);
const byRisk = (a, b) => riskRank(a) - riskRank(b) || (a < b ? -1 : a > b ? 1 : 0);

// A review still waits for a person until it is merged, dismissed (closed) or marked reviewed
// (resolved); the list puts those first, and Status: Waiting shows only them.
const REVIEW_DONE = ["merged", "closed", "resolved"];
const reviewWaiting = (status) => !REVIEW_DONE.includes(String(status));
const waitingFirst = (a, b) => (reviewWaiting(a.status) ? 0 : 1) - (reviewWaiting(b.status) ? 0 : 1);

// The list opens on all reviews, or on the waiting ones when the address asks (?status=waiting).
const askedWaiting = () => new URLSearchParams(window.location.search).get("status") === WAITING;
const initialReviewFilters = () => (askedWaiting() ? { status: WAITING } : {});

const REVIEW_FILTERS = [
  ["status", "Status", (run) => String(run.status)],
  ["risk", "Risk", (run) => (run.risk === undefined || run.risk === null ? "" : String(run.risk)), byRisk],
  ["freshness", "Freshness", rowFreshness],
];

// A filter option names its filter, then the value in words ("Status: Merged", "Risk: High"), so a picked
// option still says what it filters; a value the pills do not know is itself in sentence case.
const RISK_WORDS = { resolved: "Fixed" };
const riskWord = (value) => {
  const key = value.trim().toLowerCase();
  return Object.hasOwn(RISK_WORDS, key) ? RISK_WORDS[key] : sentenceWord(key);
};
const FILTER_WORDS = { status: (value) => "Status: " + pillWord(value, sentenceWord(value)), risk: (value) => "Risk: " + riskWord(value), freshness: (value) => "Freshness: " + pillWord(value, sentenceWord(value)) };

// Today's reviews or all of them, newest (or oldest) first, ten to a page; the filters only hide
// rows, so a marker never leaves a row that is shown. A filter, range or sort change starts again
// on the first page.
const REVIEWS_PER_PAGE = 10;

function ReviewList({ runs, detailPrefix = DETAIL_PREFIX, selected = null, onRows = null, showProject = false }) {
  const [chosen, setChosen] = useState(initialReviewFilters);
  const [range, setRange] = useState("all");
  const [order, setOrder] = useState("desc");
  const [page, setPage] = useState(0);
  // While the list itself is shown, a change of address between ?status=waiting and none (a link,
  // Back or Forward) sets the Status filter to match; opening a review changes nothing.
  const waitingAsked = useSyncExternalStore(subscribeToLocation, askedWaiting);
  const asked = useRef(waitingAsked);
  useEffect(() => {
    if (selected !== null || asked.current === waitingAsked) return;
    asked.current = waitingAsked;
    setChosen((now) => ({ ...now, status: waitingAsked ? WAITING : "" }));
    setPage(0);
  }, [waitingAsked, selected]);
  useEffect(() => {
    if (onRows !== null) onRows(runs);
  }, [runs]);
  if (runs.length === 0) {
    return <p>No reviews in the inbox.</p>;
  }
  const now = new Date();
  const today = runs.filter((run) => reviewedToday(run, now));
  const pool = range === "today" ? today : runs;
  const shown = pool
    .filter((run) => REVIEW_FILTERS.every(([key, , read]) => !chosen[key] || (key === "status" && chosen[key] === WAITING ? reviewWaiting(run.status) : read(run) === chosen[key])))
    .sort((a, b) => waitingFirst(a, b) || (order === "desc" ? reviewTime(b) - reviewTime(a) : reviewTime(a) - reviewTime(b)));
  const flip = order === "desc" ? "asc" : "desc";
  const pages = Math.max(1, Math.ceil(shown.length / REVIEWS_PER_PAGE));
  const at = Math.min(page, pages - 1);
  const visible = shown.slice(at * REVIEWS_PER_PAGE, (at + 1) * REVIEWS_PER_PAGE);
  return (
    <div className="review-list card">
      <div className="review-list-head">
        <div className="review-range" role="group" aria-label="Which reviews">
          {[["today", "Today (" + today.length + ")"], ["all", "All"]].map(([id, label]) => (
            <button key={id} type="button" aria-pressed={range === id ? "true" : "false"} data-review-range={id} onClick={() => { setRange(id); setPage(0); }}>
              {label}
            </button>
          ))}
        </div>
        <button type="button" className="sort-toggle" data-review-sort={order} aria-label={order === "desc" ? "Sort by review time: newest first" : "Sort by review time: oldest first"} title={flip === "asc" ? "Show the oldest first" : "Show the newest first"} onClick={() => { setOrder(flip); setPage(0); }}>
          <Icon name={order === "desc" ? "sortDesc" : "sortAsc"} size={18} />
          {order === "desc" ? "Sort: Newest" : "Sort: Oldest"}
        </button>
      </div>
      <div className="filters review-filters" role="group" aria-label="Filter reviews">
        {REVIEW_FILTERS.map(([key, label, read, order]) => (
          <label key={key}>
            <span className="sr-only">{label}</span>
            <select data-filter={key} value={chosen[key] || ""} onChange={(event) => { setChosen({ ...chosen, [key]: event.target.value }); setPage(0); }}>
              {key === "status" ? <option value={WAITING}>{label + ": Waiting"}</option> : null}
              <option value="">{label + ": All"}</option>
              {[...new Set(runs.map(read).filter((value) => value !== ""))].sort(order).map((value) => (
                <option key={value} value={value}>{FILTER_WORDS[key](value)}</option>
              ))}
            </select>
          </label>
        ))}
      </div>
      {shown.length === 0 ? (
        <p className="review-empty">{range === "today" && today.length === 0 ? "No reviews today." : "No reviews match these filters."}</p>
      ) : (
        <ul className="review-rows">
          {visible.map((run) => (
            <ReviewRow key={run.run_id || run.feature} run={run} detailPrefix={detailPrefix} selected={selected !== null && run.run_id === selected} showProject={showProject} />
          ))}
        </ul>
      )}
      <Pager at={at} pages={pages} onPage={setPage} />
    </div>
  );
}

// The server decides; anything it does not clearly call current or stale is unverified.
function freshnessOf(report) {
  return report.freshness === "current" || report.freshness === "stale" ? report.freshness : "unverified";
}

function shortHash(value) {
  return typeof value === "string" && /^[0-9a-f]{4,64}$/i.test(value) ? value : "none";
}

// What a stale review's link says after its usual words: the MR is still the one to open, but it holds
// more than orq reviewed.
const CHANGED_SINCE_REVIEW = " (changed since review)";

// The one-line kind of change the server worked out since the review, or null when it gave none.
function changeSummary(change) {
  return change !== null && typeof change === "object" && typeof change.summary === "string" && change.summary !== "" ? change.summary : null;
}

// The whole of what changed since the review, as text: a merge's conflict-resolution files or that there
// were none, the new commits' subjects and how many files they changed, or the two heads when nothing
// more is known.
function changeText(change) {
  const summary = changeSummary(change);
  if (summary === null) return null;
  const count = (value) => (Number.isInteger(value) ? String(value) : "?");
  if (change.kind === "merge") {
    const files = Array.isArray(change.files) ? change.files.filter((f) => f !== null && typeof f === "object" && typeof f.path === "string") : [];
    return summary + ": " + (files.length === 0 ? "no conflict changes" : files.map((f) => f.path + " (+" + count(f.added) + " -" + count(f.removed) + ")").join(", "));
  }
  if (change.kind === "commits") {
    const subjects = Array.isArray(change.commits) ? change.commits.filter((s) => typeof s === "string") : [];
    const files = Number.isInteger(change.files_changed) ? "; " + change.files_changed + (change.files_changed === 1 ? " file changed" : " files changed") : "";
    return summary + (subjects.length === 0 ? "" : ": " + subjects.join("; ")) + files;
  }
  if (change.kind === "unknown") {
    return summary + " (reviewed: " + shortHash(change.reviewed) + ", now: " + shortHash(change.head) + ")";
  }
  return summary;
}

// Stale names both commits and what changed between them; unverified names only the reviewed one, since
// the head is not known.
function FreshnessBanner({ report, freshness }) {
  if (freshness !== "stale" && freshness !== "unverified") {
    return null;
  }
  const reviewed = shortHash(report.reviewed_head_sha);
  const text = freshness === "stale"
    ? "The provider head has moved since this review (head: " + shortHash(report.provider_head_sha) + ", reviewed: " + reviewed + ")."
    : "The provider head could not be checked against the reviewed commit (reviewed: " + reviewed + ").";
  return (
    <div className={"freshness-banner " + freshness} role="status" data-freshness={freshness}>
      <Icon name="alert" size={20} />
      <div>
        <strong>{freshness === "stale" ? "STALE: this review may be out of date" : "UNVERIFIED: this review could not be checked"}</strong>
        <p>{text}</p>
        {freshness === "stale" && changeText(report.change_since_review) !== null ? <p data-change-since-review>{changeText(report.change_since_review)}</p> : null}
      </div>
    </div>
  );
}

const REPORT_SECTIONS = [
  ["Risks", "risks"],
  ["Files changed", "files"],
  ["Tests", "tests"],
  ["Review rounds", "rounds"],
];

// Who hosts a review link: GitHub, GitLab (gitlab.com or any merge-request path), else its host.
function providerName(href) {
  const url = new URL(href);
  if (url.hostname === "github.com") return "GitHub";
  if (url.hostname === "gitlab.com" || url.pathname.includes("/-/merge_requests/")) return "GitLab";
  return url.hostname;
}

// What the report's link opens: the PR on GitHub, the MR on GitLab, else the review on its host.
function reviewLinkLabel(href) {
  const name = providerName(href);
  return name === "GitHub" ? "Open PR on GitHub" : name === "GitLab" ? "Open MR on GitLab" : "Open review on " + name;
}

// The short form on a list row: "Open PR", "Open MR" or "Open review".
function rowLinkLabel(href) {
  const name = providerName(href);
  return name === "GitHub" ? "Open PR" : name === "GitLab" ? "Open MR" : "Open review";
}

// The structured risks, open ones first by severity, then the fixed ones; a stable sort keeps the
// report's own order within a severity. Anything but an array of objects is not cards.
function sortedRisks(items) {
  const open = (item) => (item.fixed === true ? 1 : 0);
  return items.map((item, index) => ({ item, index })).sort((a, b) => open(a.item) - open(b.item) || riskRank(String(a.item.severity).toLowerCase()) - riskRank(String(b.item.severity).toLowerCase()) || a.index - b.index).map((entry) => entry.item);
}

function hasRiskCards(report) {
  return Array.isArray(report.risk_items) && report.risk_items.length > 0 && report.risk_items.every((item) => item !== null && typeof item === "object");
}

function RiskCard({ item }) {
  const severity = String(item.severity).trim().toLowerCase();
  const fixed = item.fixed === true;
  const href = safeHttpsLink(item.link);
  const place = typeof item.file === "string" && item.file !== "" ? item.file + (Number.isInteger(item.line) ? ":" + item.line : "") : null;
  return (
    <li className={"risk-card" + (fixed ? " risk-card-fixed" : "")} data-risk-card>
      <div className="risk-card-head">
        <StatusPill label={severity === "" ? "Unknown" : severity[0].toUpperCase() + severity.slice(1)} icon="alert" tone={severity === "critical" ? "risk-high" : "risk-" + severity} data-risk-severity />
        <span className="risk-card-state" data-risk-state>{fixed ? "Fixed" : "Open"}</span>
        {typeof item.category === "string" && item.category !== "" ? <span className="risk-card-category" data-risk-category>{item.category}</span> : null}
        {place === null ? null : href !== null ? (
          <a className="risk-card-place" data-risk-place href={href} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer"><code>{place}</code></a>
        ) : (
          <code className="risk-card-place" data-risk-place>{place}</code>
        )}
      </div>
      <div className="risk-card-claim"><Markdown text={String(item.claim)} /></div>
      {typeof item.reasoning === "string" && item.reasoning !== "" ? <div className="risk-card-reasoning"><Markdown text={item.reasoning} /></div> : null}
    </li>
  );
}

// The report beside (or, on a phone, instead of) the list. The row it was opened from, when the
// list has it, gives the feature, status and risk the report itself does not carry.
// actions: where the report's actions are posted and how they are sent, or null for none.
function Detail({ report, row = null, listPath = "/reviews", actions = null }) {
  const freshness = freshnessOf(report);
  const merged = shortHash(report.merged_locally);
  // A current, unverified or stale review keeps the link the server allows (a stale one says it changed
  // since the review); one merged here does not. A report from a server that names no freshness gets none.
  const linkable = freshness === "current" || freshness === "stale" || (freshness === "unverified" && report.freshness === "unverified");
  const href = merged === "none" && linkable && report.link_allowed === true ? safeHttpsLink(report.link) : null;
  const commit = shortHash(report.reviewed_head_sha);
  const status = typeof report.status === "string" ? report.status : row !== null ? String(row.status) : "";
  return (
    <article className="review-report card">
      <div className="review-report-head">
        <button type="button" className="back-arrow back-to-list" data-back="list" onClick={() => navigate(listPath + window.location.search)}>
          <Icon name="arrowLeft" size={22} />
          <span className="sr-only">Back to the list</span>
        </button>
        <h2>{row !== null ? String(row.feature) : "Review report"}</h2>
        <span className="review-tags">
          <FreshnessPill freshness={freshness} />
          {row !== null ? <RiskBadge risk={row.risk} fixed={row.fixed_risk} /> : null}
          {row !== null ? <ReviewStatus status={row.status} /> : null}
        </span>
        {href !== null && (
          <a className="review-provider" href={href} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
            {freshness === "stale" ? rowLinkLabel(href) + CHANGED_SINCE_REVIEW : reviewLinkLabel(href)}
            <Icon name="external" size={16} />
          </a>
        )}
      </div>
      <p className="review-report-sub">
        {commit === "none" ? null : <code title={commit}>{commit.slice(0, 7)}</code>}
        <Generated at={report.generated_at} />
      </p>
      <FreshnessBanner report={report} freshness={freshness} />
      {merged !== "none" ? <p className="review-merged" data-merged-locally={merged}>{"Merged locally at "}<code title={merged}>{merged.slice(0, 7)}</code></p> : null}
      {actions !== null && status !== "" ? <ReviewActions key={status} status={status} head={report.reported_head_sha} {...actions} /> : null}
      {row !== null && typeof row.delivery_recommendation === "string" ? (
        <section className="delivery-review" aria-label="Delivery review">
          <h3>Delivery review</h3>
          <DeliverySummary summary={row.delivery_summary} recommendation={row.delivery_recommendation} reason={row.delivery_recommendation_reason} />
        </section>
      ) : null}
      <section className="review-summary">
        <h3>Summary</h3>
        {(report.summary.length === 0 ? ["none recorded"] : report.summary).map((line, index) => (
          <p key={index}>{line}</p>
        ))}
      </section>
      {REPORT_SECTIONS.map(([title, key]) => (
        <details key={key} className="review-section" open={key === "risks" ? true : undefined}>
          <summary>
            <Icon name="chevronRight" size={16} />
            <span>{title}</span>
            <span className="review-count">{"(" + report[key].length + ")"}</span>
          </summary>
          {key === "risks" && hasRiskCards(report) ? (
            <ul className="risk-cards">
              {sortedRisks(report.risk_items).map((item, index) => (
                <RiskCard key={index} item={item} />
              ))}
            </ul>
          ) : (
            <ul>
              {(report[key].length === 0 ? ["none recorded"] : report[key]).map((line, index) => (
                <li key={index}>{line}</li>
              ))}
            </ul>
          )}
        </details>
      ))}
    </article>
  );
}

// What a person can decide about a review without a PR/MR: mark it reviewed or dismiss it while it
// waits, reopen it once resolved or dismissed; a merged review is settled. Each asks first, and names
// the head the person read, so a newer report is never decided unseen.
const REVIEW_ACTIONS = {
  resolve: ["Mark reviewed", "Mark this review as reviewed?", "primary"],
  dismiss: ["Dismiss", "Dismiss this review? It stops waiting without a merge.", "danger"],
  reopen: ["Reopen", "Reopen this review? It waits for a person again.", "primary"],
};

function ReviewActions({ status, head, path, token, onDone }) {
  const [asking, setAsking] = useState(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const offered = reviewWaiting(status) ? ["resolve", "dismiss"] : status === "resolved" || status === "closed" ? ["reopen"] : [];
  if (offered.length === 0) return null;
  const send = async (action) => {
    setBusy(true);
    let text = "The action could not be completed.";
    try {
      const response = await actionRequest(path + "/" + action, token, { head: typeof head === "string" ? head : null });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        setAsking(null);
        setBusy(false);
        setNote("");
        onDone();
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setAsking(null);
    setBusy(false);
    setNote(text);
  };
  return (
    <div className="review-actions run-action">
      {asking === null
        ? offered.map((action) => (
            <button key={action} type="button" className={toneClass(REVIEW_ACTIONS[action][2])} data-review-action={action} onClick={() => { setNote(""); setAsking(action); }}>
              {REVIEW_ACTIONS[action][0]}
            </button>
          ))
        : <Confirm question={REVIEW_ACTIONS[asking][1]} answer={"Yes, " + REVIEW_ACTIONS[asking][0].toLowerCase()} tone={REVIEW_ACTIONS[asking][2]} busy={busy} onConfirm={() => send(asking)} onCancel={() => setAsking(null)} />}
      {busy ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className="run-action-note error-text">{note}</span> : null}
    </div>
  );
}

// One page for the global inbox and a project's: the list stays mounted beside the report (the
// stylesheet hides it on a phone), so choosing another report never fetches the list again.
// The project list for the reviews picker on the all-projects page. It is read only when the picker
// is first opened, so the inbox loads alone; a list that cannot be read leaves just "All projects".
function useLateProjects(token, wanted) {
  const [projects, setProjects] = useState(null);
  useEffect(() => {
    if (!wanted) return undefined;
    let current = true;
    const controller = new AbortController();
    (async () => {
      try {
        const response = await get(API_PROJECTS, token, controller.signal);
        const list = response.ok ? parseProjects(await response.json()) : null;
        if (current) setProjects(list);
      } catch (failure) {
        if (current) setProjects(null);
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, wanted]);
  return projects;
}

export function ReviewsPage({ token, reloads, onRefresh, api, listPath, open, showProject = false, projectId = null, projects = undefined }) {
  const [rows, setRows] = useState(null);
  const [wanted, setWanted] = useState(false);
  const late = useLateProjects(token, projects === undefined && wanted);
  const path = open === undefined ? null : api + "/" + encodeURIComponent(open);
  const row = rows === null || open === undefined ? null : rows.find((candidate) => candidate.run_id === open) ?? null;
  return (
    <>
      <PageHeader title="Reviews" subtitle="Code reviews and agent reports" onRefresh={onRefresh} />
      {projects === undefined
        ? <ProjectSelect projects={late ?? []} projectId={null} section="reviews" onOpen={() => setWanted(true)} />
        : <ProjectSelect projects={projects} projectId={projectId} section="reviews" />}
      <div className={open === undefined ? "master-detail" : "master-detail has-report"}>
        <div className="master-pane">
          <Loaded key={api} reloads={reloads} token={token} path={api} loading="Loading the review inbox…" parse={parseRuns} draw={(runs) => <ReviewList runs={runs} detailPrefix={listPath + "/"} selected={open === undefined ? null : open} onRows={setRows} showProject={showProject} />} />
        </div>
        {path !== null && (
          <div className="detail-pane">
            <Loaded key={path} reloads={reloads} back={listPath} token={token} path={path} loading="Loading the report…" parse={parseDetail} draw={(report) => <Detail report={report} row={row} listPath={listPath} actions={{ path, token, onDone: onRefresh }} />} />
          </div>
        )}
      </div>
    </>
  );
}
