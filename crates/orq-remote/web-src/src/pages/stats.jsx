// The Stats page.
import { get } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { API_PROJECTS } from "../lib/paths.js";
import { parseProjects } from "../lib/projects.js";
import { Loaded } from "../components/loaded.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { ProjectSelect } from "../components/project-select.jsx";

// The Stats page: how runs went over the last 7, 30 or 90 days, for every project or the chosen one.
const STATS_WINDOWS = [7, 30, 90];

// The window the address asks for (?days=), 7 when it names none the page offers.
function statsDays() {
  const asked = Number(new URLSearchParams(window.location.search).get("days"));
  return STATS_WINDOWS.includes(asked) ? asked : 7;
}

// A figure as the server sends it ({count, runs, link}), or null when it is not one.
function statsFigure(value) {
  if (value === null || typeof value !== "object" || !Number.isFinite(value.count)) return null;
  return { count: value.count, link: typeof value.link === "string" && value.link.startsWith("/") ? value.link : null };
}

function parseStats(data) {
  if (data === null || typeof data !== "object" || data.outcomes === null || typeof data.outcomes !== "object") return null;
  const list = (value) => (Array.isArray(value) ? value.filter((row) => row !== null && typeof row === "object" && statsFigure(row) !== null) : []);
  const tokens = data.tokens !== null && typeof data.tokens === "object" ? data.tokens : {};
  return {
    outcomes: data.outcomes,
    first_try: data.first_try ?? null,
    failures_by_stage: list(data.failures_by_stage),
    stage_times: list(data.stage_times),
    gate_fix_attempts: list(data.gate_fix_attempts),
    review_wait: data.review_wait ?? null,
    review_waiting: data.review_waiting ?? null,
    tokens: { by_project: list(tokens.by_project), by_model: list(tokens.by_model), no_data: tokens.no_data ?? null },
  };
}

// "implement_and_review" as "Implement and review".
function stageLabel(stage) {
  const words = String(stage ?? "").replace(/_/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function durationLabel(secs) {
  if (!Number.isFinite(secs)) return "–";
  if (secs < 60) return Math.round(secs) + "s";
  if (secs < 3600) return Math.round(secs / 60) + "m";
  const hours = Math.floor(secs / 3600);
  const minutes = Math.round((secs % 3600) / 60);
  return minutes === 0 ? hours + "h" : hours + "h " + minutes + "m";
}

function tokensLabel(count) {
  if (!Number.isFinite(count)) return "0";
  if (count >= 1e6) return (count / 1e6).toFixed(1).replace(/\.0$/, "") + "M";
  if (count >= 1e3) return (count / 1e3).toFixed(1).replace(/\.0$/, "") + "k";
  return String(count);
}

// Why the Runs card counts runs its links leave out: a discarded run's records are gone.
function unlistedNote(unlisted) {
  if (!Number.isInteger(unlisted) || unlisted <= 0) return null;
  const runs = unlisted === 1 ? "1 discarded run is" : unlisted + " discarded runs are";
  return <p className="muted">{runs + " counted but can't be opened: " + (unlisted === 1 ? "its" : "their") + " records are gone."}</p>;
}

// A number that opens the Runs list filtered to the runs it counts; a figure of no runs is plain text.
function FigureLink({ figure, children = null, className = "stat-figure" }) {
  const shown = children ?? String(figure?.count ?? 0);
  const parsed = statsFigure(figure);
  if (parsed === null || parsed.count === 0 || parsed.link === null) return <span className={className}>{shown}</span>;
  return (
    <a className={className + " stat-figure-link"} href={parsed.link} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(parsed.link); } }}>
      {shown}
    </a>
  );
}

// One row of a chart: its label, a bar as long as its share of the largest, and its figure.
function StatBar({ label, value, max, figure, shown = null }) {
  const width = max > 0 ? Math.max(2, Math.round((value / max) * 100)) : 0;
  return (
    <li className="stat-bar-row">
      <span className="stat-bar-label">{label}</span>
      <span className="stat-bar" aria-hidden="true"><span className="stat-bar-fill" style={{ width: width + "%" }} /></span>
      <FigureLink figure={figure}>{shown}</FigureLink>
    </li>
  );
}

function StatsCard({ title, children, wide = false }) {
  return (
    <section className={"card stats-card" + (wide ? " stats-card-wide" : "")}>
      <h2 className="stats-card-title">{title}</h2>
      {children}
    </section>
  );
}

function TokenTable({ rows, name }) {
  if (rows.length === 0) return <p className="muted">No session recorded its usage.</p>;
  const max = Math.max(...rows.map((row) => row.input_tokens + row.output_tokens));
  return (
    <ul className="stat-bars">
      {rows.map((row) => (
        <li key={row[name]} className="stat-bar-row stat-token-row">
          <span className="stat-bar-label">{row[name]}</span>
          <span className="stat-bar" aria-hidden="true"><span className="stat-bar-fill" style={{ width: (max > 0 ? Math.max(2, Math.round(((row.input_tokens + row.output_tokens) / max) * 100)) : 0) + "%" }} /></span>
          <span className="stat-token-figures">
            <FigureLink figure={row}>{tokensLabel(row.input_tokens) + " in · " + tokensLabel(row.output_tokens) + " out"}</FigureLink>
            <span className="muted">{tokensLabel(row.cache_read_tokens) + " cache read · " + tokensLabel(row.cache_write_tokens) + " cache write"}</span>
          </span>
        </li>
      ))}
    </ul>
  );
}

