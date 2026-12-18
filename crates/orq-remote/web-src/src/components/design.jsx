import { useEffect, useMemo, useRef, useState } from "react";
import { StatusPill } from "../badge.jsx";
import { Icon } from "../icons.jsx";
import { controlPath, get } from "../api.js";
import { RECONNECT_MS } from "../lib/connection.js";
import { designGroupOf, designOf, listOf, sizeOf, textOr } from "../lib/design.js";
import { RUN_ID } from "../lib/paths.js";
import { FeatureState } from "./feature-state.jsx";
import { resumedNote } from "./row-actions.jsx";
import { RunAction } from "./run-action.jsx";

// The design review of a frontend run, read-only: a round's verdict, per viewport the reference beside each capture,
// the issues grouped by section, then suggestions, the checks not assessed and what blocked the review. The latest
// round shows first; the others open from the round buttons. Images come from the run's image route with the page's
// own auth, as blobs, so a token session sees them too.
const DESIGN_VERDICTS = { pass: "Pass", changes_required: "Changes required", blocked: "Blocked" };
const DESIGN_SEVERITIES = { critical: "Critical", major: "Major", minor: "Minor" };
const DESIGN_STATUSES = { open: "Open", resolved: "Resolved", regressed: "Regressed" };
const DESIGN_IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];

// Which member of how many a design group run is at, on its row of the runs list: "3 of 7".
export function GroupAt({ run }) {
  const group = run.design_group;
  if (group === null || typeof group !== "object" || !Number.isInteger(group.at) || !Number.isInteger(group.of)) return null;
  return <span className="run-group muted" data-run-group="" title="Design group member">{group.at + " of " + group.of}</span>;
}

// What a design group member is doing, in words, and the tone of its pill.
function memberStateOf(member) {
  const round = member.round === null ? "" : " " + member.round;
  switch (member.state) {
    case "waiting": return ["Waiting", "status-queued", "dots"];
    case "implementing": return ["Implementing", "status-running", "play"];
    case "gate": return ["Gate", "status-running", "play"];
    case "design": return [member.round === null ? "Design review" : "Design round" + round, "status-running", "play"];
    case "passed": return ["Passed", "status-completed", "check"];
    // Where it stopped is its step's: a member taken back to its gate keeps its earlier rounds, but did not stop in one.
    case "stopped":
      if (member.step === "implement") return ["Stopped while implementing", "status-failed", "close"];
      if (member.step === "gate") return ["Stopped at the gate", "status-failed", "close"];
      return [member.round === null ? "Stopped" : "Stopped in design round" + round, "status-failed", "close"];
    default: return ["Unknown", "status-queued", "flag"];
  }
}

// A design group run's members in order, each with its state and the components it covers, then each member's
// design rounds under it; the newest member with rounds is open, the others fold away.
export function DesignGroup({ group, source }) {
  const withRounds = group.members.filter((member) => member.design !== null);
  const newest = withRounds.length === 0 ? null : withRounds[withRounds.length - 1].feature;
  return (
    <section className="design-group" aria-label="Design group" data-design-group>
      <div className="design-review-head">
        <h3>Design group</h3>
        {group.at === null ? null : <span className="muted" data-design-group-at>{"Member " + group.at + " of " + group.of}</span>}
      </div>
      <ol className="design-group-members">
        {group.members.map((member) => {
          const [label, tone, icon] = memberStateOf(member);
          return (
            <li key={member.feature} className="design-group-member" data-group-member={member.feature} data-member-state={member.state}>
              <span className="design-group-member-name">{member.feature}</span>
              <StatusPill label={label} icon={icon} tone={tone} />
              {member.awaitingDelivery ? <FeatureState status="awaiting_delivery" /> : null}
              {member.components.length === 0 ? null : <span className="muted design-group-components" data-member-components>{member.components.join(", ")}</span>}
            </li>
          );
        })}
      </ol>
      {withRounds.map((member) => (
        <MemberDesign key={member.feature} member={member} open={member.feature === newest} source={source} />
      ))}
    </section>
  );
}

// One member's design rounds, folded unless `open`. A folded member's rounds are drawn (and their images asked
// for) only once it is first opened; after that they stay, so folding it again keeps what was picked.
function MemberDesign({ member, open, source }) {
  const [seen, setSeen] = useState(open);
  const shown = seen || open;
  return (
    <details className="design-group-member-design" data-member-design={member.feature} open={open} onToggle={(event) => { if (event.currentTarget.open) setSeen(true); }}>
      <summary>{member.feature}</summary>
      {shown ? <DesignReview design={member.design} source={source} /> : null}
    </details>
  );
}

