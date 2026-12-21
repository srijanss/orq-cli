import { createContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "../icons.jsx";
import { usePhone } from "../shell.jsx";
import { toneClass } from "./dialogs.jsx";

// Set inside an open-able ⋯ menu (a wide screen): { anchor } is its ⋯ button, which a question one of its items
// asks floats at. Null anywhere else, a phone's row included.
export const MenuContext = createContext(null);

// A ⋯ menu's item: a plain row, its label in the danger text colour for an action that ends or throws work
// away; elsewhere the button in its tone.
export function itemProps(inMenu, tone) {
  if (inMenu === null) return { className: toneClass(tone) };
  return { role: "menuitem", className: "menu-item" + (tone === "danger" ? " menu-item-danger" : "") };
}

// A ⋯ button that opens its actions next to it, placed against the window (see placeMenu) so the run table's
// sideways scroll cannot cut them or a question they ask off. It is a menu of plain rows: focus moves to the first
// on opening, Up/Down move (round the ends), Home/End jump, and Escape, Tab or a press elsewhere close it, the keys
// putting focus back on ⋯. A question an item asks floats at ⋯ (MenuContext). On a phone the stylesheet lays the
// actions in the row instead, as buttons. The actions stay mounted while it is closed.
export function MoreMenu({ label, children }) {
  const [open, setOpen] = useState(false);
  const phone = usePhone();
  const box = useRef(null);
  const toggle = useRef(null);
  const menu = useRef(null);
  const items = () => (menu.current === null ? [] : [...menu.current.querySelectorAll("[role=menuitem]:not([disabled])")]);
  const shut = () => {
    setOpen(false);
    if (toggle.current !== null) toggle.current.focus();
  };
  useOnlyOpen(open, () => setOpen(false));
  useAnchored(open, toggle, menu);
  useEffect(() => {
    if (!open) return undefined;
    const first = items()[0];
    if (first !== undefined) first.focus();
    const onKeyDown = (event) => {
      if (event.key === "Escape") shut();
    };
    const onPress = (event) => {
      if (box.current && !box.current.contains(event.target)) setOpen(false);
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPress);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPress);
    };
  }, [open]);
  const onMenuKeyDown = (event) => {
    // A question an item asks is drawn elsewhere (a portal) but its keys still bubble here: they are its own.
    if (menu.current === null || !menu.current.contains(event.target)) return;
    if (event.key === "Tab") {
      event.preventDefault();
      shut();
      return;
    }
    const all = items();
    if (all.length === 0) return;
    const at = all.indexOf(document.activeElement);
    let next = null;
    if (event.key === "ArrowDown") next = all[(at + 1) % all.length];
    else if (event.key === "ArrowUp") next = all[at <= 0 ? all.length - 1 : at - 1];
    else if (event.key === "Home") next = all[0];
    else if (event.key === "End") next = all[all.length - 1];
    if (next === null) return;
    event.preventDefault();
    next.focus();
  };
  return (
    <span className={"run-more" + (open ? " open" : "")} ref={box}>
      <button type="button" ref={toggle} className="run-more-toggle" data-run-more aria-label={label} title="More actions" aria-haspopup="menu" aria-expanded={open ? "true" : "false"} onClick={() => setOpen(!open)}><Icon name="dots" size={18} /></button>
      <span className="run-more-menu" ref={menu} role={phone ? undefined : "menu"} aria-label={phone ? undefined : label} onKeyDown={phone ? undefined : onMenuKeyDown}>
        <MenuContext.Provider value={phone ? null : { anchor: toggle }}>{children}</MenuContext.Provider>
      </span>
    </span>
  );
}

// The ⋯ menu or floating question open now, as a ref to what closes it: opening another closes it first, so
// only one is ever open.
let openPopup = null;
function useOnlyOpen(open, close) {
  const closer = useRef(close);
  closer.current = close;
  useEffect(() => {
    if (!open) return undefined;
    if (openPopup !== null && openPopup !== closer) openPopup.current();
    openPopup = closer;
    return () => {
      if (openPopup === closer) openPopup = null;
    };
  }, [open]);
}

