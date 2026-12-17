// The feature editor (Add feature and Edit) and the design package upload.
import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Icon } from "../icons.jsx";
import { Markdown } from "../markdown.jsx";
import { actionRequest, blobPart, controlPath, get, jsonOrNull, todoSend, uploadRequest } from "../api.js";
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

// A design package upload: the most the server takes, the name rule `Design package:` takes, and the line itself.
const PACKAGE_MAX_BYTES = 64 * 1024 * 1024;
const PACKAGE_NAME = /^[A-Za-z0-9_-]{1,64}$/;
const PACKAGE_LINE = /^[ \t]*Design package:/m;
// The most of a manifest.json the browser reads, packed or unpacked.
const MANIFEST_MAX_BYTES = 1024 * 1024;
// What orq_core::redact puts in place of a secret; a description shown with one is not written back.
const REDACTED_MARK = "[REDACTED]";

// The package name a feature's own name gives: anything a package name can't hold becomes '-'.
function packageNameFor(featureName) {
  return String(featureName).replace(/[^A-Za-z0-9_-]/g, "-").slice(0, 64);
}

// The `name` of the zip's manifest.json (at the top, or in the one folder wrapping everything), when the browser
// can read it and it is a plain package name; otherwise null. Only the zip's end and that one entry are read.

// A stream's bytes as text, or null as soon as they pass `limit` (the rest is never unpacked): a zip's sizes
// are its own say-so, so an entry that claims to be small is still counted as it inflates.
async function boundedText(stream, limit) {
  const reader = stream.getReader();
  const parts = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      reader.cancel().catch(() => {});
      return null;
    }
    parts.push(value);
  }
  const whole = new Uint8Array(size);
  let at = 0;
  for (const part of parts) {
    whole.set(part, at);
    at += part.byteLength;
  }
  return new TextDecoder().decode(whole);
}

async function manifestName(file) {
  try {
    const bytes = async (from, to) => new DataView(await (await blobPart(file, from, to)).arrayBuffer());
    const tailStart = Math.max(0, file.size - 65557);
    const tail = await bytes(tailStart, file.size);
    let end = -1;
    for (let at = tail.byteLength - 22; at >= 0; at -= 1) {
      if (tail.getUint32(at, true) === 0x06054b50) {
        end = at;
        break;
      }
    }
    if (end < 0) return null;
    const count = tail.getUint16(end + 10, true);
    const size = tail.getUint32(end + 12, true);
    const offset = tail.getUint32(end + 16, true);
    if (offset + size > file.size) return null;
    const directory = await bytes(offset, offset + size);
    const decoder = new TextDecoder();
    let found = null;
    for (let at = 0, seen = 0; seen < count && at + 46 <= directory.byteLength; seen += 1) {
      if (directory.getUint32(at, true) !== 0x02014b50) return null;
      const nameLength = directory.getUint16(at + 28, true);
      const skip = nameLength + directory.getUint16(at + 30, true) + directory.getUint16(at + 32, true);
      const entry = decoder.decode(new Uint8Array(directory.buffer, directory.byteOffset + at + 46, nameLength));
      const top = entry === "manifest.json";
      if (top || (found === null && /^[^/]+\/manifest\.json$/.test(entry))) {
        found = { method: directory.getUint16(at + 10, true), packed: directory.getUint32(at + 20, true), unpacked: directory.getUint32(at + 24, true), local: directory.getUint32(at + 42, true) };
        if (top) break;
      }
      at += 46 + skip;
    }
    if (found === null || found.packed > MANIFEST_MAX_BYTES || found.unpacked > MANIFEST_MAX_BYTES) return null;
    const header = await bytes(found.local, found.local + 30);
    if (header.getUint32(0, true) !== 0x04034b50) return null;
    const start = found.local + 30 + header.getUint16(26, true) + header.getUint16(28, true);
    const packed = await blobPart(file, start, start + found.packed);
    let stream;
    if (found.method === 0) stream = packed.body;
    else if (found.method === 8 && typeof DecompressionStream === "function") stream = packed.body.pipeThrough(new DecompressionStream("deflate-raw"));
    else return null;
    const text = await boundedText(stream, MANIFEST_MAX_BYTES);
    if (text === null) return null;
    const manifest = JSON.parse(text);
    return manifest !== null && typeof manifest === "object" && typeof manifest.name === "string" && PACKAGE_NAME.test(manifest.name) ? manifest.name : null;
  } catch (unreadable) {
    return null;
  }
}