// The run's design review, read again from the run page each time a design review event arrives live, so a
// round that ends while the page is open shows without a reload. `onFresh` takes each batch of live events. A
// read that fails is tried again every few seconds, a few times, so the last design event of a run still shows.
const DESIGN_REFRESH_TRIES = 5;
export function useLiveDesign(run, follow) {
  const [read, setRead] = useState(null);
  const asking = useRef({ controller: null, timer: null });
  const stop = () => {
    if (asking.current.controller !== null) asking.current.controller.abort();
    if (asking.current.timer !== null) clearTimeout(asking.current.timer);
    asking.current = { controller: null, timer: null };
  };
  useEffect(() => {
    setRead(null);
    return stop;
  }, [run]);
  const ask = (tries) => {
    const controller = new AbortController();
    asking.current = { controller, timer: null };
    const again = () => {
      if (controller.signal.aborted || tries <= 1) return;
      asking.current.timer = setTimeout(() => ask(tries - 1), RECONNECT_MS);
    };
    (async () => {
      try {
        const response = await get(follow.base, follow.token, controller.signal);
        if (controller.signal.aborted) return;
        if (response.status === 401) return;
        const body = response.ok ? await response.json() : null;
        if (controller.signal.aborted) return;
        if (body === null || typeof body !== "object" || body.run === null || typeof body.run !== "object") {
          again();
          return;
        }
        const design = designOf(body.run);
        const group = designGroupOf(body.run);
        if (design !== null || group !== null) setRead({ design, group });
      } catch (failure) {
        again();
      }
    })();
  };
  const onFresh = (fresh) => {
    // A design group member's step moves its members on as a design review event moves its rounds.
    if (follow === null || !fresh.some((event) => event.stage === "design_review" || (typeof event.kind === "string" && event.kind.startsWith("design_group.")))) return;
    stop();
    ask(DESIGN_REFRESH_TRIES);
  };
  return read === null ? { design: designOf(run), group: designGroupOf(run), onFresh } : { ...read, onFresh };
}

// Issues grouped by section, sections in the order the review first names them.
function bySection(issues) {
  const groups = new Map();
  for (const issue of issues) {
    if (issue === null || typeof issue !== "object") continue;
    const section = textOr(issue.section, "Other") || "Other";
    if (!groups.has(section)) groups.set(section, []);
    groups.get(section).push(issue);
  }
  return [...groups.entries()];
}

// The design images of one run page, each fetched once however often it shows (a reference sits beside every
// capture of its viewport) and kept as a blob URL until the panel goes or shows another run.
export function useDesignImages(source) {
  const base = source === null ? null : source.base;
  const images = useMemo(() => ({ controller: new AbortController(), asked: new Map(), urls: [] }), [base]);
  useEffect(() => () => {
    images.controller.abort();
    for (const url of images.urls) URL.revokeObjectURL(url);
  }, [images]);
  return images;
}

// The blob URL of the design image at `path`, or null when it cannot be shown; asked for once per page while
// it is on the way or once it came. One that failed is forgotten, so the next time it shows asks again.
function designImageUrl(images, source, path) {
  if (!images.asked.has(path)) {
    const asking = (async () => {
      try {
        const response = await get(source.base + "/design/image?path=" + encodeURIComponent(path), source.token, images.controller.signal);
        if (response.status === 401) return null;
        const data = response.ok ? await response.json() : null;
        if (data === null || typeof data !== "object" || !DESIGN_IMAGE_TYPES.includes(data.content_type) || typeof data.data !== "string") return null;
        const raw = atob(data.data);
        const bytes = new Uint8Array(raw.length);
        for (let at = 0; at < raw.length; at += 1) bytes[at] = raw.charCodeAt(at);
        const url = URL.createObjectURL(new Blob([bytes], { type: data.content_type }));
        images.urls.push(url);
        return url;
      } catch (error) {
        return null;
      }
    })();
    images.asked.set(path, asking);
    asking.then((url) => {
      if (url === null && images.asked.get(path) === asking) images.asked.delete(path);
    });
  }
  return images.asked.get(path);
}

// One design image as a blob URL, fetched with the page's auth through the panel's shared images.
function useDesignImage(images, source, path) {
  const [url, setUrl] = useState(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (source === null || path === "") return undefined;
    let current = true;
    setUrl(null);
    setFailed(false);
    designImageUrl(images, source, path).then((made) => {
      if (!current) return;
      if (made === null) setFailed(true);
      else setUrl(made);
    });
    return () => {
      current = false;
    };
  }, [images, path]);
  return { url, failed };
}