// Keeps the fixed element `floating` at its `anchor` button while `open` (see placeMenu). It is measured at the
// window's top left: an auto-width fixed element shrinks to the room on its right, so only there is it its own
// width, whatever its place or where it was put last. What it holds may change its size (a question an action
// in a ⋯ menu asks), so it is placed again whenever that changes, and it follows its button when the page or
// the run table scrolls (captured: a scroll does not bubble) or the window changes size.
function useAnchored(open, anchor, floating) {
  useLayoutEffect(() => {
    if (!open || anchor.current === null || floating.current === null) return undefined;
    const place = () => {
      if (anchor.current === null || floating.current === null) return;
      floating.current.style.top = "0px";
      floating.current.style.left = "0px";
      const at = placeMenu(anchor.current.getBoundingClientRect(), floating.current.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight });
      floating.current.style.top = at.top + "px";
      floating.current.style.left = at.left + "px";
    };
    place();
    const changes = new MutationObserver(place);
    changes.observe(floating.current, { childList: true, subtree: true, characterData: true });
    window.addEventListener("scroll", place, true);
    window.addEventListener("resize", place);
    return () => {
      changes.disconnect();
      window.removeEventListener("scroll", place, true);
      window.removeEventListener("resize", place);
    };
  }, [open]);
}

// A run table row's question in a panel outside the table, anchored to its action's button like a ⋯ menu,
// so the row and its columns keep their size. Focus moves to its confirm button (past any one-click answers),
// else its first button; Cancel or Escape closes it
// and puts focus back on the action's button; a press anywhere else closes it. Opening it closes any other
// open panel or ⋯ menu. It is drawn in the page's content, outside the table, so its sideways scroll cannot
// cut it off.
export function FloatingQuestion({ anchor, busy, onClose, children }) {
  const panel = useRef(null);
  const close = (refocus) => {
    onClose();
    if (refocus && anchor.current !== null) anchor.current.focus();
  };
  useOnlyOpen(true, () => close(false));
  useAnchored(true, anchor, panel);
  useEffect(() => {
    const first = panel.current === null ? null : panel.current.querySelector("[data-confirm]:not([disabled])") || panel.current.querySelector("button:not([disabled])");
    if (first !== null) first.focus();
  }, []);
  useEffect(() => {
    if (busy) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape") close(true);
    };
    const onPress = (event) => {
      const inside = (ref) => ref.current !== null && ref.current.contains(event.target);
      if (!inside(panel) && !inside(anchor)) close(false);
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPress, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPress, true);
    };
  });
  // Cancel unmounts the panel, so focus would fall to the page: it goes back to the action's button instead.
  const onClick = (event) => {
    if (event.target.closest("[data-cancel]") !== null && anchor.current !== null) anchor.current.focus();
  };
  const host = (anchor.current !== null && anchor.current.closest(".content")) || document.body;
  return createPortal(<div className="run-action-float" data-run-action-float ref={panel} onClick={onClick}>{children}</div>, host);
}

// Where an open ⋯ menu goes in a window `view`: just under its button, right edges together, or just above the
// button when it would run past the window's bottom there and fits above; never past the window's edges, even
// when that means covering the button.
const MENU_GAP = 4;
const MENU_EDGE = 8;
function placeMenu(button, menu, view) {
  const below = button.bottom + MENU_GAP;
  const above = button.top - MENU_GAP - menu.height;
  const fitsBelow = below + menu.height <= view.height - MENU_EDGE;
  const left = Math.max(MENU_EDGE, Math.min(button.right - menu.width, view.width - MENU_EDGE - menu.width));
  const side = fitsBelow || above < MENU_EDGE ? below : above;
  const top = Math.max(MENU_EDGE, Math.min(side, view.height - MENU_EDGE - menu.height));
  return { top, left };
}
