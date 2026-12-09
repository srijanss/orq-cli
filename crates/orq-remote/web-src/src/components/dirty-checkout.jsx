import { Icon } from "../icons.jsx";
import { dirtyFiles } from "../lib/runs.js";

const DIRTY_SHOWN = 10;

// "Waiting for you" on a run blocked by uncommitted changes in the checkout: what is in the way and the files,
// ten at most; its actions (Resume, and Set aside my changes and merge) are the run's own.
export function DirtyCheckout({ run }) {
  const files = dirtyFiles(run);
  if (files === null) return null;
  const target = typeof run.target_branch === "string" && run.target_branch !== "" ? run.target_branch : "main";
  return (
    <div className="banner waiting-banner" role="status" data-dirty-checkout>
      <Icon name="alert" size={18} />
      <div>
        <strong>Waiting for you</strong>
        <p>{target + " has uncommitted changes to files this run changes"}</p>
        <ul className="dirty-files">
          {files.slice(0, DIRTY_SHOWN).map((file, at) => (
            <li key={at}><code>{file}</code></li>
          ))}
          {files.length > DIRTY_SHOWN ? <li className="muted">{"and " + (files.length - DIRTY_SHOWN) + " more"}</li> : null}
        </ul>
      </div>
    </div>
  );
}