// A reference or capture: a button that opens it large; a capture that failed says why instead.
export function DesignImage({ images, source, path, label, kind, failure = null, onEnlarge }) {
  const { url, failed } = useDesignImage(images, failure === null ? source : null, failure === null ? path : "");
  const marker = { ["data-design-" + kind]: "" };
  let body;
  if (failure !== null) body = <p className="design-image-note error-text">{"Not captured: " + failure}</p>;
  else if (url !== null) body = <button type="button" className="design-image-open" aria-label={"Enlarge " + label} onClick={() => onEnlarge({ url, label })}><img src={url} alt={label} /></button>;
  else body = <p className="design-image-note muted">{failed ? "Image not available" : "Loading…"}</p>;
  return (
    <figure className="design-image" {...marker}>
      {body}
      <figcaption>{label}</figcaption>
    </figure>
  );
}

// The tone and icon of each design verdict, severity and status; one the page does not know is queued-grey.
const DESIGN_TONES = {
  pass: ["status-completed", "check"], resolved: ["status-completed", "check"],
  changes_required: ["status-waiting", "alert"], major: ["status-waiting", "alert"], open: ["status-waiting", "doc"],
  blocked: ["status-failed", "close"], critical: ["status-failed", "alert"], regressed: ["status-failed", "close"],
  minor: ["status-queued", "dots"],
};

function DesignPill({ kind, value, words, ...rest }) {
  const known = Object.hasOwn(words, value) && words[value];
  const [tone, icon] = known && Object.hasOwn(DESIGN_TONES, value) ? DESIGN_TONES[value] : ["status-queued", "flag"];
  return <StatusPill label={known ? words[value] : "Unknown"} icon={icon} tone={tone} className={"design-" + kind + " design-" + kind + "-" + (known ? value : "unknown")} {...rest} />;
}

function DesignIssue({ issue }) {
  const severity = textOr(issue.severity);
  const status = textOr(issue.status);
  return (
    <li className="design-issue" data-design-issue={textOr(issue.id)}>
      <div className="design-issue-head">
        {issue.from_person === true ? (
          <StatusPill label="From you" icon="pencil" tone="neutral" className="design-from-person" data-from-person="" />
        ) : null}
        <DesignPill kind="severity" value={severity} words={DESIGN_SEVERITIES} />
        <DesignPill kind="status" value={status} words={DESIGN_STATUSES} />
        {typeof issue.viewport === "string" && issue.viewport !== "" ? <span className="muted">{issue.viewport}</span> : null}
      </div>
      <dl className="design-issue-detail">
        <dt>Expected</dt>
        <dd>{textOr(issue.expected)}</dd>
        <dt>Actual</dt>
        <dd>{textOr(issue.actual)}</dd>
        {typeof issue.needs_file === "string" ? (
          <>
            <dt>Needs</dt>
            <dd><code>{issue.needs_file}</code></dd>
          </>
        ) : (
          <>
            <dt>Fix direction</dt>
            <dd>{textOr(issue.fix_direction)}</dd>
          </>
        )}
      </dl>
    </li>
  );
}

