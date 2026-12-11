import { useSyncExternalStore } from "react";
import { Icon } from "../icons.jsx";
import { navigate } from "../router.js";
import { usePageRefresh, usePhone } from "../shell.jsx";
import { connection, subscribeToConnection } from "../lib/connection.js";

function refreshButton(onRefresh) {
  return onRefresh ? (
    <button type="button" className="icon-button" data-refresh aria-label="Refresh" title="Refresh" onClick={onRefresh}>
      <Icon name="refresh" />
    </button>
  ) : null;
}

// The right side of every page's first row: whether the server answered the last request, and when
// it last did. Nothing is shown until the first answer (or failure) after signing in.
function ConnectionStatus() {
  const known = useSyncExternalStore(subscribeToConnection, () => connection);
  if (known === null) return null;
  const when = new Date(known.checked);
  return (
    <>
      <p className={known.online ? "connection" : "connection offline"}>
        <span className="dot" aria-hidden="true" />
        {known.online ? "Connected" : "Disconnected"}
      </p>
      <span className="last-updated" title={when.toLocaleString()}>
        Last updated: <time dateTime={known.checked}>{when.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}</time>
      </span>
    </>
  );
}

// On a phone the page's Refresh sits in the top bar instead of here. With `actions`, the header keeps an
// empty place for the page's own actions, such as project settings' Edit, which the page draws into. `badge` is
// null until there is one to show: the title then already has its place beside it, so the one that comes does not
// draw the title anew and lose the focus a page change put on it.
export function PageHeader({ title, subtitle, onRefresh, badge = undefined, back = null, actions = false }) {
  const phone = usePhone();
  usePageRefresh(phone ? onRefresh : null);
  const heading = <h1 tabIndex={-1}>{title}</h1>;
  return (
    <header className="page-header">
      <div className={back === null ? undefined : "has-back"}>
        {back !== null ? (
          <button type="button" className="back-arrow" data-back="page" onClick={() => navigate(back.path)}>
            <Icon name="arrowLeft" size={22} />
            <span className="sr-only">{back.label}</span>
          </button>
        ) : null}
        {badge === undefined ? heading : <div className="page-title">{heading}{badge}</div>}
        <p className="subtitle">{subtitle}</p>
      </div>
      <div className="header-status">
        <ConnectionStatus />
        {phone ? null : refreshButton(onRefresh)}
        {actions ? <div className="page-header-actions" data-page-actions /> : null}
      </div>
    </header>
  );
}