// What the Design package field holds: the zip chosen (null for none), the name typed or read from its manifest
// (null until there is one, so the feature's name stands in), where the name came from, why the file was refused,
// and whether its manifest is still being read (nothing is sent until it is, so the name sent is the zip's own).
const NO_PACKAGE = { file: null, name: null, from: null, problem: null, reading: false };

// Whether the field's package can go out: a zip chosen, its manifest read, and nothing refused.
function packageReady(pkg, featureName) {
  return pkg.file !== null && !pkg.reading && packageProblem(pkg, featureName) === null;
}

// The package name the field holds, or the feature's own when none was read or typed.
function packageName(pkg, featureName) {
  return pkg.name === null ? packageNameFor(featureName) : pkg.name;
}

// What keeps the field's package from going out: a refused file, or a name the server would refuse.
function packageProblem(pkg, featureName) {
  if (pkg.problem !== null) return pkg.problem;
  if (pkg.file !== null && !PACKAGE_NAME.test(packageName(pkg, featureName))) return "A package name is 1-64 letters, digits, - or _.";
  return null;
}

// The Design package field: a picker for one .zip, refused here above PACKAGE_MAX_BYTES, and its package name,
// prefilled from the zip's manifest.json when it can be read, else the feature's name, and editable.
function PackageField({ pkg, onChange, featureName }) {
  const reading = useRef(0);
  // A read still out when the field closes is dropped.
  useEffect(() => () => {
    reading.current += 1;
  }, []);
  const pick = async (event) => {
    const file = event.target.files && event.target.files.length > 0 ? event.target.files[0] : null;
    reading.current += 1;
    const turn = reading.current;
    // A name the last zip's manifest gave is not kept for another zip; a typed one is.
    const unread = (now) => (now.from === "typed" ? {} : { name: null, from: null });
    if (file === null) {
      onChange((now) => ({ ...now, ...unread(now), file: null, problem: null, reading: false }));
      return;
    }
    if (!/\.zip$/i.test(file.name)) {
      onChange((now) => ({ ...now, ...unread(now), file: null, problem: file.name + " is not a .zip file.", reading: false }));
      return;
    }
    if (file.size > PACKAGE_MAX_BYTES) {
      onChange((now) => ({ ...now, ...unread(now), file: null, problem: file.name + " is over the 64 MiB limit, so it is not sent.", reading: false }));
      return;
    }
    onChange((now) => ({ ...now, ...unread(now), file, problem: null, reading: true }));
    const named = await manifestName(file);
    if (turn !== reading.current) return;
    onChange((now) => {
      if (now.from === "typed") return { ...now, reading: false };
      return named !== null ? { ...now, name: named, from: "manifest", reading: false } : { ...now, name: null, from: "feature", reading: false };
    });
  };
  const shown = packageName(pkg, featureName);
  const problem = packageProblem(pkg, featureName);
  return (
    <fieldset className="field field-wide package-field" data-package-field>
      <legend className="field-label">Design package</legend>
      <input type="file" accept=".zip,application/zip" data-package-file aria-describedby="package-limit" onChange={pick} />
      <p id="package-limit" className="field-hint muted" data-package-limit>One .zip, up to 64 MiB.</p>      <label className="field">
        <span className="field-label">Package name</span>
        <input type="text" data-package-name value={shown} autoCapitalize="none" autoCorrect="off" spellCheck={false} autoComplete="off" onChange={(event) => { const name = event.target.value; onChange((now) => ({ ...now, name, from: "typed" })); }} />
        {pkg.from !== null ? <span className="field-hint muted" data-package-name-from={pkg.from}>{pkg.from === "manifest" ? "From the zip's manifest.json" : pkg.from === "feature" ? "The feature's name; the zip's manifest.json gave none" : "As typed"}</span> : null}
      </label>
      {pkg.reading ? <span className="field-hint muted" data-package-reading aria-live="polite">Reading the zip's manifest…</span> : null}
      {problem !== null ? <span className="field-hint error-text" data-package-problem aria-live="polite">{problem}</span> : null}
    </fieldset>
  );
}

// Steps run in order, each showing its state: waiting, working (its text can say the progress), done, failed
// (with Retry, which runs it and the ones after it again), asking (a question the step needs answered) or stopped.
// A failed or stopped step stops the ones after it. Each step is {waiting, run(progress)}, where run answers the
// state it ended in, or undefined when the sign-in was refused (the page signs out).
function useSteps() {
  const [order, setOrder] = useState([]);
  const [states, setStates] = useState({});
  const plan = useRef({ order: [], steps: {}, onSettled: () => {} });
  const set = (key, state) => setStates((now) => ({ ...now, [key]: state }));
  const runFrom = async (key) => {
    const { order: keys, steps } = plan.current;
    for (const step of keys.slice(keys.indexOf(key))) {
      set(step, { status: "working", text: steps[step].working });
      let result;
      try {
        result = await steps[step].run((text) => set(step, { status: "working", text }));
      } catch (unreachable) {
        result = { status: "failed", text: steps[step].failed + "the server could not be reached." };
      }
      if (result === undefined) return;
      set(step, result);
      if (result.status === "asking") return;
      if (result.status !== "done") {
        plan.current.onSettled(false);
        return;
      }
    }
    plan.current.onSettled(true);
  };
  // `done` holds the states of steps already over, such as the save that came before.
  const start = (keys, steps, onSettled, done = {}) => {
    plan.current = { order: keys, steps, onSettled };
    setOrder(keys);
    setStates(done);
    const first = keys.find((key) => !(key in done));
    if (first === undefined) onSettled(true);
    else runFrom(first);
  };
  const working = Object.values(states).some((state) => state.status === "working");
  const settled = order.length > 0 && !working && !Object.values(states).some((state) => state.status === "asking");
  return { order, states, start, runFrom, set, working, settled, steps: plan.current.steps };
}

function StepList({ run }) {
  return (
    <ol className="save-steps" data-save-steps aria-live="polite">
      {run.order.map((key) => {
        const step = run.steps[key];
        const state = run.states[key] || { status: "waiting", text: step.waiting };
        if (state.status === "asking") {
          return (
            <li key={key} data-step={key} data-step-state="asking" className="save-step">
              <div data-replace-package>
                <Confirm question={state.text} answer="Replace" tone="danger" busy={run.working} onConfirm={() => step.answer(true, run)} onCancel={() => step.answer(false, run)} />
              </div>
            </li>
          );
        }
        const tone = state.status === "failed" ? " error-text" : state.status === "waiting" || state.status === "stopped" ? " muted" : "";
        return (
          <li key={key} data-step={key} data-step-state={state.status} className={"save-step" + tone}>
            <span className="save-step-text">{state.text}</span>
            {state.status === "failed" ? <button type="button" data-step-retry={key} onClick={() => run.runFrom(key)}>Retry</button> : null}
          </li>
        );
      })}
    </ol>
  );
}

// The kind step: sets the saved feature's kind to frontend through the kind action.
function kindStep(control, feature) {
  const failed = "The kind wasn't set: ";
  return {
    waiting: "Kind not set yet.",
    working: "Setting the kind…",
    failed,
    run: async () => {
      const why = await todoSend(controlPath(control, "features/" + encodeURIComponent(feature) + "/kind"), control.token,{ kind: "frontend" }, "the kind could not be set.");
      if (why === undefined) return undefined;
      return why === null ? { status: "done", text: "Kind set to frontend." } : { status: "failed", text: failed + why };
    },
  };
}

// The upload step and the description step for `file` as designs/<name>/ of `feature`. A name taken asks to
// replace it: Replace sends it again with replace=1, Cancel stops with the feature left without the package.
function packageSteps(control, feature, file, name) {
  let replace = false;
  const failed = "The package wasn't uploaded: ";
  const lineFailed = "The description wasn't updated: ";
  const line = "Design package: " + name;
  const upload = {
    waiting: "Package not uploaded yet.",
    working: "Uploading…",
    failed,
    answer: (yes, run) => {
      if (yes) {
        replace = true;
        run.runFrom("upload");
        return;
      }
      run.set("upload", { status: "stopped", text: "Not uploaded; " + feature + " stays saved without the package." });
      run.steps.upload.stopped();
    },
    stopped: () => {},
    run: async (progress) => {
      const path = controlPath(control, "design-packages?name=" + encodeURIComponent(name) + (replace ? "&replace=1" : ""));
      const reply = await uploadRequest(path, control.token, file, (part) => progress("Uploading… " + Math.round(part * 100) + "%"));
      if (reply.status === 401) return undefined;
      const body = reply.body !== null && typeof reply.body === "object" ? reply.body : {};
      if (reply.ok) {
        const files = Number.isInteger(body.files) ? body.files : null;
        return { status: "done", text: "Installed designs/" + name + "/" + (files === null ? "." : " (" + files + (files === 1 ? " file)." : " files).")) };
      }
      if (reply.status === 409 && !replace) return { status: "asking", text: "designs/" + name + "/ already exists. Replace it?" };
      const why = typeof body.error === "string" ? body.error : reply.status === 403 ? "Not allowed." : "the package could not be installed.";
      return { status: "failed", text: failed + why };
    },
  };
  const description = {
    waiting: "Description not updated yet.",
    working: "Updating the description…",
    failed: lineFailed,
    run: async () => {
      const response = await get(controlPath(control, "features/" + encodeURIComponent(feature) + "/fields"), control.token);
      if (response.status === 401) return undefined;
      const body = await jsonOrNull(response);
      if (!response.ok || body === null || body.fields === null || typeof body.fields !== "object" || typeof body.version !== "string") {
        const why = response.status === 403 ? "Not allowed." : body !== null && typeof body.error === "string" ? body.error : "the feature could not be read.";
        return { status: "failed", text: lineFailed + why };
      }
      const text = typeof body.fields.description === "string" ? body.fields.description : "";
      if (PACKAGE_LINE.test(text)) return { status: "done", text: "The description already names a design package." };
      if (text.includes(REDACTED_MARK)) return { status: "failed", text: lineFailed + "it holds hidden text, so add “" + line + "” to it by hand." };
      const kept = text.replace(/\s+$/, "");
      const why = await todoSend(controlPath(control, "features/" + encodeURIComponent(feature)), control.token,{ fields: { description: kept === "" ? line : kept + "\n\n" + line }, version: body.version }, "the description could not be saved.");
      if (why === undefined) return undefined;
      return why === null ? { status: "done", text: "Added “" + line + "” to the description." } : { status: "failed", text: lineFailed + why };
    },
  };
  return { upload, line: description };
}

// Starts the steps after a save: the kind when asked, then the package's upload and line when a zip was chosen.
function startPackageRun(run, control, feature, pkg, onSettled, { kind = false, saved = null } = {}) {
  const keys = [];
  const steps = {};
  const done = {};
  if (saved !== null) {
    keys.push("saved");
    steps.saved = { waiting: "", working: "", failed: "", run: async () => ({ status: "done", text: saved }) };
    done.saved = { status: "done", text: saved };
  }
  if (kind) {
    keys.push("kind");
    steps.kind = kindStep(control, feature);
  }
  if (pkg.file !== null) {
    const both = packageSteps(control, feature, pkg.file, packageName(pkg, feature));
    both.upload.stopped = () => onSettled(false);
    keys.push("upload", "line");
    steps.upload = both.upload;
    steps.line = both.line;
  }
  run.start(keys, steps, onSettled, done);
}

// Upload package beside an existing frontend feature's design package line: the same field, then the upload
// and the description's line, each step with its state.
export function PackageUpload({ feature, control }) {
  const [open, setOpen] = useState(false);
  const [pkg, setPkg] = useState(NO_PACKAGE);
  const run = useSteps();
  const close = () => {
    setOpen(false);
    setPkg(NO_PACKAGE);
    run.start([], {}, () => {});
  };
  if (!open) return <button type="button" className="secondary-button" data-package-upload onClick={() => setOpen(true)}><Icon name="plus" size={16} />Upload package</button>;
  if (run.order.length > 0) {
    return (
      <div className="package-upload" data-package-upload-steps>
        <StepList run={run} />
        {run.settled ? <button type="button" data-steps-done onClick={close}>Done</button> : null}
      </div>
    );
  }
  return (
    <div className="package-upload feature-editor-fields">
      <PackageField pkg={pkg} onChange={setPkg} featureName={feature.name} />
      <div className="feature-editor-actions">
        <button type="button" className="primary-button" data-package-send disabled={!packageReady(pkg, feature.name)} onClick={() => startPackageRun(run, control, feature.name, pkg, (ok) => { if (ok) control.onDone(); })}><Icon name="check" size={16} />Upload</button>
        <button type="button" data-cancel onClick={close}>Cancel</button>
      </div>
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
  // Frontend at creation (not when moving a Todo item, whose target saves it elsewhere): after the save, the
  // kind is set and the Design package field's zip, if any, is uploaded and named in the description.
  const offersFrontend = adding && target === null;
  const [frontend, setFrontend] = useState(false);
  const [pkg, setPkg] = useState(NO_PACKAGE);
  // Turning Frontend off drops the package choice. The switch renders each press at once (flushSync), as the
  // checkbox it replaced did, so a quick off-and-on still closes the package field and drops its zip.
  const turnFrontend = (on) => {
    setFrontend(on);
    if (!on) setPkg(NO_PACKAGE);
  };
  const run = useSteps();
  // Add and Edit open in a dialog (a full-height sheet on a phone). Close and Cancel shut it unsent; Escape and
  // a press on the backdrop do too, asking first ("leaving") when something was changed.
  const popup = !embedded && (phase === "editing" || phase === "asking" || phase === "sending" || phase === "steps" || phase === "leaving");
  const opener = useRef(null);
  const box = useRef(null);
  const close = () => {
    setNote("");
    setConflict(false);
    setPhase("idle");
    if (embedded) onClose();
  };
  const changed = draft !== null && (JSON.stringify(draft) !== JSON.stringify(adding ? featureDraft({}) : opened) || frontend);
  const dismiss = () => {
    if (phase === "leaving") setPhase("editing");
    else if (phase === "editing" || phase === "asking") {
      if (changed) setPhase("leaving");
      else close();
    }
  };
  // The steps after a save are over (or given up on): the feature is saved either way.
  const finishSteps = () => {
    run.start([], {}, () => {});
    turnFrontend(false);
    if (embedded) {
      onFinished(doneText);
      return;
    }
    setPhase("idle");
    control.onDone();
  };
  useEffect(() => {
    if (!popup || phase === "sending" || phase === "steps") return undefined;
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
    if (onSending !== null) onSending(phase === "sending" || run.working);
  }, [phase, run.working]);
  const open = async () => {
    setNote("");
    setConflict(false);
    if (adding) {
      setPressed(false);
      turnFrontend(false);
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
      if (response.ok && offersFrontend && frontend) {
        // Saved; the kind and the package follow, each step shown, the feature kept whatever they do.
        setPhase("steps");
        startPackageRun(run, control, fields.name, pkg, (ok) => { if (ok && !embedded) control.onDone(); }, { kind: true, saved: "Saved " + fields.name + "." });
        return;
      }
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
          {offersFrontend ? (
            <div className="settings-row settings-check" data-editor-frontend-row>
              <button type="button" role="switch" className="follow-switch" data-editor-frontend aria-checked={frontend ? "true" : "false"} onClick={() => flushSync(() => turnFrontend(!frontend))}>
                <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
                <span>Frontend</span>
              </button>
            </div>
          ) : null}
          {offersFrontend && frontend ? <PackageField pkg={pkg} onChange={setPkg} featureName={fields.name} /> : null}
          {extra}
          {blocked !== null ? <p className="field-hint muted" data-add-blocked>{blocked}</p> : null}
          <div className="feature-editor-actions">
            <button type="button" className="primary-button" data-feature-save disabled={nameProblem !== null || blocked !== null || (offersFrontend && frontend && (pkg.reading || packageProblem(pkg, fields.name) !== null))} onClick={() => { setNote(""); setConflict(false); if (adding && addedNameProblem(fields.name, features) !== null) { setPressed(true); return; } setPhase("asking"); }}><Icon name="check" size={16} />{adding ? "Add" : "Save"}</button>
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
      {phase === "steps" ? (
        <div className="package-upload" data-feature-steps>
          <StepList run={run} />
          {run.settled ? <button type="button" data-steps-done onClick={finishSteps}>Done</button> : null}
        </div>
      ) : null}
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
              <button type="button" className="icon-button" data-modal-close aria-label="Close" disabled={phase === "sending" || (phase === "steps" && !run.settled)} onClick={phase === "steps" ? finishSteps : close}><Icon name="close" size={18} /></button>
            </div>
            {parts}
          </div>
        </div>
      ) : parts}
    </div>
  );
}
