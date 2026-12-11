import { useLayoutEffect, useRef } from "react";
import { Icon } from "../icons.jsx";

// The one pager every paged list uses: where it is, then Previous and Next side by side with their chevrons.
// prev and next are {attrs, onClick} or null when there is no page that way.
export function PagerBar({ status, prev, next, label = "Pagination", bar = undefined }) {
  return (
    <nav className="pager" aria-label={label} ref={bar}>
      <span className="pager-status" aria-live="polite">{status}</span>
      <span className="pager-buttons">
        <button type="button" {...prev.attrs} disabled={prev.onClick === null} onClick={prev.onClick ?? undefined}><Icon name="chevronLeft" size={16} />Previous</button>
        <button type="button" {...next.attrs} disabled={next.onClick === null} onClick={next.onClick ?? undefined}>Next<Icon name="chevronRight" size={16} /></button>
      </span>
    </nav>
  );
}

// The filter bar above a paged list, one per list.
const FILTERS = ".feature-filters, .review-filters, .archived-page > .search-box";

// The filters of the list `pager` is under: in its nearest ancestor that has any.
function filtersAbove(pager) {
  for (let box = pager.parentElement; box !== null; box = box.parentElement) {
    const filters = box.querySelector(FILTERS);
    if (filters !== null) return filters;
  }
  return null;
}

// Previous and Next under a list longer than one page. The page they open starts at its top, so the list's
// filters come back into view; a page changed by a filter or a sort is left where it is.
export function Pager({ at, pages, onPage }) {
  const bar = useRef(null);
  const turned = useRef(false);
  useLayoutEffect(() => {
    if (!turned.current) return;
    turned.current = false;
    if (bar.current !== null) filtersAbove(bar.current)?.scrollIntoView({ block: "nearest" });
  }, [at]);
  if (pages <= 1) return null;
  const turnTo = (page) => () => {
    turned.current = true;
    onPage(page);
  };
  return <PagerBar bar={bar} status={"Page " + (at + 1) + " of " + pages} prev={{ attrs: { "data-page-prev": "" }, onClick: at === 0 ? null : turnTo(at - 1) }} next={{ attrs: { "data-page-next": "" }, onClick: at === pages - 1 ? null : turnTo(at + 1) }} />;
}
