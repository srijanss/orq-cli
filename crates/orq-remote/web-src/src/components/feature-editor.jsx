// The feature editor (Add feature and Edit).
import { useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { Markdown } from "../markdown.jsx";
import { actionRequest, controlPath, get, jsonOrNull } from "../api.js";
import { ledgerKindOf } from "../lib/features.js";
import { isTextList } from "../lib/replies.js";
import { Confirm } from "./dialogs.jsx";

// The editable fields a reply of …/features/{name}/fields carries, as the editor holds them: text for the
// boxes, the parallelizable choice as "", "yes" or "no", and the dependencies as a list of names.
function featureDraft(fields) {
  const text = (value) => (typeof value === "string" ? value : "");
  const list = (value) => (isTextList(value) ? value : []);
  return {
    name: text(fields.name),
    description: text(fields.description),
    test_file: text(fields.test_file),
    target_files: list(fields.target_files).join(", "),
    parallelizable: fields.parallelizable === true ? "yes" : fields.parallelizable === false ? "no" : "",
    depends_on: list(fields.depends_on),
    kind: ledgerKindOf(fields.kind),
    quick_fix: fields.quick_fix === true,
    effort: text(fields.effort),
    model: text(fields.model),
  };
}

// The kind is sent only when it is not the default, so a feature added as tdd gets no "kind" in the ledger, and
// the quick-fix flag only when on; the implementer effort and model only when given.
function withoutDefaults(fields) {
  const { kind, quick_fix, effort, model, ...rest } = fields;
  return { ...rest, ...(kind === "tdd" ? {} : { kind }), ...(quick_fix ? { quick_fix } : {}), ...(effort === null ? {} : { effort }), ...(model === null ? {} : { model }) };
}

// What the editor sends: a blank box is null, the target files one path per comma or line, and the
// dependencies in ledger order.
// The ledger's rule for a feature name, as orq_features::feature_name_problem says it: letters, digits, '-', '_'
// and '.', not starting with '.'. The first refused character is named with its position (in characters from 1);
// a space or an invisible character only by its code point, so a hidden one can be found.
const SPACING = "\\u0009-\\u000d\\u0020\\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const WHITE_SPACE = new RegExp("^[" + SPACING + "]$", "u");

// The name Add feature saves for what was typed: spaces at the ends dropped, and each run of spaces inside
// (tabs and non-breaking spaces too), with any hyphens beside it, one '-', so "a - b" is one word break.
// Letter case and hyphens typed together are kept. One pass, so a long paste costs no more than its length.
function nameFromTyped(typed) {
  let out = "";
  let run = [];
  const close = (first, last) => {
    // At the start or the end, the spaces on the outer side are dropped first.
    let from = 0;
    let to = run.length;
    if (first) while (from < to && run[from] !== "-") from += 1;
    if (last) while (to > from && run[to - 1] !== "-") to -= 1;
    const kept = run.slice(from, to);
    out += kept.every((c) => c === "-") ? kept.join("") : "-";
    run = [];
  };
  for (const c of typed) {
    if (c === "-" || WHITE_SPACE.test(c)) {
      run.push(c);
    } else {
      close(out === "", false);
      out += c;
    }
  }
  close(out === "", true);
  return out;
}
const INVISIBLE = /^[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u206f\ufeff\ufff9-\ufffb]$/u;
const DASHES = ["\u2014", "\u2013", "\u2010", "\u2011", "\u2212"];

function featureNameProblem(name) {
  if (name === "") return "a feature name is required";
  if (name.startsWith(".")) return "a feature name may not start with '.'";
  const chars = Array.from(name);
  const index = chars.findIndex((c) => !/^[A-Za-z0-9._-]$/.test(c));
  if (index < 0) return null;
  const bad = chars[index];
  const code = "U+" + bad.codePointAt(0).toString(16).toUpperCase().padStart(4, "0");
  const spacing = WHITE_SPACE.test(bad);
  const shown = bad === " " ? "a space" : spacing || INVISIBLE.test(bad) ? code : '"' + bad + '" (' + code + ")";
  const hint = DASHES.includes(bad) ? " (use '-')" : spacing ? " (use '-' between words)" : "";
  return shown + " at position " + (index + 1) + " is not allowed in a feature name; use letters, digits, '-', '_' or '.'" + hint;
}

// What keeps a new feature's name from being added: the name rule, or a feature already called that.
function addedNameProblem(name, features) {
  const problem = featureNameProblem(name);
  if (problem !== null) return problem;
  return features.some((feature) => feature.name === name) ? '"' + name + '" is already a feature name in this project; choose another' : null;
}

function featureFields(draft, features, empty = null) {
  const blank = (value) => (value.trim() === "" ? empty : value);
  return {
    // Spaces become hyphens (see nameFromTyped); nothing else is rewritten, so a name the rule refuses is refused as typed.
    name: nameFromTyped(draft.name),
    description: blank(draft.description),
    depends_on: features.map((feature) => feature.name).filter((name) => draft.depends_on.includes(name)),
    parallelizable: draft.parallelizable === "yes" ? true : draft.parallelizable === "no" ? false : null,
    test_file: blank(draft.test_file),
    target_files: draft.target_files.split(/[,\n]/).map((path) => path.trim()).filter((path) => path !== ""),
    kind: draft.kind,
    quick_fix: draft.quick_fix,
    effort: blank(draft.effort),
    model: blank(draft.model),
  };
}

// What an edit sends: only the fields changed since the editor opened, so a field left alone (and any
// redacted text it was shown) is not sent back, and an emptied box is sent as a clear ("" or []).
function changedFields(draft, opened, features) {
  const now = featureFields(draft, features, "");
  const was = featureFields(opened, features, "");
  return Object.fromEntries(Object.keys(now).filter((key) => key !== "name" && JSON.stringify(now[key]) !== JSON.stringify(was[key])).map((key) => [key, now[key]]));
}

// Edit (name given) or Add feature (no name): the popup's editor as plain inputs. Edit reads the fields
// and the ledger's version first, so the save goes ahead only if nobody changed the ledger meanwhile.
// Save asks first; refused values keep the editor open with the reason, and a changed ledger offers Reload.
// How many features "Depends on" offers beyond the chosen ones; a larger ledger is searched.
const DEPENDS_SHOWN = 8;

// "Depends on": the chosen features first, then at most DEPENDS_SHOWN more that match the search.
function DependsPicker({ others, chosen, onToggle }) {
  const [query, setQuery] = useState("");
  const needle = query.trim().toLowerCase();
  const picked = others.filter((feature) => chosen.includes(feature.name));
  const matching = others.filter((feature) => !chosen.includes(feature.name) && feature.name.toLowerCase().includes(needle));
  const offered = matching.slice(0, DEPENDS_SHOWN);
  const searchable = others.length > DEPENDS_SHOWN;
  return (
    <fieldset className="feature-editor-depends">
      <legend className="field-label">Depends on</legend>
      {searchable ? (
        <label className="search-box">
          <Icon name="search" size={18} />
          <input type="search" data-depends-search aria-label="Search the features to depend on" placeholder="Search features" autoComplete="off" spellCheck={false} value={query} onChange={(event) => setQuery(event.target.value)} />
        </label>
      ) : null}
      <div className="depends-options">
        {[...picked, ...offered].map((feature) => (
          <label key={feature.name} className="settings-row settings-check"><input type="checkbox" data-field-depends={feature.name} checked={chosen.includes(feature.name)} onChange={() => onToggle(feature.name)} /><span>{feature.name}</span></label>
        ))}
      </div>
      {matching.length > offered.length ? <p className="field-hint muted">{"Showing " + offered.length + " of " + matching.length + " matches; search to narrow them."}</p> : null}
      {searchable && matching.length === 0 ? <p className="field-hint muted">No other features match.</p> : null}
    </fieldset>
  );
}

// Embedded (in the Dashboard's Add feature popup) it adds only, opens at once from `initial`, and leaves the
// popup to its host: Cancel calls onClose, a save calls onFinished(doneText), and `target` (a path and the body
// for the fields) sends it somewhere other than the ledger, such as a Todo item's move. `blocked` holds Save back
// with its reason; `extra` sits above the buttons.
// The description keeps its line breaks. The box grows with the text up to a limit, then scrolls; Preview
// shows the same text as Markdown. The text itself is never changed by either view.
const DESCRIPTION_MIN_ROWS = 3;
const DESCRIPTION_MAX_ROWS = 12;

function DescriptionField({ value, onChange }) {
  const [preview, setPreview] = useState(false);
  const rows = Math.min(DESCRIPTION_MAX_ROWS, Math.max(DESCRIPTION_MIN_ROWS, String(value).split("\n").length));
  return (
    <div className="field field-wide description-field">
      <div className="description-head">
        <label htmlFor="feature-description" className="field-label">Description</label>
        <span className="description-switch" role="group" aria-label="Description view">
          <button type="button" className="description-tab" data-description-write aria-pressed={!preview} onClick={() => setPreview(false)}>Write</button>
          <button type="button" className="description-tab" data-description-preview aria-pressed={preview} onClick={() => setPreview(true)}>Preview</button>
        </span>
      </div>
      {preview ? (
        <div className="description-rendered" data-description-rendered>{String(value).trim() === "" ? <p className="muted">Nothing to preview.</p> : <Markdown text={String(value)} />}</div>
      ) : (
        <textarea id="feature-description" className="description-input" data-field-description rows={rows} value={value} onChange={onChange} />
      )}
    </div>
  );
}

export function FeatureEditor({ name = null, features, control, embedded = false, initial = null, target = null, doneText = null, onFinished = null, onClose = null, onSending = null, blocked = null, extra = null }) {
  const adding = name === null;
  const [phase, setPhase] = useState(embedded ? "editing" : "idle");
  const [draft, setDraft] = useState(embedded ? featureDraft(initial === null ? {} : initial) : null);
  const [opened, setOpened] = useState(null);
  const [version, setVersion] = useState(null);
  const [note, setNote] = useState("");
  const [conflict, setConflict] = useState(false);
  // Save pressed with an empty name: only then does the empty box say a name is required.
  const [pressed, setPressed] = useState(false);
  // Add and Edit open in a dialog (a full-height sheet on a phone). Close and Cancel shut it unsent; Escape and
  // a press on the backdrop do too, asking first ("leaving") when something was changed.
  const popup = !embedded && (phase === "editing" || phase === "asking" || phase === "sending" || phase === "leaving");
  const opener = useRef(null);
  const box = useRef(null);
  const close = () => {
    setNote("");
    setConflict(false);
    setPhase("idle");
    if (embedded) onClose();
  };
  const changed = draft !== null && (JSON.stringify(draft) !== JSON.stringify(adding ? featureDraft({}) : opened));
  const dismiss = () => {
    if (phase === "leaving") setPhase("editing");
    else if (phase === "editing" || phase === "asking") {
      if (changed) setPhase("leaving");
      else close();
    }
  };
  useEffect(() => {
    if (!popup || phase === "sending") return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape") dismiss();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [popup, phase, changed]);
  // While open, focus starts in the first field and the page behind holds still; once shut, focus goes back
  // to the button that opened it.
  useEffect(() => {
    if (!popup) return undefined;
    const first = box.current === null ? null : box.current.querySelector("input, textarea, select");
    if (first !== null) first.focus();
    const was = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = was;
      if (opener.current !== null && opener.current.isConnected) opener.current.focus();
    };
  }, [popup]);
  // A question takes the place of the control that had focus (and the editor comes back in its place), so focus
  // goes to the question's answer, or to Save when back in the editor, rather than falling to the page.
  useEffect(() => {
    if (!popup || box.current === null || box.current.contains(document.activeElement)) return;
    const next = box.current.querySelector(".confirm [data-confirm]:not([disabled]), [data-feature-save]:not([disabled])");
    if (next !== null) next.focus();
  }, [phase]);
  // Tab and Shift+Tab go round the dialog's own controls.
  const trapTab = (event) => {
    if (event.key !== "Tab" || box.current === null) return;
    const all = [...box.current.querySelectorAll("button, input, select, textarea, a[href], [tabindex]")].filter((node) => !node.disabled && node.tabIndex >= 0);
    if (all.length === 0) return;
    const first = all[0];
    const last = all[all.length - 1];
    if (event.shiftKey && (document.activeElement === first || !box.current.contains(document.activeElement))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (document.activeElement === last || !box.current.contains(document.activeElement))) {
      event.preventDefault();
      first.focus();
    }
  };
  // An embedded editor tells its popup while a save is out, so the popup holds still until it settles.
  useEffect(() => {
    if (onSending !== null) onSending(phase === "sending");
  }, [phase]);
  const open = async () => {
    setNote("");
    setConflict(false);
    if (adding) {
      setPressed(false);
      setDraft(featureDraft({}));
      setVersion(null);
      setPhase("editing");
      return;
    }
    setPhase("loading");
    let text = "The feature could not be read.";
    try {
      const response = await get(controlPath(control, "features/" + encodeURIComponent(name) + "/fields"), control.token);
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok && body !== null && body.fields !== null && typeof body.fields === "object" && typeof body.version === "string") {
        setDraft(featureDraft(body.fields));
        setOpened(featureDraft(body.fields));
        setVersion(body.version);
        setPhase("editing");
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setPhase("idle");
  };
  const fields = draft === null ? null : featureFields(draft, features);
  const shownName = adding ? (fields === null ? "" : fields.name) : name;
  const nameProblem = adding && draft !== null && (draft.name !== "" || pressed) ? addedNameProblem(fields.name, features) : null;
  // Said when spaces were turned into hyphens, so the name shown in the question is no surprise.
  const savedAs = adding && draft !== null && nameProblem === null && fields.name !== draft.name ? "Saved as " + fields.name : null;
  const send = async () => {
    setPhase("sending");
    let text = "The feature could not be saved.";
    let changed = false;
    try {
      const path = target !== null ? target.path : controlPath(control, adding ? "features" : "features/" + encodeURIComponent(name));
      const response = await actionRequest(path, control.token, target !== null ? target.body(withoutDefaults(fields)) : adding ? { fields: withoutDefaults(fields) } : { fields: changedFields(draft, opened, features), version });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok && embedded) {
        onFinished(doneText);
        return;
      }
      if (response.ok) {
        // Done for good: the editor stays closed while the ledger is read again.
        setNote((adding ? "Added " : "Saved ") + shownName + ".");
        setPhase("done");
        control.onDone();
        return;
      }
      if (response.status === 403) text = "Not allowed.";
      else if (body !== null && typeof body.error === "string") text = body.error;
      changed = response.status === 409;
    } catch (unreachable) {
      text = "The server could not be reached.";
    }
    setNote(text);
    setConflict(changed);
    setPhase("editing");
  };
  const set = (key) => (event) => setDraft({ ...draft, [key]: event.target.value });
  const toggle = (dependency) => setDraft({ ...draft, depends_on: draft.depends_on.includes(dependency) ? draft.depends_on.filter((entry) => entry !== dependency) : [...draft.depends_on, dependency] });
  const question = (adding ? "Add " : "Save ") + shownName + "?";
  const others = features.filter((feature) => feature.name !== name);
  // The kind says how a run works the feature, so it is chosen on a new feature or a draft, never once queued.
  // A Todo move saves elsewhere and is left as tdd.
  const offersKind = target === null && (adding || features.some((feature) => feature.name === name && feature.status === "draft"));
  // The implementer's effort and model change until a run works the feature: on a new feature, a draft or a pending one.
  const offersImplementer = target === null && (adding || features.some((feature) => feature.name === name && (feature.status === "draft" || feature.status === "pending")));
  const parts = (
    <>
      {phase === "editing" ? (
        <div role="group" aria-label={adding ? "Add a feature" : "Edit " + name} className="feature-editor-fields">
          {adding ? (
            <label className="field">
              <span className="field-label">Name</span>
              <input type="text" data-field-name value={draft.name} autoCapitalize="none" autoCorrect="off" spellCheck={false} autoComplete="off" inputMode="text" aria-invalid={nameProblem !== null} aria-describedby={adding ? "feature-name-problem feature-name-saved-as" : "feature-name-problem"} onChange={set("name")} />
              <span id="feature-name-problem" className="field-hint error-text" data-name-problem={nameProblem === null ? undefined : ""} aria-live="polite">{nameProblem}</span>
              {adding ? <span id="feature-name-saved-as" className="field-hint muted" data-saved-as={savedAs === null ? undefined : ""} aria-live="polite">{savedAs}</span> : null}
            </label>
          ) : null}
          <DescriptionField value={draft.description} onChange={set("description")} />
          <label className="field"><span className="field-label">Test file</span><input type="text" data-field-test-file value={draft.test_file} autoComplete="off" spellCheck={false} onChange={set("test_file")} /></label>
          <label className="field"><span className="field-label">Target files</span><input type="text" data-field-target-files value={draft.target_files} autoComplete="off" spellCheck={false} placeholder="src/a.rs, src/b.rs" onChange={set("target_files")} /></label>
          <label className="field"><span className="field-label">Parallelizable</span><select data-field-parallelizable value={draft.parallelizable} onChange={set("parallelizable")}><option value="">Not set</option><option value="yes">Yes</option><option value="no">No</option></select></label>
          {offersKind ? (
            <label className="field">
              <span className="field-label">Kind</span>
              <select data-field-kind value={draft.kind} onChange={set("kind")}>
                <option value="tdd">TDD</option>
                <option value="refactor">Refactor</option>
                <option value="chore">Chore</option>
                <option value="investigate">Investigate</option>
              </select>
            </label>
          ) : null}
          {/* A quick fix runs in the light lane; the drafter's call, switched here until a run works the feature. */}
          {offersImplementer ? (
            <div className="settings-row settings-check">
              <button type="button" role="switch" className="follow-switch" data-field-quick-fix aria-checked={draft.quick_fix ? "true" : "false"} onClick={() => setDraft({ ...draft, quick_fix: !draft.quick_fix })}>
                <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
                <span>Quick fix</span>
              </button>
            </div>
          ) : null}
          {/* The implementer's effort and model for this feature, before a run's own flags and after the profile's;
              chosen on a new feature, a draft or a pending one. Empty leaves the profile's. */}
          {offersImplementer ? (
            <>
              <label className="field"><span className="field-label">Implementer effort</span><input type="text" data-field-effort value={draft.effort} autoComplete="off" spellCheck={false} placeholder="The profile's" onChange={set("effort")} /></label>
              <label className="field"><span className="field-label">Implementer model</span><input type="text" data-field-model value={draft.model} autoComplete="off" spellCheck={false} placeholder="The profile's" onChange={set("model")} /></label>
            </>
          ) : null}
          {others.length > 0 ? <DependsPicker others={others} chosen={draft.depends_on} onToggle={toggle} /> : null}
          {extra}
          {blocked !== null ? <p className="field-hint muted" data-add-blocked>{blocked}</p> : null}
          <div className="feature-editor-actions">
            <button type="button" className="primary-button" data-feature-save disabled={nameProblem !== null || blocked !== null} onClick={() => { setNote(""); setConflict(false); if (adding && addedNameProblem(fields.name, features) !== null) { setPressed(true); return; } setPhase("asking"); }}><Icon name="check" size={16} />{adding ? "Add" : "Save"}</button>
            <button type="button" data-cancel onClick={close}>Cancel</button>
          </div>
        </div>
      ) : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={question} answer={adding ? "Yes, add" : "Yes, save"} tone="primary" busy={phase === "sending"} onConfirm={send} onCancel={() => setPhase("editing")} />
      ) : null}
      {phase === "leaving" ? (
        <Confirm question="Close without saving your changes?" answer="Yes, close" tone="danger" onConfirm={close} onCancel={() => setPhase("editing")} />
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{note}</span> : null}
      {conflict ? <button type="button" data-feature-reload onClick={() => { setNote(""); setConflict(false); setPhase("idle"); control.onDone(); }}>Reload</button> : null}
    </>
  );
  return (
    <div className="feature-editor">
      {phase === "idle" ? (adding ? <button type="button" ref={opener} className="primary-button" data-feature-add onClick={open}><Icon name="plus" size={16} />Add feature</button> : <button type="button" ref={opener} className="secondary-button" data-feature-edit onClick={open}><Icon name="pencil" size={16} />Edit</button>) : null}
      {phase === "loading" ? <span role="status">Loading the feature…</span> : null}
      {popup ? (
        <div className="feature-modal" data-feature-modal onClick={(event) => { if (event.target === event.currentTarget) dismiss(); }}>
          <div className="feature-modal-box" ref={box} role="dialog" aria-modal="true" aria-labelledby="feature-modal-title" onKeyDown={trapTab}>
            <div className="feature-modal-head">
              <h2 id="feature-modal-title">{adding ? "Add feature" : "Edit " + name}</h2>
              <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={phase === "sending"} onClick={close}><Icon name="close" size={18} /></button>
            </div>
            {parts}
          </div>
        </div>
      ) : parts}
    </div>
  );
}
