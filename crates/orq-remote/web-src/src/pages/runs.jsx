// The Orchestrations pages: the runs list of a project's Runs tab and the list across every project.
import { useEffect, useMemo, useState } from "react";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { isPlainLeftClick, navigate } from "../router.js";
import { API_PROJECTS, RUN_ID, runHref } from "../lib/paths.js";
import { parseProjects, projectLabel } from "../lib/projects.js";
import { DELIVERED, endingReasonOf, parseOrchestrations } from "../lib/runs.js";
import { whenOf } from "../lib/time.js";
import { DirtyCheckout } from "../components/dirty-checkout.jsx";
import { GroupAt } from "../components/design.jsx";
import { FeatureLink } from "../components/feature-state.jsx";
import { FrontendBadge, KindFilter, matchesKind, useKindFilter } from "../components/kind-filter.jsx";
import { Loaded } from "../components/loaded.jsx";
import { Moment } from "../components/moment.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { Pager } from "../components/pager.jsx";
import { ProjectSelect } from "../components/project-select.jsx";
import { RowActions } from "../components/row-actions.jsx";
import { RUN_STATES, RunState, shownState } from "../components/run-state.jsx";
import { useEveryProject } from "../components/use-every-project.js";

// The states a run is shown in, needs-attention first, as the state filter offers them.
const STATE_ORDER = ["running", "accepting", "pause_requested", "paused", "needs_review", "blocked", "design_files_needed", "failed", "completed", "resumed"];

// By when each run last moved (its update, else its start), newest first or oldest first. The sort
// is stable, so runs with the same time keep the server's order.
function byUpdated(runs, order) {
  const when = (run) => whenOf(run.updated_at ?? run.started_at ?? null);
  return [...runs].sort((a, b) => (order === "asc" ? when(a) - when(b) : when(b) - when(a)));
}

// How a finished run was delivered, as the quiet line under its pill in the list, or null when it is
// not finished or the page does not know how.
function endingOf(run) {
  if (run.state === "merged") return "merged by hand";
  if (run.state === "resumed") return typeof run.resumed_as === "string" ? "continued as " + run.resumed_as : null;
  return run.state === "completed" && typeof run.ending === "string" && Object.hasOwn(DELIVERED, run.ending) ? DELIVERED[run.ending].toLowerCase() : null;
}

// The pill beside the Orchestrations title: how many of the listed runs are running now.
export function runningBadge(rows) {
  if (!Array.isArray(rows)) return null;
  const running = rows.filter((run) => run.state === "running").length;
  return <StatusPill kind="running" label={running + " running"} className="running-badge" data-running-count />;
}

// The runs as a table, the server's order (newest first) or grouped by state when asked. Search,
// state and stage narrow it; the count beside the Run header follows them.
const RUNS_PER_PAGE = 10;

