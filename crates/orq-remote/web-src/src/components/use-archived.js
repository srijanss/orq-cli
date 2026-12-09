// A project's archived features, as the Features pages and the Archived page read them.
import { useEffect, useState } from "react";
import { get, jsonOrNull } from "../api.js";
import { API_PROJECTS } from "../lib/paths.js";

// The features moved out of the ledger into the project's archive, read-only. Null when they cannot be read.
function archivedPath(projectId) {
  return API_PROJECTS + "/" + encodeURIComponent(projectId) + "/features/archived";
}

// { list, failed, retry }: list is null while loading or after a failure; failed says which; a refused token signs out.
export function useArchived(token, projectId, reloads) {
  const [state, setState] = useState({ list: null, failed: false });
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    setState({ list: null, failed: false });
    (async () => {
      try {
        const response = await get(archivedPath(projectId), token, controller.signal);
        if (controller.signal.aborted) return;
        if (response.status === 401) return;
        const body = response.ok ? await jsonOrNull(response) : null;
        if (controller.signal.aborted) return;
        if (body !== null && Array.isArray(body.archived)) setState({ list: body.archived.filter((entry) => entry !== null && typeof entry.name === "string"), failed: false });
        else setState({ list: null, failed: true });
      } catch (unreachable) {
        if (!controller.signal.aborted) setState({ list: null, failed: true });
      }
    })();
    return () => controller.abort();
  }, [token, projectId, reloads, attempt]);
  return { list: state.list, failed: state.failed, retry: () => setAttempt(attempt + 1) };
}
