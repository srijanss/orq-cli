import { useState } from "react";
import { Icon } from "../icons.jsx";

// Whether each step detail was opened or closed, by run, step and kind, kept while the page lives so new
// events (which redraw the steps) never close a detail someone opened; a reload starts them as they start.
const shownDetails = new Map();

// One closed line under a step, with a chevron, that opens its detail in place. Its button is marked
// data-step-<kind>-toggle. `startOpen` is how it is shown until someone opens or closes it, so a run
// that turns failed on a refresh opens the step it failed on.
export function StepDetail({ place, kind, label, startOpen = false, children }) {
  const key = place + "\n" + kind;
  const [choice, setChoice] = useState(() => (shownDetails.has(key) ? shownDetails.get(key) : null));
  const open = choice === null ? startOpen : choice;
  const toggle = () => {
    shownDetails.set(key, !open);
    setChoice(!open);
  };
  return (
    <div className="run-step-undeclared run-step-detail">
      <button type="button" className="link-button run-step-undeclared-toggle" {...{ ["data-step-" + kind + "-toggle"]: "" }} aria-expanded={open ? "true" : "false"} onClick={toggle}>
        <Icon name={open ? "chevronDown" : "chevronRight"} size={14} />
        <span>{label}</span>
      </button>
      {open ? children : null}
    </div>
  );
}
