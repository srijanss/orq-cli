import { Icon } from "../icons.jsx";

// The one pager every paged list uses: where it is, then Previous and Next side by side with their chevrons.
// prev and next are {attrs, onClick} or null when there is no page that way.
export function PagerBar({ status, prev, next, label = "Pagination" }) {
  return (
    <nav className="pager" aria-label={label}>
      <span className="pager-status">{status}</span>
      <span className="pager-buttons">
        <button type="button" {...prev.attrs} disabled={prev.onClick === null} onClick={prev.onClick ?? undefined}><Icon name="chevronLeft" size={16} />Previous</button>
        <button type="button" {...next.attrs} disabled={next.onClick === null} onClick={next.onClick ?? undefined}>Next<Icon name="chevronRight" size={16} /></button>
      </span>
    </nav>
  );
}

// Previous and Next under a list longer than one page.
export function Pager({ at, pages, onPage }) {
  if (pages <= 1) return null;
  return <PagerBar status={"Page " + (at + 1) + " of " + pages} prev={{ attrs: { "data-page-prev": "" }, onClick: at === 0 ? null : () => onPage(at - 1) }} next={{ attrs: { "data-page-next": "" }, onClick: at === pages - 1 ? null : () => onPage(at + 1) }} />;
}