function StatsView({ stats }) {
  const { outcomes, first_try: firstTry, review_wait: wait } = stats;
  const delivered = firstTry?.of ?? 0;
  const share = delivered > 0 ? Math.round(((firstTry?.count ?? 0) / delivered) * 100) + "%" : "–";
  const most = (rows) => Math.max(0, ...rows.map((row) => row.count));
  const slowest = Math.max(0, ...stats.stage_times.map((row) => row.p90_secs ?? 0));
  return (
    <div className="stats-grid">
      <StatsCard title="Runs">
        <dl className="stats-outcomes">
          {[["Started", outcomes.started], ["Delivered", outcomes.delivered], ["Failed", outcomes.failed], ["Discarded", outcomes.discarded]].map(([label, figure]) => (
            <div key={label} className="stats-outcome">
              <dt className="muted">{label}</dt>
              <dd><FigureLink figure={figure} /></dd>
            </div>
          ))}
        </dl>
        {unlistedNote(outcomes.started?.unlisted)}
      </StatsCard>
      <StatsCard title="First-try success">
        <p className="stats-headline">{share}</p>
        <p className="muted"><FigureLink figure={firstTry} /> of {delivered} delivered, with no gate fix or review-again</p>
      </StatsCard>
      <StatsCard title="Review wait">
        <p className="stats-headline">{durationLabel(wait?.median_secs)}</p>
        <p className="muted">median, {durationLabel(wait?.p90_secs)} at the 90th percentile, over <FigureLink figure={wait} /> reviews</p>
        <p className="muted"><FigureLink figure={stats.review_waiting} /> still waiting</p>
      </StatsCard>
      <StatsCard title="Failures by stage">
        {stats.failures_by_stage.length === 0 ? <p className="muted">No run failed.</p> : (
          <ul className="stat-bars">{stats.failures_by_stage.map((row) => <StatBar key={row.stage} label={stageLabel(row.stage)} value={row.count} max={most(stats.failures_by_stage)} figure={row} />)}</ul>
        )}
      </StatsCard>
      <StatsCard title="Gate-fix attempts per run">
        {stats.gate_fix_attempts.length === 0 ? <p className="muted">No runs.</p> : (
          <ul className="stat-bars">{stats.gate_fix_attempts.map((row) => <StatBar key={row.attempts} label={row.attempts === 1 ? "1 attempt" : row.attempts + " attempts"} value={row.count} max={most(stats.gate_fix_attempts)} figure={row} />)}</ul>
        )}
      </StatsCard>
      <StatsCard title="Time per stage" wide>
        {stats.stage_times.length === 0 ? <p className="muted">No stage finished.</p> : (
          <ul className="stat-bars">{stats.stage_times.map((row) => <StatBar key={row.stage} label={stageLabel(row.stage)} value={row.p90_secs ?? 0} max={slowest} figure={row} shown={durationLabel(row.median_secs) + " median · " + durationLabel(row.p90_secs) + " p90"} />)}</ul>
        )}
      </StatsCard>
      <StatsCard title="Tokens by project" wide>
        <TokenTable rows={stats.tokens.by_project} name="project" />
      </StatsCard>
      <StatsCard title="Tokens by model" wide>
        <TokenTable rows={stats.tokens.by_model} name="model" />
        {(stats.tokens.no_data?.count ?? 0) > 0 ? <p className="muted"><FigureLink figure={stats.tokens.no_data} /> runs recorded no usage: no data, not zero.</p> : null}
      </StatsCard>
    </div>
  );
}

// The 7, 30 and 90 day choices, each a link to the same page over that window.
function StatsWindows({ base, days }) {
  return (
    <nav className="stats-windows" aria-label="Window">
      {STATS_WINDOWS.map((choice) => {
        const href = base + "?days=" + choice;
        return (
          <a key={choice} href={href} className={"stats-window" + (choice === days ? " is-current" : "")} aria-current={choice === days ? "page" : undefined} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>
            {choice} days
          </a>
        );
      })}
    </nav>
  );
}

export function StatsPage({ token, projectId, projects, reloads, onRefresh }) {
  const days = statsDays();
  const base = projectId === null ? "/stats" : "/projects/" + encodeURIComponent(projectId) + "/stats";
  const api = "/api/stats?days=" + days + (projectId === null ? "" : "&project=" + encodeURIComponent(projectId));
  return (
    <Loaded key={api} reloads={reloads} header={() => (
      <>
        <PageHeader title="Stats" subtitle={projectId === null ? "How runs went across every project" : "How this project's runs went"} onRefresh={onRefresh} />
        <div className="stats-controls">
          <ProjectSelect projects={projects ?? []} projectId={projectId} section="stats" />
          <StatsWindows base={base} days={days} />
        </div>
      </>
    )} token={token} path={api} loading="Loading the stats…" parse={parseStats} draw={(stats) => <StatsView stats={stats} />} />
  );
}

// The Stats page across every project, once the projects for the picker are read.
export function AllStatsPage({ token, reloads, onRefresh }) {
  return (
    <Loaded key={API_PROJECTS} reloads={reloads} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseProjects} draw={(projects) => <StatsPage token={token} projectId={null} projects={projects} reloads={reloads} onRefresh={onRefresh} />} />
  );
}
