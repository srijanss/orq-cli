import { useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { isPlainLeftClick, navigate } from "../router.js";
import { showChosenRow, typedChoice } from "../shell.jsx";

// The app's project picker: a button showing the chosen project (or the placeholder, muted) with a chevron, that
// opens a listbox of `choices` ({ id, name }); the chosen one is aria-selected. `buttonProps` adds the button's own
// data attributes; its data-value is the chosen id. Enter, Space or Down opens the list, Up and Down move, Enter
// picks; Escape (taken before a popup's own Escape, which then leaves it be) and a press outside close the list.
export function ProjectChooser({ choices, value, onChoose, label = "Project", placeholder = "", disabled = false, onOpen = null, buttonProps = {} }) {
  const [open, setOpen] = useState(false);
  // The option the keyboard is on, -1 when none.
  const [active, setActive] = useState(-1);
  const box = useRef(null);
  const button = useRef(null);
  const list = useRef(null);
  const close = () => {
    setOpen(false);
    setActive(-1);
  };
  useEffect(() => {
    if (!open) return undefined;
    const onKeyDown = (event) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      close();
      if (box.current && box.current.contains(document.activeElement) && button.current) button.current.focus();
    };
    const onPress = (event) => {
      if (box.current && !box.current.contains(event.target)) close();
    };
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPress);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onPress);
    };
  }, [open]);
  useEffect(() => {
    if (open) showChosenRow(list.current);
  }, [open]);
  useEffect(() => {
    if (!open || active < 0 || list.current === null) return;
    const option = list.current.querySelectorAll("[role=option]")[active];
    if (option) option.focus();
  }, [open, active]);
  const chosen = choices.findIndex((choice) => choice.id === value);
  const current = chosen < 0 ? null : choices[chosen];
  const show = () => {
    if (onOpen !== null) onOpen();
    setOpen(true);
  };
  const choose = (choice) => {
    close();
    onChoose(choice.id);
    if (button.current) button.current.focus();
  };
  const onKeyDown = (event) => {
    const last = choices.length - 1;
    if (!open) {
      if (event.target === button.current && (event.key === "Enter" || event.key === " " || event.key === "ArrowDown")) {
        event.preventDefault();
        show();
        setActive(choices.length === 0 ? -1 : Math.max(chosen, 0));
      }
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (choices.length === 0) return;
      const from = active < 0 ? chosen : active;
      setActive(event.key === "ArrowDown" ? Math.min(from + 1, last) : Math.max(from < 0 ? last : from - 1, 0));
    } else if ((event.key === "Enter" || event.key === " ") && choices[active] !== undefined) {
      event.preventDefault();
      choose(choices[active]);
    } else if (event.key === "Tab") {
      close();
    } else {
      const next = typedChoice(choices.map((choice) => choice.name), active < 0 ? chosen : active, event);
      if (next >= 0) {
        event.preventDefault();
        setActive(next);
      }
    }
  };
  // Space clicks a button when it is let go; the keydown above already acted on it.
  const onKeyUp = (event) => {
    if (event.key === " ") event.preventDefault();
  };
  return (
    <div className="project-chooser" ref={box} onKeyDown={onKeyDown} onKeyUp={onKeyUp}>
      <button type="button" ref={button} className="project-switcher" {...buttonProps} data-value={value ?? ""} aria-label={label} aria-haspopup="listbox" aria-expanded={open ? "true" : "false"} disabled={disabled} onClick={() => { if (open) close(); else show(); }}>
        <span className={current === null ? "project-switcher-text muted" : "project-switcher-text"}>{current === null ? placeholder : current.name}</span>
        <Icon name="chevronDown" size={18} />
      </button>
      <ul className="project-list dropdown-list" ref={list} role="listbox" aria-label={label} hidden={!open}>
        {choices.map((choice) => (
          <li key={choice.id ?? ""} role="presentation">
            <button type="button" role="option" tabIndex={-1} data-project-choice={choice.id ?? ""} aria-selected={choice.id === value ? "true" : "false"} onClick={() => choose(choice)}>{choice.name}</button>
          </li>
        ))}
      </ul>
    </div>
  );
}

// The project chooser at the top of the page; choosing one opens that project's same section.
export function ProjectSelect({ projects, projectId, section = "features", onOpen = null }) {
  if ((projects === null || projects.length === 0) && onOpen === null) return null;
  const known = projectId === null || projects.some((project) => project.id === projectId);
  const choices = [{ id: null, name: "All projects" }, ...(known ? [] : [{ id: projectId, name: projectId }]), ...projects];
  const open = (id) => navigate(id === null ? "/" + section : "/projects/" + encodeURIComponent(id) + "/" + section);
  return (
    <div className="project-picker">
      <span className="project-switch-prefix">Project:</span>
      <ProjectChooser choices={choices} value={projectId} onChoose={open} onOpen={onOpen} buttonProps={{ "data-project-select": true }} />
      {section === "settings" ? null : <SettingsLink projectId={projectId} />}
    </div>
  );
}

// The cog beside the picker: the chosen project's Settings page, or this machine's while All projects is chosen.
function SettingsLink({ projectId }) {
  const href = projectId === null ? "/settings" : "/projects/" + encodeURIComponent(projectId) + "/settings";
  return (
    <a className="project-settings-link" data-settings-link href={href} aria-label={projectId === null ? "Settings" : "Project settings"} title={projectId === null ? "Settings" : "Project settings"} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>
      <Icon name="gear" size={18} />
    </a>
  );
}
