// A quick fix ready to merge, at the top of its run page: what the person decides from (the diff, the related
// tests that ran, the review round and how each finding was settled, the full suite left to CI, and each round's
// note and diff) and the three ways on: Merge into {target}, Send back with a note, Drop. Only a merge-local
// project's quick fix is merged here: one of a project that delivers by review shows its PR/MR's link, or why it
// is not merged here and Drop.
import { useEffect, useState } from "react";
import { Icon } from "../icons.jsx";
import { actionRequest, controlPath, jsonOrNull } from "../api.js";
import { RUN_ID, safeHttpsLink } from "../lib/paths.js";
import { Confirm } from "./dialogs.jsx";
import { DesignImage, useDesignImages } from "./design.jsx";
import { RunAction } from "./run-action.jsx";

const TEST_RESULTS = { passed: "passed", failed: "failed", skipped: "were skipped" };

const text = (value) => (typeof value === "string" ? value : "");
const listOf = (value) => (Array.isArray(value) ? value : []);

// What an empty diff says: "no changes" only when nothing changed; a diff the limit left unread or git could not read says so.
const EMPTY_DIFF = { not_shown: "Not shown: diff limit reached.", truncated: "Not shown: diff limit reached.", unreadable: "Could not read the diff." };

// Whether a diff (or a round) was cut: the limit stopped it, was reached before it, or git could not read it.
const isCut = (part) => part !== null && typeof part === "object" && (part.truncated === true || Object.hasOwn(EMPTY_DIFF, part.diff_state));

// A diff as the server shows it: each file's path, then its hunks.
function Diff({ files, state }) {
  const shown = listOf(files).filter((file) => file !== null && typeof file === "object" && typeof file.path === "string");
  if (shown.length === 0) return <p className="muted" data-quick-fix-empty={text(state) || "no_changes"}>{Object.hasOwn(EMPTY_DIFF, state) ? EMPTY_DIFF[state] : "No changes."}</p>;
  return (
    <ul>
      {shown.map((file) => (
        <li key={file.path} data-quick-fix-file>
          <code>{file.path}</code>
          {listOf(file.hunks).filter((hunk) => typeof hunk === "string").map((hunk, index) => <pre key={index} className="delivery-hunk">{hunk}</pre>)}
        </li>
      ))}
    </ul>
  );
}

function RelatedTests({ tests }) {
  if (tests === null || typeof tests !== "object") return <p className="muted">No related tests recorded.</p>;
  const result = Object.hasOwn(TEST_RESULTS, tests.result) ? TEST_RESULTS[tests.result] : String(tests.result);
  const commands = listOf(tests.commands).filter((command) => typeof command === "string");
  const ran = commands.length === 0 ? "" : ": " + commands.join("; ");
  return (
    <>
      <p data-quick-fix-tests={String(tests.result)}>{"Related tests " + result + ran}</p>
      {text(tests.reason) === "" ? null : <p className="muted">{tests.reason}</p>}
    </>
  );
}

function ReviewRound({ findings }) {
  const shown = listOf(findings).filter((finding) => finding !== null && typeof finding === "object");
  if (shown.length === 0) return <p className="muted">The review round found nothing.</p>;
  return (
    <ul>
      {shown.map((finding, index) => (
        <li key={text(finding.id) || index} data-quick-fix-finding={text(finding.status)}>{text(finding.id) + " (" + text(finding.severity) + "): " + text(finding.claim) + " — " + (text(finding.status) || "open")}</li>
      ))}
    </ul>
  );
}

// Each round of the quick fix, oldest first: the note it was sent back with (none for the first) and its diff.
function Rounds({ rounds }) {
  const shown = listOf(rounds).filter((round) => round !== null && typeof round === "object");
  if (shown.length < 2) return null;
  return (
    <>
      <h4>Rounds</h4>
      <ol>
        {shown.map((round, index) => (
          <li key={text(round.run) || index} data-quick-fix-round>
            <p>{"Round " + (index + 1) + (text(round.run) === "" ? "" : " (" + round.run + ")")}</p>
            {text(round.note) === "" ? null : (
              <p>
                <span className="muted">Sent back with: </span>
                <span>{round.note}</span>
              </p>
            )}
            <Diff files={round.diff} state={round.diff_state} />
          </li>
        ))}
      </ol>
    </>
  );
}