export function OrchestrationList({ runs, control = null, projectId = null, showProject = false }) {
  const [query, setQuery] = useState("");
  const [state, setState] = useState("all");
  const [stage, setStage] = useState("all");
  const [sort, setSort] = useState("desc");
  const [page, setPage] = useState(0);
  const [kind, setKind] = useKindFilter();
  if (runs.length === 0) {
    return <p>{showProject ? "No runs in any project yet." : "No runs in this project yet."}</p>;
  }
  const projectOf = (run) => run.projectId ?? projectId;
  const controlOf = (run) => (run.control === undefined ? control : run.control);
  const known = (run) => Object.hasOwn(RUN_STATES, shownState(run.state));
  const states = STATE_ORDER;
  const stages = [...new Set(runs.map((run) => run.stage).filter((name) => name))];
  const needle = query.trim().toLowerCase();
  const matches = runs.filter((run) => (state === "all" || (state === "unknown" ? !known(run) : shownState(run.state) === state)) && (stage === "all" || run.stage === stage) && matchesKind(kind, run.feature_kind) && (run.feature.toLowerCase().includes(needle) || run.run_id.toLowerCase().includes(needle)));
  const shown = byUpdated(matches, sort);
  const pages = Math.max(1, Math.ceil(shown.length / RUNS_PER_PAGE));
  const at = Math.min(page, pages - 1);
  const visible = shown.slice(at * RUNS_PER_PAGE, (at + 1) * RUNS_PER_PAGE);
  const choose = (set) => (event) => {
    set(event.target.value);
    setPage(0);
  };
  const actions = runs.some((run) => controlOf(run) !== null && CONTROLLED.includes(run.state));
  return (
    <>
      <div className="feature-filters run-filters">
        <label className="search-box">
          <Icon name="search" size={18} />
          <input type="search" data-run-search aria-label="Search runs" placeholder="Search runs" autoComplete="off" spellCheck={false} value={query} onChange={choose(setQuery)} />
        </label>
        <select data-run-state aria-label="State" value={state} onChange={choose(setState)}>
          <option value="all">State: All</option>
          {states.map((name) => <option key={name} value={name}>{RUN_STATES[name]}</option>)}
          {runs.some((run) => !known(run)) ? <option value="unknown">Unknown</option> : null}
        </select>
        <select data-run-stage aria-label="Stage" value={stage} onChange={choose(setStage)}>
          <option value="all">Stage: All</option>
          {stages.map((name) => <option key={name} value={name}>{name}</option>)}
        </select>
        <KindFilter attribute="data-run-kind" value={kind} onChange={(next) => { setKind(next); setPage(0); }} />
        <button type="button" className="sort-toggle" data-run-sort={sort} aria-label={sort === "desc" ? "Sort by updated: newest first" : "Sort by updated: oldest first"} title={sort === "desc" ? "Newest first" : "Oldest first"} onClick={() => {
          setSort(sort === "desc" ? "asc" : "desc");
          setPage(0);
        }}>
          <Icon name={sort === "desc" ? "sortDesc" : "sortAsc"} size={18} />
          <span aria-hidden="true">Updated</span>
        </button>
      </div>
      {shown.length === 0 ? <p>No runs match the filters.</p> : (
        <div className="feature-table-wrap">
          <table className="feature-table run-table">
            <thead>
              <tr>
                <th scope="col">Run <span className="feature-count" data-run-count>{shown.length}</span></th>
                <th scope="col">State</th>
                <th scope="col">Stage</th>
                <th scope="col" aria-sort={sort === "desc" ? "descending" : "ascending"}>Updated</th>
                {actions ? <th scope="col"><span className="sr-only">Actions</span></th> : null}
              </tr>
            </thead>
            <tbody>
              {visible.map((run) => (
                <tr key={projectOf(run) + "/" + run.run_id} className="run-row">
                  <td>
                    {RUN_ID.test(run.run_id) ? <button type="button" className="feature-link run-open" data-open={run.run_id} onClick={() => navigate(runHref(projectOf(run), run.run_id))}>{run.feature}</button> : <span className="run-open">{run.feature}</span>}
                    <FrontendBadge kind={run.feature_kind} />
                    <span className="run-id">{run.run_id + (run.target_branch ? " into " + run.target_branch : "") + (showProject ? " · " + run.projectName : "")}</span>
                    <GroupAt run={run} />
                    {run.kind === "plan" || projectOf(run) === null ? null : <FeatureLink className="run-feature-link" projectId={projectOf(run)} name={run.feature}>Feature</FeatureLink>}
                  </td>
                  <td>
                    <RunState state={run.state} />
                    {endingOf(run) === null ? null : <div className="run-ending muted" data-run-ending>{endingOf(run)}</div>}
                    <EndingFirst run={run} />
                    {run.unattended === true ? <div className="run-ending muted" data-run-unattended>Unattended (queue)</div> : null}
                    {run.kind === "plan" ? <StatusPill kind="draft" label="Draft with orq" data-run-plan /> : null}
                    <DirtyCheckout run={run} />
                  </td>
                  <td>{run.stage ? <span className="run-stage">{run.stage}</span> : <span className="muted" aria-label="No stage">–</span>}</td>
                  <td><Moment at={run.updated_at} /></td>
                  {actions ? (
                    <td>
                      <RowActions run={run} control={controlOf(run)} menu />
                    </td>
                  ) : null}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Pager at={at} pages={pages} onPage={setPage} />
    </>
  );
}

// The run states that have an action.
const CONTROLLED = ["running", "pause_requested", "paused", "failed", "blocked", "needs_review", "design_files_needed", "merged"];
// The first sentence of a text: up to the first full stop, question or exclamation mark followed by a space or the
// end, so a dot inside a file name does not end it; the whole text when it has none.
function firstSentence(text) {
  const found = /^[\s\S]*?[.!?](?=\s|$)/.exec(text);
  return (found === null ? text : found[0]).trim();
}

// Under a blocked or failed run's pill in the list: the first sentence of why it ended, on one line, the whole
// reason on hover.
function EndingFirst({ run }) {
  const reason = endingReasonOf(run);
  if (reason === null) return null;
  return <div className="run-ending error-text" data-ending-first title={reason} style={{ maxWidth: "24rem", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{firstSentence(reason)}</div>;
}

// Every readable project's runs, read side by side and merged into one list, newest first. The
// rows are handed up so the header can count the running ones.
function AllOrchestrations({ token, projects, reloads, onRefresh, onRows }) {
  const toRows = (parsed, project) => {
    const control = parsed.actions ? { token, projectId: project.id, onDone: onRefresh } : null;
    return parsed.rows.map((run) => ({ ...run, projectId: project.id, projectName: projectLabel(project), control }));
  };
  const state = useEveryProject({ token, projects, reloads, part: "runs" + runsFilter(), parse: parseOrchestrations, toRows });
  const when = (run) => whenOf(run.updated_at ?? null);
  const rows = useMemo(() => [...state.rows].sort((a, b) => when(b) - when(a)), [state.rows]);
  // With no project read there is nothing to count or list: "0 running" and "No runs" would claim what nobody knows.
  const unknown = state.read === 0 && state.unread > 0;
  useEffect(() => {
    if (!state.loading) onRows(unknown ? null : rows);
  }, [state.loading, rows, unknown]);
  if (state.loading) {
    return (
      <div className="skeleton" role="status" aria-busy="true">
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="sr-only">Loading the runs…</span>
      </div>
    );
  }
  return (
    <>
      {state.unread > 0 ? <p className="banner error-banner" role="alert"><Icon name="alert" size={18} />{state.unread === 1 ? "One project could not be read." : state.unread + " projects could not be read."}</p> : null}
      {unknown ? null : <OrchestrationList runs={rows} showProject />}
    </>
  );
}

// The Orchestrations page across every project: the header, the project picker, and the merged runs.
export function AllOrchestrationsPage({ token, reloads, onRefresh }) {
  const [rows, setRows] = useState(null);
  return (
    <Loaded key={API_PROJECTS} reloads={reloads} header={(state) => <PageHeader title="Orchestrations" subtitle="Runs and pipeline executions across every project" badge={runningBadge(rows)} onRefresh={onRefresh} />} token={token} path={API_PROJECTS} loading="Loading the projects…" parse={parseProjects} draw={(projects) => (
      <>
        <ProjectSelect projects={projects} projectId={null} section="orchestrations" />
        <RunsFilterNote />
        <AllOrchestrations token={token} projects={projects} reloads={reloads} onRefresh={onRefresh} onRows={setRows} />
      </>
    )} />
  );
}

// The runs a Stats figure counts (?runs=a,b), as the runs API's filter, or "" for every run.
export function runsFilter() {
  const asked = new URLSearchParams(window.location.search).get("runs");
  if (asked === null) return "";
  const ids = asked.split(",").filter((id) => RUN_ID.test(id));
  return ids.length === 0 ? "" : "?runs=" + ids.join(",");
}

// Over a Runs list a Stats figure opened: that it lists only those runs, and the way back to all of them.
export function RunsFilterNote() {
  if (runsFilter() === "") return null;
  const all = window.location.pathname;
  return (
    <p className="banner runs-filter-note" data-runs-filter>
      Only the runs a Stats figure counts.
      <a href={all} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(all); } }}>Show every run</a>
    </p>
  );
}