export function DesignReview({ design, source }) {
  const latest = design.rounds.length - 1;
  // null follows the latest round, so a round that arrives live shows; a round picked by hand stays.
  const [picked, setPicked] = useState(null);
  const at = picked === null ? latest : Math.min(picked, latest);
  const [enlarged, setEnlarged] = useState(null);
  const images = useDesignImages(source);
  useEffect(() => {
    if (enlarged === null) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape") setEnlarged(null);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [enlarged]);
  const round = design.rounds[at];
  const verdict = textOr(round.verdict);
  const issues = listOf(round.issues);
  const suggestions = listOf(round.suggestions).filter((line) => typeof line === "string");
  const unassessed = listOf(round.not_assessed).filter((check) => check !== null && typeof check === "object");
  const blockers = listOf(round.blockers).filter((line) => typeof line === "string");
  return (
    <section className="design-review" aria-label="Design review" data-design-review>
      <div className="design-review-head">
        <h3>Design review</h3>
        <DesignPill kind="verdict" value={verdict} words={DESIGN_VERDICTS} data-design-verdict />
        <span className="muted" data-design-round>{"Round " + round.round + (design.of === null ? "" : " of " + design.of)}</span>
      </div>
      {design.rounds.length < 2 ? null : (
        <div className="segmented design-rounds" role="group" aria-label="Round">
          {design.rounds.map((each, index) => <button key={each.round} type="button" aria-pressed={index === at ? "true" : "false"} data-design-pick={each.round} onClick={() => { setEnlarged(null); setPicked(index); }}>{"Round " + each.round}</button>)}
        </div>
      )}
      {typeof round.reason === "string" && round.reason !== "" ? <p className="design-reason">{round.reason}</p> : null}
      {listOf(round.viewports).filter((viewport) => viewport !== null && typeof viewport === "object").map((viewport) => {
        const name = textOr(viewport.name);
        const size = sizeOf(viewport.width, viewport.height);
        const captures = listOf(viewport.captures).filter((capture) => capture !== null && typeof capture === "object");
        return (
          <div key={name} className="design-viewport" data-design-viewport={name}>
            <h4>{size === null ? name : name + " · " + size}</h4>
            {(captures.length === 0 ? [null] : captures).map((capture, at) => (
              <div key={at} className="design-pair">
                {typeof viewport.reference === "string" ? <DesignImage images={images} source={source} path={viewport.reference} label={"Reference, " + name} kind="reference" onEnlarge={setEnlarged} /> : <p className="design-image-note muted" data-design-rules-only="">Rules only: no reference image, reviewed against RESPONSIVE.md, UX.md and DESIGN.md</p>}
                {capture === null ? <p className="design-image-note muted">No capture</p> : <DesignImage images={images} source={source} path={textOr(capture.image)} label={"Capture of " + textOr(capture.route, "/") + ", " + name} kind="capture" failure={typeof capture.failure === "string" ? capture.failure : null} onEnlarge={setEnlarged} />}
              </div>
            ))}
          </div>
        );
      })}
      <h4>Issues</h4>
      {issues.length === 0 ? <p className="muted">No issues.</p> : bySection(issues).map(([section, inSection]) => (
        <div key={section} className="design-section" data-design-section={section}>
          <h5>{section}</h5>
          <ul className="design-issues">{inSection.map((issue, at) => <DesignIssue key={at} issue={issue} />)}</ul>
        </div>
      ))}
      {suggestions.length === 0 ? null : (
        <>
          <h4>Suggestions</h4>
          <ul data-design-suggestions>{suggestions.map((line, at) => <li key={at}>{line}</li>)}</ul>
        </>
      )}
      {unassessed.length === 0 ? null : (
        <>
          <h4>Not assessed</h4>
          <ul data-design-not-assessed>{unassessed.map((check, at) => <li key={at}>{textOr(check.id) + (listOf(check.evidence).length === 0 ? "" : ": " + listOf(check.evidence).filter((line) => typeof line === "string").join("; "))}</li>)}</ul>
        </>
      )}
      {blockers.length === 0 ? null : (
        <>
          <h4>Blocked by</h4>
          <ul className="error-text" data-design-blockers>{blockers.map((line, at) => <li key={at}>{line}</li>)}</ul>
        </>
      )}
      {enlarged === null ? null : (
        <div className="design-zoom" role="dialog" aria-modal="true" aria-label={enlarged.label} data-design-zoom onClick={() => setEnlarged(null)}>
          <button type="button" className="design-zoom-close" aria-label="Close" data-design-zoom-close onClick={() => setEnlarged(null)}><Icon name="close" size={20} /></button>
          <img src={enlarged.url} alt={enlarged.label} />
        </div>
      )}
    </section>
  );
}

// A run that stopped for want of design files: each one, where it goes, why it is needed and, for a reference, the
// viewport size; Resume rechecks the folder and the page then shows what is still missing. Without remote
// actions it names the terminal command that resumes the run instead.
export function DesignFilesNeeded({ run, control }) {
  const needed = run.design_files_needed;
  if (needed === null || typeof needed !== "object") return null;
  const files = listOf(needed.files).filter((file) => file !== null && typeof file === "object" && typeof file.path === "string");
  // The package folder the run reads (a shared one for a feature in it), else its feature's own.
  const pkg = textOr(needed.package, textOr(needed.feature, run.feature));
  const path = (tail) => controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/" + tail);
  const resume = control === null || !RUN_ID.test(run.run_id) ? null : <RunAction kind="resume" tone="primary" icon="rotate" label="Resume" question={(reply) => (typeof reply.next === "string" ? "Resume " + run.run_id + " from " + reply.next + "?" : null)} path={path("resume")} check={path("resume-check")} token={control.token} onDone={control.onDone} done={(next, reply, answered) => resumedNote(next, answered)} />;
  return (
    <section className="design-files-needed" aria-label="Design files needed" data-design-files-needed>
      <h3>Design files needed</h3>
      {resume !== null ? (
        <p>{"Add these to designs/" + pkg + "/, then resume."}</p>
      ) : (
        <p>{"Add these to designs/" + pkg + "/, then resume from the terminal: "}<code>{"orq run resume " + run.run_id}</code></p>
      )}
      <ul className="design-needed-files">
        {files.map((file) => {
          const viewport = file.viewport !== null && typeof file.viewport === "object" ? sizeOf(file.viewport.width, file.viewport.height) : null;
          return (
            <li key={file.path} data-design-needed-file={file.path}>
              <code>{file.path}</code>
              <span>{textOr(file.what)}</span>
              {typeof file.why === "string" && file.why !== "" ? <span className="muted">{file.why}</span> : null}
              {viewport === null ? null : <span>{"Viewport: " + viewport}</span>}
            </li>
          );
        })}
      </ul>
      {resume}
    </section>
  );
}