// Above the diff and next to Merge when anything was cut: which files are not shown and how to see them.
function CutWarning({ fix }) {
  const rounds = listOf(fix.rounds);
  if (!isCut(fix) && !rounds.some(isCut)) return null;
  const names = [fix, ...rounds].flatMap((part) => (part !== null && typeof part === "object" ? listOf(part.omitted) : [])).filter((name) => typeof name === "string");
  const unique = [...new Set(names)];
  const range = text(fix.base) === "" || text(fix.branch) === "" ? "" : "git diff " + fix.base + ".." + fix.branch;
  return (
    <p role="alert" className="error-text" data-quick-fix-cut>
      {"Part of this diff is not shown, so do not merge on what is here alone." +
        (unique.length === 0 ? "" : " Not shown: " + unique.join(", ") + ".") +
        (range === "" ? "" : " To see all of it, run `" + range + "` in the worktree.")}
    </p>
  );
}

const isObject = (value) => value !== null && typeof value === "object";

// The pages the quick fix's session named, as captured at each viewport beside the diff: a page wider than its
// viewport is flagged, and a page or a whole run with nothing captured says why instead of showing nothing.
function PageScreenshots({ record, source }) {
  const images = useDesignImages(source);
  const [enlarged, setEnlarged] = useState(null);
  useEffect(() => {
    if (enlarged === null) return undefined;
    const onKeyDown = (event) => {
      if (event.key === "Escape") setEnlarged(null);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [enlarged]);
  const pages = listOf(record.pages).filter(isObject);
  return (
    <div data-quick-fix-screenshots={text(record.status)}>
      <h4>Page screenshots</h4>
      {text(record.reason) === "" ? null : <p className="muted" data-quick-fix-screenshots-reason>{record.reason}</p>}
      {pages.map((page, index) => (
        <div key={text(page.route) || index} className="design-viewport" data-quick-fix-page={text(page.route)}>
          <h5><code>{text(page.route)}</code></h5>
          {text(page.not_captured) === "" ? null : <p className="design-image-note muted" data-quick-fix-not-captured>{"Not captured: " + page.not_captured}</p>}
          {listOf(page.screenshots).filter(isObject).map((shot) => {
            const viewport = text(shot.viewport);
            const label = "Screenshot of " + text(page.route) + ", " + viewport + " (" + text(String(shot.viewport_width)) + "px wide)";
            return (
              <div key={viewport} data-quick-fix-shot={viewport}>
                {source === null ? <p className="design-image-note muted">{label + ": image not available"}</p> : <DesignImage images={images} source={source} path={text(shot.image)} label={label} kind="capture" onEnlarge={setEnlarged} />}
                {shot.scrolls_sideways === true ? <p className="error-text" data-quick-fix-scrolls-sideways>{"Scrolls sideways: the page is " + String(shot.image_width) + "px wide in a " + String(shot.viewport_width) + "px viewport."}</p> : null}
              </div>
            );
          })}
        </div>
      ))}
      {enlarged === null ? null : (
        <div className="design-zoom" role="dialog" aria-modal="true" aria-label={enlarged.label} data-design-zoom onClick={() => setEnlarged(null)}>
          <button type="button" className="design-zoom-close" aria-label="Close" data-design-zoom-close onClick={() => setEnlarged(null)}><Icon name="close" size={20} /></button>
          <img src={enlarged.url} alt={enlarged.label} />
        </div>
      )}
    </div>
  );
}

// Nothing when the run kept no screenshots record (no page changed).
function Screenshots({ record, source }) {
  return isObject(record) ? <PageScreenshots record={record} source={source} /> : null;
}

// Send back with a note: the run resumes in its own session with the note; a blank note is not sent.
// `initial` is the note it starts with (a failed CI pipeline's note); what the person types replaces it.
function SendBack({ runId, control, initial }) {
  const [phase, setPhase] = useState("idle");
  const [typed, setTyped] = useState(null);
  const note = typed === null ? initial : typed;
  const [said, setSaid] = useState("");
  const send = async () => {
    setPhase("sending");
    let why = "The action could not be completed.";
    try {
      const response = await actionRequest(controlPath(control, "runs/" + encodeURIComponent(runId) + "/resume"), control.token, { answer: note.trim() });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        const next = body !== null && typeof body.run === "string" ? body.run : "";
        setSaid(next === "" ? "Sent back with your note." : "Sent back with your note as run " + next + ".");
        setPhase("done");
        control.onDone();
        return;
      }
      if (response.status === 403) why = "Not allowed.";
      else if (body !== null && typeof body.error === "string") why = body.error;
    } catch (unreachable) {
      why = "The server could not be reached.";
    }
    setSaid(why);
    setPhase("asking");
  };
  return (
    <div className="run-action">
      {phase === "idle" ? <button type="button" data-quick-fix-send-back onClick={() => { setSaid(""); setPhase("asking"); }}><Icon name="rotate" size={16} />Send back</button> : null}
      {phase === "asking" || phase === "sending" ? (
        <Confirm question={"Send " + runId + " back to its session with this note?"} answer="Yes, send back" tone="primary" busy={phase === "sending"} blocked={note.trim() === ""} onConfirm={send} onCancel={() => setPhase("idle")}>
          <label className="field">
            <span>What is still wrong</span>
            <textarea data-quick-fix-note rows={3} value={note} maxLength={8000} onChange={(event) => setTyped(event.target.value)} />
          </label>
        </Confirm>
      ) : null}
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {said !== "" ? <span role="status" className={phase === "done" ? "run-action-note" : "run-action-note error-text"}>{said}</span> : null}
    </div>
  );
}

// What a review link opens: the MR on GitLab (gitlab.com or any merge-request path), the PR on GitHub, else the review.
function reviewLinkLabel(href) {
  const url = new URL(href);
  if (url.hostname === "gitlab.com" || url.pathname.includes("/-/merge_requests/")) return "Open MR";
  if (url.hostname === "github.com" || url.pathname.includes("/pull/")) return "Open PR";
  return "Open review";
}

// A quick fix of a project that delivers by review, once it opened its PR/MR: the link to it, never a merge here.
function QuickFixInReview({ fix, source }) {
  const href = safeHttpsLink(fix.review_url);
  return (
    <section className="delivery-review quick-fix" data-quick-fix aria-label="Quick fix">
      <h3>Quick fix in review</h3>
      {href === null ? null : (
        <p>
          <a href={href} target="_blank" rel="noreferrer" data-quick-fix-review>{reviewLinkLabel(href)}</a>
        </p>
      )}
      <Screenshots record={fix.screenshots} source={source} />
      <p className="muted" data-quick-fix-full-suite>{text(fix.full_suite) || "full suite left to CI"}</p>
    </section>
  );
}

const CI_POLL_MS = 3000;

// What the CI watch of a quick fix that changed CI files says: nothing is merged before its pipeline passed.
const CI_SAYS = {
  not_pushed: "Its branch is not pushed yet: push it and watch CI before merging.",
  watching: "Its branch is pushed; watching its pipeline…",
  passed: "The pipeline passed.",
  failed: "The pipeline failed.",
};

// While the pipeline is watched, the page reads the run again every few seconds until the watch is over.
function CiSection({ ci, control }) {
  const state = text(ci.state);
  useEffect(() => {
    if (state !== "watching" || control === null) return undefined;
    const timer = setInterval(control.onDone, CI_POLL_MS);
    return () => clearInterval(timer);
  }, [state, control]);
  const files = listOf(ci.files).filter((file) => typeof file === "string");
  const failing = listOf(ci.failing).filter((name) => typeof name === "string");
  const says = Object.hasOwn(CI_SAYS, state) ? CI_SAYS[state] : "The watch ended without a result" + (text(ci.reason) === "" ? "." : ": " + ci.reason);
  return (
    <div data-quick-fix-ci={state}>
      <h4>CI</h4>
      <p>{"It changed " + files.join(", ") + ". " + says + (state === "failed" && failing.length > 0 ? " Failing: " + failing.join(", ") + "." : "")}</p>
      {text(ci.log_tail) === "" ? null : <pre className="delivery-hunk" data-quick-fix-ci-log>{ci.log_tail}</pre>}
    </div>
  );
}

// After the push is accepted the watch starts a moment later: read the run again until it says so.
function PushAndWatch({ runId, target, path, control }) {
  const [pushed, setPushed] = useState(false);
  useEffect(() => {
    if (!pushed) return undefined;
    let ticks = 0;
    const timer = setInterval(() => {
      ticks += 1;
      control.onDone();
      if (ticks >= 10) setPushed(false);
    }, CI_POLL_MS);
    return () => clearInterval(timer);
  }, [pushed]);
  return <RunAction kind="quick-fix-push-ci" tone="primary" icon="arrowUp" label="Push and watch CI" question={"Push the branch of " + runId + " and watch its pipeline? " + target + " is not pushed."} path={path} token={control.token} onDone={() => { setPushed(true); control.onDone(); }} done={() => "Pushing the branch of " + runId + " and watching its pipeline."} />;
}

export function QuickFix({ run, control, source = null }) {
  const fix = run.quick_fix;
  if (fix === null || typeof fix !== "object") return null;
  if (fix.ready !== true) return text(fix.review_url) === "" ? null : <QuickFixInReview fix={fix} source={source} />;
  const target = text(fix.target) || "the target";
  const offered = listOf(fix.actions);
  const path = (tail) => controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/" + tail);
  // Only a merge-local project's quick fix is merged here; the server says which ways on it offers.
  const actions = control === null || !RUN_ID.test(run.run_id) ? null : (
    <div className="run-actions">
      {offered.includes("push_and_watch_ci") ? <PushAndWatch runId={run.run_id} target={target} path={path("push-ci")} control={control} /> : null}
      {offered.includes("merge") ? <RunAction kind="quick-fix-merge" tone="primary" icon="check" label={"Merge into " + target} question={"Merge " + run.run_id + " into " + target + "? Its full suite is left to CI."} path={path("accept")} token={control.token} onDone={control.onDone} done={() => "Merging " + run.run_id + " into " + target + "."} /> : null}
      {offered.includes("send_back") ? <SendBack runId={run.run_id} control={control} initial={isObject(fix.ci) ? text(fix.ci.send_back_note) : ""} /> : null}
      {offered.includes("drop") ? <RunAction kind="quick-fix-drop" tone="danger" label="Drop" question={"Drop " + run.run_id + "? It ends without merging, its entry goes back to pending, and its branch is kept."} path={path("stop")} token={control.token} onDone={control.onDone} done={() => "Dropped " + run.run_id + "."} /> : null}
    </div>
  );
  const refused = text(fix.merge_refused);
  return (
    <section className="delivery-review quick-fix" data-quick-fix aria-label="Quick fix">
      <h3>{refused === "" ? "Quick fix ready to merge" : "Quick fix not merged here"}</h3>
      {refused === "" ? null : <p data-quick-fix-merge-refused>{refused}</p>}
      {actions}
      {isObject(fix.ci) ? <CiSection ci={fix.ci} control={control} /> : null}
      <CutWarning fix={fix} />
      <h4>Changes</h4>
      <Diff files={fix.diff} state={fix.diff_state} />
      <Screenshots record={fix.screenshots} source={source} />
      <h4>Tests</h4>
      <RelatedTests tests={fix.tests} />
      <p className="muted" data-quick-fix-full-suite>{text(fix.full_suite) || "full suite left to CI"}</p>
      <h4>Review round</h4>
      <ReviewRound findings={fix.review} />
      <Rounds rounds={fix.rounds} />
    </section>
  );
}
