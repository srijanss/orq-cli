// The Archived page: a project's archived features.
import { useState } from "react";
import { Icon } from "../icons.jsx";
import { isPlainLeftClick, navigate } from "../router.js";
import { FEATURES_PER_PAGE } from "../lib/features.js";
import { featureHref } from "../lib/paths.js";
import { FeatureState } from "../components/feature-state.jsx";
import { PageHeader } from "../components/page-header.jsx";
import { Pager } from "../components/pager.jsx";
import { useArchived } from "../components/use-archived.js";

// The archive's own page: every archived feature, ten to a page with the shared pager, searched by name and
// description. Each row opens the archived feature's read-only page; nothing here changes the ledger.
export function ArchivedPage({ token, projectId, reloads, onRefresh }) {
  const { list: archived, failed, retry } = useArchived(token, projectId, reloads);
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const header = <PageHeader title="Archived" subtitle="The features moved out of the project's ledger, read-only" back={{ path: "/projects/" + encodeURIComponent(projectId) + "/features", label: "Back to the features" }} onRefresh={onRefresh} />;
  if (failed) return <>{header}<p role="alert">The archived features could not be read. <button type="button" data-archived-retry onClick={retry}>Retry</button></p></>;
  if (archived === null) return <>{header}<p>Loading the archived features…</p></>;
  const needle = query.trim().toLowerCase();
  const shown = needle === "" ? archived : archived.filter((entry) => entry.name.toLowerCase().includes(needle) || (typeof entry.description === "string" && entry.description.toLowerCase().includes(needle)));
  const pages = Math.max(1, Math.ceil(shown.length / FEATURES_PER_PAGE));
  const at = Math.min(page, pages - 1);
  const visible = shown.slice(at * FEATURES_PER_PAGE, (at + 1) * FEATURES_PER_PAGE);
  return (
    <>
      {header}
      <div className="archived-page" data-archived-page>
        <label className="search-box">
          <Icon name="search" size={18} />
          <input type="search" data-archived-search aria-label="Search archived features" placeholder="Search archived features" autoComplete="off" spellCheck={false} value={query} onChange={(event) => { setQuery(event.target.value); setPage(0); }} />
        </label>
        {shown.length === 0 ? <p>{archived.length === 0 ? "No features are archived." : "No archived features match."}</p> : (
          <ul className="archived-rows">
            {visible.map((entry) => (
              <li key={entry.name} data-archived-row={entry.name}>
                <a className="feature-link" href={featureHref(projectId, entry.name)} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(featureHref(projectId, entry.name)); } }}>{entry.name}</a>
                <FeatureState status={entry.status} />
              </li>
            ))}
          </ul>
        )}
        <Pager at={at} pages={pages} onPage={setPage} />
      </div>
    </>
  );
}
