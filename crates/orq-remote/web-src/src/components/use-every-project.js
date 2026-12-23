import { useEffect, useRef, useState } from "react";
import { get } from "../api.js";
import { useAutoRefresh } from "./loaded.jsx";

// Reads one list from every readable project side by side; toRows turns a project's parsed reply
// into rows, and a project that cannot be read is counted (and named in `failed`).
// It reads again with each automatic refresh, keeping the rows it has until the new ones arrive; a project
// that cannot be read keeps the rows it last gave. `read` counts the projects whose rows are held.
export function useEveryProject({ token, projects, reloads, part, parse, toRows }) {
  const [state, setState] = useState({ loading: true, held: new Map(), rows: [], read: 0, unread: 0, failed: [] });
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
      const failed = readable.filter((project, at) => results[at] === null).map((project) => project.id);
      setState((before) => {
        const held = new Map();
        readable.forEach((project, at) => {
          const rows = results[at] ?? before.held.get(project.id);
          if (rows !== undefined) held.set(project.id, rows);
        });
        return { loading: false, held, rows: [...held.values()].flat(), read: held.size, unread: failed.length, failed };
      });
    })();
    return () => {
      current = false;
      controller.abort();
    };
  }, [token, key, reloads, part, attempt]);
  return state;
}
