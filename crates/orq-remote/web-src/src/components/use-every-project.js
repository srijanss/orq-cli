import { useEffect, useRef, useState } from "react";
import { get } from "../api.js";
import { useAutoRefresh } from "./loaded.jsx";

// Reads one list from every readable project side by side; toRows turns a project's parsed reply
// into rows, and a project that cannot be read is counted (and named in `failed`) rather than shown.
// It reads again with each automatic refresh, keeping the rows it has until the new ones arrive.
export function useEveryProject({ token, projects, reloads, part, parse, toRows }) {
  const [state, setState] = useState({ loading: true, rows: [], read: 0, unread: 0, failed: [] });
  const busy = useRef(false);
  const [attempt] = useAutoRefresh(busy);
  const readable = projects.filter((project) => project.available !== false);
  const key = readable.map((project) => project.id).join("\n");
  useEffect(() => {
    let current = true;
    busy.current = true;
    const controller = new AbortController();
    (async () => {
      const results = await Promise.all(readable.map(async (project) => {
        try {
          const response = await get("/api/projects/" + encodeURIComponent(project.id) + "/" + part, token, controller.signal);
          if (response.status === 401) return "signed-out";
          if (!response.ok) return null;
          const parsed = parse(await response.json());
          return parsed === null ? null : toRows(parsed, project);
        } catch (unreadable) {
          return null;
        }
      }));
      if (!current) return;
      busy.current = false;
      if (results.includes("signed-out")) return;
      const read = results.filter((rows) => rows !== null);
      const failed = readable.filter((project, at) => results[at] === null).map((project) => project.id);
      setState({ loading: false, rows: read.flat(), read: read.length, unread: results.length - read.length, failed });
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, key, reloads, part, attempt]);
  return state;
}
