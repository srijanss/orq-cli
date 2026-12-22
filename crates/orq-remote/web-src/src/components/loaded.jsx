import { Fragment, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Badge } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { get } from "../api.js";
import { navigate, replaceArrivedPage } from "../router.js";
import { reportConnection } from "../lib/connection.js";
import { Moment } from "./moment.jsx";

// Reads one page of data. Only a refused token (401) asks for the token again. A server
// that cannot be reached shows a Disconnected banner, any other failed or unreadable reply an
// error banner, both with a retry and both keeping what was already loaded, marked Outdated.
// 404 and 403 give the same generic Not found screen. A slow answer for a page that is no
// longer showing is dropped.

export function NotFound({ back = "/dashboard", title = "Not found" }) {
  const heading = useRef(null);
  useLayoutEffect(() => replaceArrivedPage(heading.current), []);
  return (
    <div className="card not-found">
      <h2 ref={heading} tabIndex={-1}>{title}</h2>
      <p>This page does not exist or is not available to you.</p>
      <button type="button" onClick={() => navigate(back)}>
        {back === "/dashboard" ? "Back to the dashboard" : "Back to the list"}
      </button>
    </div>
  );
}

const REFRESH_MS = 30000;

function checkedTime() {
  return new Date().toISOString().replace(/\.\d+Z$/, "Z");
}

// A count that goes up about every 30 seconds, and as soon as the tab is shown again, to ask once
// more; a hidden tab is left alone, and so is a request still waiting (`busy`). Leaving the page stops it.
export function useAutoRefresh(busy) {
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const refresh = () => {
      if (document.visibilityState === "visible" && !busy.current) setAttempt((count) => count + 1);
    };
    const timer = setInterval(refresh, REFRESH_MS);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, []);
  return [attempt, setAttempt];
}

export function Loaded({ token, path, loading, parse, draw, reloads = 0, header = null, back = "/dashboard" }) {
  const [state, setState] = useState({ kind: "loading", data: null });
  // True while a request of this page is waiting, so a refresh never starts on top of it.
  const busy = useRef(false);
  const [attempt, setAttempt] = useAutoRefresh(busy);
  useEffect(() => {
    let current = true;
    busy.current = true;
    // Leaving the page (or asking again) cancels the request, so nothing outlives its screen.
    const controller = new AbortController();
    const fail = (kind) => {
      const checked = checkedTime();
      if (kind === "disconnected") reportConnection({ online: false, checked });
      setState((previous) => ({ kind, data: previous.data, checked }));
    };
    setState((previous) => (previous.data === null ? { kind: "loading", data: null } : previous));
    (async () => {
      try {
        const response = await get(path, token, controller.signal);
        if (!current) return;
        if (response.status === 401) return;
        if (response.status === 404 || response.status === 403) {
          setState({ kind: "notfound", data: null });
          return;
        }
        if (!response.ok) {
          fail("error");
          return;
        }
        let data = null;
        try {
          data = parse(await response.json());
        } catch (unreadable) {
          data = null;
        }
        if (!current) return;
        if (data === null) fail("error");
        else {
          const checked = checkedTime();
          reportConnection({ online: true, checked });
          setState({ kind: "ready", data, checked });
        }
      } catch (failure) {
        if (current) fail("disconnected");
      } finally {
        if (current) busy.current = false;
      }
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, path, attempt, reloads]);
  const body = (() => {
  if (state.kind === "notfound") {
    return <NotFound back={back} />;
  }
  if (state.kind === "loading") {
    return (
      <div className="skeleton" role="status" aria-busy="true">
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="skeleton-bar" aria-hidden="true" />
        <span className="sr-only">{loading}</span>
      </div>
    );
  }
  if (state.kind === "ready") {
    return (
      <>
        <Fragment key="data">{draw(state.data)}</Fragment>
      </>
    );
  }
  return (
    <>
      <div className="banner error-banner" role="alert">
        <Icon name="alert" size={18} />
        {state.kind === "disconnected" ? <p>Disconnected. Last checked <Moment at={state.checked} /></p> : <p>This page could not be read just now.</p>}
        {state.data !== null ? <Badge kind="freshness-outdated" /> : null}
        <button type="button" onClick={() => setAttempt(attempt + 1)}>
          Try again
        </button>
      </div>
      {state.data !== null ? <Fragment key="data">{draw(state.data)}</Fragment> : null}
    </>
  );
  })();
  return header !== null ? <>{header(state)}{body}</> : body;
}
