import { useEffect } from "react";

// While `active`, Tab and Shift+Tab wrap around inside `box`, so the page under a popup is out of reach.
export function useTabInside(box, active = true) {
  useEffect(() => {
    if (!active) return undefined;
    const keepFocus = (event) => {
      if (event.key !== "Tab" || box.current === null) return;
      const stops = [...box.current.querySelectorAll("button, input, textarea, select, a[href]")].filter((el) => !el.disabled && el.tabIndex >= 0);
      if (stops.length === 0) {
        // Everything inside is off (a send is out): the focus rests on the popup itself.
        event.preventDefault();
        box.current.focus();
        return;
      }
      const first = stops[0];
      const last = stops[stops.length - 1];
      const at = document.activeElement;
      // The popup itself holding the focus (a send moved it there) is an edge both ways.
      const edge = at === box.current || !box.current.contains(at);
      if (event.shiftKey && (at === first || edge)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (at === last || edge)) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener("keydown", keepFocus);
    return () => document.removeEventListener("keydown", keepFocus);
  }, [active]);
}

// A button in the design system's tone: "primary" moves work forward, "danger" ends or throws it away.
export function toneClass(tone) {
  return tone === "primary" ? "primary-button" : tone === "danger" ? "danger-button" : undefined;
}

// A question as its own block: any choices, the sentence, then the answer in the action's tone and Cancel beside it.
// blocked holds back only the answer, such as until a name is typed back, while Cancel stays open. While busy
// (its request is out) both are disabled and the answer says it is busy, so it cannot be sent twice.
export function Confirm({ question, detail = null, answer, tone, busy = false, blocked = false, onConfirm, onCancel, children }) {
  return (
    <div className="confirm" role="group" aria-label={question}>
      {children ? <div className="confirm-fields">{children}</div> : null}
      <p className="confirm-question">{question}{detail !== null ? <span className="confirm-detail muted">{detail}</span> : null}</p>
      <div className="confirm-actions">
        <button type="button" className={toneClass(tone === "danger" ? "danger" : "primary")} data-confirm disabled={busy || blocked} aria-busy={busy ? "true" : undefined} onClick={onConfirm}>{answer}</button>
        <button type="button" data-cancel disabled={busy} onClick={onCancel}>Cancel</button>
      </div>
    </div>
  );
}
