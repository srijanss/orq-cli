// The run page: the run's card, its steps and events as they happen, and its Logs tab.
import { useEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { actionRequest, controlPath, get, jsonOrNull } from "../api.js";
import { isPlainLeftClick, navigate } from "../router.js";
import { RECONNECT_MS } from "../lib/connection.js";
import { ledgerKindOf } from "../lib/features.js";
import { LOG_FILE } from "../lib/logs.js";
import { RUN_ID, featureHref } from "../lib/paths.js";
import { ACCEPTABLE, DELIVERED, endingReasonOf, isOrchestration } from "../lib/runs.js";
import { epochTime, spanText, validTime } from "../lib/time.js";
import { CleanupCard } from "../components/cleanup-card.jsx";
import { DeliveryReview, NOTE_LIMIT, ReviewedBy, Usage, offersSendBack } from "../components/delivery-review.jsx";
import { DirtyCheckout } from "../components/dirty-checkout.jsx";
import { FeatureLink } from "../components/feature-state.jsx";
import { RunLogs } from "../components/logs.jsx";
import { Moment } from "../components/moment.jsx";
import { Unpushed } from "../components/push.jsx";
import { RowActions } from "../components/row-actions.jsx";
import { RunAction } from "../components/run-action.jsx";
import { RunState } from "../components/run-state.jsx";
import { StepDetail } from "../components/step-detail.jsx";

const listOf = (value) => (Array.isArray(value) ? value : []);

// How a run delivers its work when it finishes, as its project's settings name it. Push is no longer
// offered; a run recorded with it still says what it was.
const RUN_DELIVERIES = { review: "Open review", push: "Push only (removed)", merge_local: "Merge locally" };

// The delivery a run's page shows: how a finished run was delivered, else the mode its project
// delivers by, or null when the run has none the page knows. An ending the page does not know
// falls back to the mode.
function deliveryOf(run) {
  if (run.state === "merged") return "Merged by hand";
  if (run.state === "completed" && typeof run.ending === "string" && Object.hasOwn(DELIVERED, run.ending)) return DELIVERED[run.ending];
  return typeof run.delivery === "string" && Object.hasOwn(RUN_DELIVERIES, run.delivery) ? RUN_DELIVERIES[run.delivery] : null;
}

// A run's id as a link to its page, or as plain text when it is not one.
function runLink(id, listPath) {
  if (!RUN_ID.test(id)) return id;
  const href = listPath + "/" + encodeURIComponent(id);
  return <a href={href} onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{id}</a>;
}

// The runs a resume joined this one to: the run that continued it, and the run it continued; null when the
// run names neither.
function ResumeLinks({ run, listPath }) {
  const linked = (id) => runLink(id, listPath);
  const parts = [];
  if (run.state === "resumed" && typeof run.resumed_as === "string") parts.push(<span key="as" data-resumed-as>{"Continued as "}{linked(run.resumed_as)}</span>);
  if (typeof run.resumed_from === "string") parts.push(<span key="from" data-resumed-from>{"Resumed from "}{linked(run.resumed_from)}</span>);
  return parts.length === 0 ? null : <p className="feature-detail-sub run-detail-sub run-resume-links">{parts}</p>;
}

// The answer the person who resumed this run gave its session, as the server shows it (redacted), as plain
// text; null when it was given none.
function ResumeAnswer({ run }) {
  if (typeof run.answer !== "string" || run.answer === "") return null;
  return (
    <div className="feature-detail-sub run-detail-sub run-answer" data-run-answer>
      <span className="muted">Answered when resumed:</span>
      <p className="run-answer-text" style={{ whiteSpace: "pre-wrap", margin: 0 }}>{run.answer}</p>
    </div>
  );
}

// The long text written for a coding session, folded under a line that says it is there.
function Folded({ label, children }) {
  return (
    <details data-advice-full>
      <summary style={{ cursor: "pointer" }}>{label}</summary>
      {children}
    </details>
  );
}

// The resumes orq did by itself of this run and the runs it continues, the first one first, each with the
// advice's answer it used (redacted by the server); null when there were none.
function AutoResumes({ run, listPath }) {
  const resumes = listOf(run.auto_resumes).filter((resume) => resume !== null && typeof resume === "object" && isText(resume.run_id));
  if (resumes.length === 0) return null;
  return (
    <ul className="feature-detail-sub run-resume-links" data-auto-resumes>
      {resumes.map((resume, at) => (
        <li key={at} data-auto-resume={resume.run_id}>
          {"orq resumed "}{runLink(resume.run_id, listPath)}{" by itself"}
          {isText(resume.resumed_as) ? <>{" as "}{runLink(resume.resumed_as, listPath)}</> : null}
          {Number.isInteger(resume.at) ? <>{" "}<Moment at={epochTime(resume.at)} /></> : null}
          {isText(resume.answer) ? (
            <>
              {", with the advice's answer"}
              <Folded label="The answer the session was given">
                <p className="run-answer-text" data-auto-resume-answer style={{ whiteSpace: "pre-wrap", margin: 0 }}>{resume.answer}</p>
              </Folded>
            </>
          ) : ", without an answer"}
        </li>
      ))}
    </ul>
  );
}

// "For you" on a run whose sessions finished their work but left tasks only a person can do, as their finish
// markers listed them; whatever state the run is in, they stay here. Entries that are not text are left out.
// Once the run ended well, a session looks into them: each answer shows under its message, and a message
// without one shows alone. A feature several answers suggest shows with the first of them. `onNote` puts an
// answer's note in the Send back field; null when the page has none.
function TasksForYou({ run, control, projectId, note, onNote }) {
  const tasks = Array.isArray(run.tasks_for_you) ? run.tasks_for_you.filter((task) => typeof task === "string" && task !== "") : [];
  if (tasks.length === 0) return null;
  const advice = isMessageAdvice(run.advice) ? run.advice : null;
  const answers = listOf(advice?.messages).filter((answer) => answer !== null && typeof answer === "object");
  const features = listOf(advice?.suggested_features).filter((feature) => feature !== null && typeof feature === "object" && isText(feature.name) && isText(feature.description));
  const offered = new Set();
  const shown = tasks.map((task) => {
    const answer = answers.find((one) => one.message === task) ?? null;
    const feature = features.find((one) => one.name === answer?.suggested) ?? null;
    const first = feature !== null && !offered.has(feature.name);
    if (first) offered.add(feature.name);
    return { task, answer, feature, first };
  });
  // The run was sent back, resumed or ended again since: its answers stay to read, but not to send back.
  const earlier = advice?.current !== true && shown.some(({ answer }) => answer !== null);
  return (
    <div className="banner waiting-banner" role="status" data-tasks-for-you>
      <Icon name="alert" size={18} />
      <div>
        <strong>For you</strong>
        {advice?.status === "working" ? <p className="muted" data-run-advice="working">Advice: a session is looking into these messages.</p> : null}
        {advice?.status === "none" && advice.current === true ? <p className="muted" data-run-advice="none">{isText(advice.reason) ? "There is no advice: " + advice.reason : "There is no advice."}</p> : null}
        {earlier ? <p className="muted" data-advice-earlier>The advice below was about an earlier ending of the run.</p> : null}
        <ul className="tasks-for-you">
          {shown.map(({ task, answer, feature, first }, at) => (
            <li key={at} data-task-for-you>
              {task}
              {answer === null ? null : (
                <MessageAdvice answer={answer} projectId={projectId} note={note} onNote={earlier ? null : onNote}>
                  {feature === null ? null : first ? (
                    <ul className="investigate-drafts"><SuggestedDraft draft={feature} runId={run.run_id} control={control} projectId={projectId} /></ul>
                  ) : (
                    <p className="muted">{"Suggested feature: " + feature.name + ", as above."}</p>
                  )}
                </MessageAdvice>
              )}
            </li>
          ))}
        </ul>
        {advice?.status === "advised" ? <ReviewedBy title="Advice" by={advice.given_by} /> : null}
        {advice === null ? null : <Usage usage={advice.usage} label="Advice tokens" />}
      </div>
    </div>
  );
}

const isText = (value) => typeof value === "string" && value !== "";

// Whether a run's advice is on the messages it left, not on why it stopped.
const isMessageAdvice = (advice) => advice !== null && typeof advice === "object" && advice.about === "messages";

// The answer to one message: what it means, what is recommended and why, and what that recommendation needs.
// `children` is the feature it suggests.
function MessageAdvice({ answer, projectId, note, onNote, children }) {
  const lines = { whiteSpace: "pre-wrap" };
  return (
    <div data-message-advice={answer.recommendation}>
      <p style={lines}>{answer.meaning}</p>
      <p><strong>{"Recommended: " + answer.recommendation}</strong></p>
      <p style={lines}>{answer.why}</p>
      {isText(answer.what_to_do) ? <p style={lines}>{answer.what_to_do}</p> : null}
      {isText(answer.question) ? <p style={lines}>{"Question: " + answer.question}</p> : null}
      {isText(answer.answer) ? <p style={lines}>{"Suggested answer: " + answer.answer}</p> : null}
      {isText(answer.note) ? (
        <>
          <Folded label="The full note for the coding session">
            <blockquote style={lines}>{answer.note}</blockquote>
          </Folded>
          {onNote === null ? null : <button type="button" className="secondary-button" data-use-note disabled={note.includes(answer.note)} onClick={() => onNote(answer.note)}>{note.includes(answer.note) ? "In the Send back note" : "Use as the Send back note"}</button>}
        </>
      ) : null}
      {isText(answer.covered_by) ? <p>{"Already in the ledger: "}{projectId !== null ? <FeatureLink projectId={projectId} name={answer.covered_by}>{answer.covered_by}</FeatureLink> : answer.covered_by}</p> : null}
      {children}
    </div>
  );
}

// The report an investigate run left, as its session wrote it, then each draft it suggested with a "Create draft"
// button that adds it to the ledger as a draft, the way `orq feature add` does. The add names the run, so a passkey
// session steps up for it. Without remote actions the drafts show without buttons.
function InvestigateReport({ run, control, projectId }) {
  const investigate = run.investigate;
  if (investigate === null || typeof investigate !== "object" || typeof investigate.report !== "string") return null;
  const drafts = listOf(investigate.drafts).filter((draft) => draft !== null && typeof draft === "object" && typeof draft.name === "string" && draft.name !== "" && typeof draft.description === "string");
  return (
    <div className="investigate-report" data-run-investigate>
      <h3>Report</h3>
      <pre className="investigate-report-text" data-run-investigate-report>{investigate.report}</pre>
      {drafts.length === 0 ? null : (
        <>
          <h3>Suggested drafts</h3>
          <ul className="investigate-drafts">
            {drafts.map((draft) => (
              <SuggestedDraft key={draft.name} draft={draft} runId={run.run_id} control={control} projectId={projectId} />
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

// One suggested draft of a list, with its "Create draft", or the link to it once the ledger has it.
function SuggestedDraft({ draft, runId, control, projectId }) {
  return (
    <li data-suggested-draft={draft.name}>
      <strong>{draft.name}</strong>
      <p>{draft.description}</p>
      {control === null && draft.created !== true ? null : <CreateDraft draft={draft} runId={runId} control={control} projectId={projectId} />}
    </li>
  );
}

// "Advice" under the reason a stopped run ended: what one read-only session made of it and whether following it
// takes the owner's decision (it does unless the advice plainly says no), or that it is still working or gave none. It only advises: Resume opens with its answer, and its suggested feature is created as a
// draft only by its button. Nothing for a run without advice, or with advice on its messages, which shows there.
function Advice({ run, control, projectId }) {
  const advice = run.advice;
  if (advice === null || typeof advice !== "object" || isMessageAdvice(advice)) return null;
  if (advice.status === "working") return <p className="muted" role="status" data-run-advice="working">Advice: a session is looking into why the run ended.</p>;
  const text = (value) => typeof value === "string" && value !== "";
  if (advice.status === "none") {
    return advice.current === true ? <p className="muted" data-run-advice="none">{text(advice.reason) ? "There is no advice: " + advice.reason : "There is no advice."}</p> : null;
  }
  const draft = advice.suggested;
  const suggested = draft !== null && typeof draft === "object" && text(draft.name) && typeof draft.description === "string";
  const advised = advice.status === "advised" && text(advice.what_happened) && text(advice.recommendation) && text(advice.why);
  if (!advised && !suggested) return null;
  return (
    <section className="investigate-report" data-run-advice={advice.status} aria-label="Advice">
      <h3>Advice</h3>
      {advised ? (
        <>
          {advice.current === true ? null : <p className="muted">This was about an earlier ending of the run.</p>}
          <p style={{ whiteSpace: "pre-wrap" }}>{advice.what_happened}</p>
          <p><strong data-advice-recommendation>{"Recommended: " + advice.recommendation}</strong></p>
          <p style={{ whiteSpace: "pre-wrap" }}>{advice.why}</p>
          {advice.needs_owner === false ? <p className="muted" data-advice-needs-owner="false">This does not need a decision from you.</p> : (
            <p style={{ whiteSpace: "pre-wrap" }} data-advice-needs-owner="true">{text(advice.decision) ? "Needs your decision: " + advice.decision : "Needs your decision."}</p>
          )}
          {text(advice.answer) ? (
            <Folded label="The full answer for the coding session">
              <blockquote data-advice-answer style={{ whiteSpace: "pre-wrap" }}>{advice.answer}</blockquote>
            </Folded>
          ) : null}
        </>
      ) : null}
      {suggested ? (
        <>
          <h3>Suggested feature</h3>
          <ul className="investigate-drafts"><SuggestedDraft draft={draft} runId={run.run_id} control={control} projectId={projectId} /></ul>
        </>
      ) : null}
      <ReviewedBy title="Advice" by={advice.given_by} />
      <Usage usage={advice.usage} label="Advice tokens" />
    </section>
  );
}

// What is left of a run that was discarded: the feature its advice suggested, which can still become a draft.
function DiscardedRun({ run, listPath, control, projectId }) {
  return (
    <section className="card feature-detail run-detail" data-run-discarded>
      <div className="feature-detail-head">
        <button type="button" className="back-arrow" data-back="list" aria-label="Back to the runs" onClick={() => navigate(listPath)}><Icon name="arrowLeft" size={22} /></button>
        <div className="feature-detail-title">
          <h2>{run.feature}</h2>
          <p className="muted">This run was discarded. Only the feature its advice suggested is left.</p>
          <Advice run={run} control={control} projectId={projectId} />
        </div>
      </div>
    </section>
  );
}

// "Create draft" for one suggested draft: it posts the name and description as a new draft feature, with the run it
// came from (`from_run`), and says what came of it.
function CreateDraft({ draft, runId, control, projectId }) {
  const [phase, setPhase] = useState("idle");
  const [note, setNote] = useState("");
  const create = async () => {
    setPhase("sending");
    setNote("");
    try {
      const response = await actionRequest(controlPath(control, "features"), control.token, { fields: { name: draft.name, description: draft.description }, from_run: runId });
      if (response.status === 401) return;
      const body = await jsonOrNull(response);
      if (response.ok) {
        setPhase("created");
        return;
      }
      setNote(response.status === 403 ? (body !== null && typeof body.error === "string" ? body.error : "Not allowed.") : body !== null && typeof body.error === "string" ? body.error : "The draft could not be created.");
    } catch (unreachable) {
      setNote("The server could not be reached.");
    }
    setPhase("idle");
  };
  if (phase === "created" || draft.created === true) {
    return <p role="status" data-draft-created>{projectId !== null ? <>Created draft <FeatureLink projectId={projectId} name={draft.name}>{draft.name}</FeatureLink>.</> : "Created draft " + draft.name + "."}</p>;
  }
  return (
    <div className="run-action">
      <button type="button" className="secondary-button" data-create-draft={draft.name} disabled={phase === "sending"} onClick={create}><Icon name="doc" size={16} />Create draft</button>
      {phase === "sending" ? <span role="status">Sending…</span> : null}
      {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
    </div>
  );
}

// What the run's accepts say: while its tests run, that and since when; after the latest failed, why with the end
// of the output, so it can be fixed or discarded; after one passed, what is next by how the run delivers. Accept
// never merges by itself.
function AcceptNotes({ run, runPath }) {
  if (run.state === "accepting") {
    return (
      <p className="accept-progress" role="status" data-accepting>
        {"Running the tests in the worktree (started "}<Moment at={run.accepting_since} />{")"}
      </p>
    );
  }
  const failure = run.accept_failure;
  if (ACCEPTABLE.includes(run.state) && failure !== null && typeof failure === "object" && typeof failure.reason === "string") {
    const { tests, more } = failedTestsOf(failure);
    const output = typeof failure.output === "string" ? failure.output : "";
    const log = typeof failure.log === "string" && LOG_FILE.test(failure.log) && typeof runPath === "string" ? failureLogAddress(runPath, { file: failure.log, line: null }) : null;
    return (
      <div className="banner error-banner accept-failure" role="alert" data-accept-failure>
        <Icon name="alert" size={18} />
        <div className="accept-failure-body">
          <strong>{"Accept failed: " + failure.reason}</strong>
          <FailedTests tests={tests} more={more} />
          {log === null ? null : (
            <p className="accept-log">
              <a href={log} data-accept-log onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(log); } }}>Open the full log</a>
            </p>
          )}
          {output === "" ? null : (
            // The end of the output says it all when no test is named (a build error); otherwise it is there if wanted.
            <details className="accept-output-tail" data-accept-tail open={tests.length === 0}>
              <summary>The end of the output</summary>
              <pre className="accept-output" data-accept-output tabIndex={0}>{output}</pre>
            </details>
          )}
        </div>
      </div>
    );
  }
  if (run.state === "completed" && run.accepted === true) {
    const target = typeof run.target_branch === "string" && run.target_branch !== "" ? run.target_branch : "main";
    const next = run.delivery === "merge_local" ? "Tests passed. Merge into " + target + "?" : "Tests passed. The branch is ready to push and open a review.";
    return <p className="accept-passed" role="status" data-accepted>{next}</p>;
  }
  return null;
}

// The tests a failure names (each `{name, output}`) and how many more failed than are named; data of another
// shape is left out.
function failedTestsOf(failure) {
  const list = failure !== null && typeof failure === "object" && Array.isArray(failure.failed_tests) ? failure.failed_tests : [];
  const tests = list
    .filter((test) => test !== null && typeof test === "object" && typeof test.name === "string" && test.name !== "")
    .map((test) => ({ name: test.name, output: typeof test.output === "string" ? test.output : "" }));
  const more = failure !== null && typeof failure === "object" && Number.isInteger(failure.failed_tests_more) && failure.failed_tests_more > 0 ? failure.failed_tests_more : 0;
  return { tests, more };
}

// The failed tests as a list: each name opens its own output, the first one open, the rest closed.
function FailedTests({ tests, more }) {
  if (tests.length === 0) return null;
  return (
    <ul className="failed-tests" data-failed-tests>
      {tests.map((test, at) => (
        <li key={at}>
          <details className="failed-test" data-failed-test open={at === 0}>
            <summary><code className="failed-test-name">{test.name}</code></summary>
            {test.output === "" ? <p className="field-hint muted">No output was kept.</p> : <pre className="failed-test-output" data-failed-test-output tabIndex={0}>{test.output}</pre>}
          </details>
        </li>
      ))}
      {more > 0 ? <li className="field-hint muted" data-failed-tests-more>{"and " + more + " more"}</li> : null}
    </ul>
  );
}

// The findings an escalated review left open, as the ending names them: each `id (severity, category)`, then its
// file:line when the server found one. Entries of another shape are left out.
function endingFindingsOf(run) {
  const list = Array.isArray(run.ending_findings) ? run.ending_findings : [];
  const text = (value) => typeof value === "string" && value !== "";
  return list
    .filter((f) => f !== null && typeof f === "object" && text(f.id) && text(f.severity))
    .map((f) => {
      const named = f.id + " (" + f.severity + (text(f.category) ? ", " + f.category : "") + ")";
      const place = text(f.file) ? " " + f.file + (Number.isInteger(f.line) && f.line >= 1 ? ":" + f.line : "") : "";
      return named + place;
    });
}

// Where the effort or model of a run's agent came from, as the run recorded it.
const CHOICE_SOURCES = { flag: "the run's flag", setting: "the run's setting", feature: "the feature", profile: "the profile" };

// An agent a run used (its implementer or reviewer), under its title: harness and model, then its effort, each with
// where it came from when the run recorded that. Nothing for a run that recorded no such agent.
function RunAgent({ title, agent, ...data }) {
  if (agent === null || typeof agent !== "object" || typeof agent.harness !== "string" || typeof agent.model !== "string") return null;
  const from = (source) => typeof source === "string" && Object.hasOwn(CHOICE_SOURCES, source) ? " (from " + CHOICE_SOURCES[source] + ")" : "";
  const effort = typeof agent.thinking === "string" ? ", effort " + agent.thinking + from(agent.thinking_source) : "";
  return <p className="feature-detail-sub run-detail-sub" {...data}>{title + ": " + agent.harness + " " + agent.model + from(agent.model_source) + effort}</p>;
}

// At the top of a blocked or failed run's summary: why it ended, in the error style, with the findings an escalated
// review left open one per line. Not shown when a step's failure already says the same.
function EndingReason({ run, events }) {
  const reason = endingReasonOf(run);
  if (reason === null || events.some((event) => failureOf(event)?.reason === reason)) return null;
  const findings = endingFindingsOf(run);
  return (
    <div className="banner error-banner ending-reason" role="alert" data-ending-reason>
      <Icon name="alert" size={18} />
      <div>
        <strong>{reason}</strong>
        {findings.length === 0 ? null : (
          <ul className="ending-findings">
            {findings.map((line, at) => <li key={at} data-ending-finding>{line}</li>)}
          </ul>
        )}
      </div>
    </div>
  );
}

// A run that ended without its review report, because building it failed: why, and Build it now when the server
// allows actions. Serve also builds it again by itself, so the note goes once the report is there.
function MissingReport({ run, control }) {
  const missing = run.missing_report;
  if (missing === null || typeof missing !== "object" || typeof missing.reason !== "string") return null;
  const build = control === null || !RUN_ID.test(run.run_id) ? null : <RunAction kind="build-report" label="Build it now" icon="rotate" question={"Build the review report of " + run.run_id + " now?"} path={controlPath(control, "runs/" + encodeURIComponent(run.run_id) + "/build-report")} token={control.token} onDone={control.onDone} done={() => "Report built."} />;
  return (
    <div className="banner error-banner missing-report" role="note" data-missing-report>
      <Icon name="alert" size={18} />
      <div>
        <strong>{"Review report missing: " + missing.reason}</strong>
        {build}
      </div>
    </div>
  );
}

function isEvent(event) {
  const text = (value) => value === null || typeof value === "string";
  return event !== null && typeof event === "object" && typeof event.event_id === "string" && typeof event.kind === "string" && text(event.stage) && Number.isInteger(event.attempt) && text(event.occurred_at);
}

export function parseTimeline(data) {
  const ok = data && isOrchestration(data.run) && Array.isArray(data.events) && data.events.every(isEvent) && (data.next_cursor === null || (typeof data.next_cursor === "string" && RUN_ID.test(data.next_cursor)));
  return ok ? data : null;
}

function EventItem({ event, onLog = null }) {
  const failure = failureOf(event);
  return (
    <li className="event">
      <strong className="event-kind">{event.kind}</strong>
      {event.stage ? <span className="event-meta">{"Stage: " + event.stage}</span> : null}
      <span className="event-meta">{"Attempt " + event.attempt}</span>
      <Moment at={event.occurred_at} />
      {failure !== null && failure.reason !== null ? <span className="event-meta event-failure" data-event-failure>{failure.reason}</span> : null}
      {failure !== null && failure.log !== null && onLog !== null ? <button type="button" className="link-button" data-event-log onClick={() => onLog(failure.log)}>Open log at the error</button> : null}
      {event.mcp ? <McpSetup mcp={event.mcp} /> : null}
      {Array.isArray(event.session_allow) ? <SessionAllow forms={event.session_allow} /> : null}
      {event.set_aside ? <SetAside setAside={event.set_aside} /> : null}
    </li>
  );
}

// What the server says about a failure event: why it failed and, when it names one of the run's logs, where
// in it the error is (`line` counts from 1, or is null when the server could not give one) and the lines
// around it. Null for any other event or for data that is not that shape; a log that is not usable is left out.
function failureOf(event) {
  const failure = event.kind.endsWith(".failed") ? event.failure : undefined;
  if (failure === null || typeof failure !== "object" || Array.isArray(failure)) return null;
  const reason = typeof failure.reason === "string" && failure.reason !== "" ? failure.reason : null;
  const log = failure.log;
  const usable = log !== null && typeof log === "object" && typeof log.file === "string" && LOG_FILE.test(log.file)
    && (log.line === undefined || log.line === null || (Number.isInteger(log.line) && log.line >= 1))
    && (log.excerpt === undefined || typeof log.excerpt === "string");
  return { reason, log: usable ? { file: log.file, line: Number.isInteger(log.line) ? log.line : null, excerpt: typeof log.excerpt === "string" ? log.excerpt : "" } : null, failed: failedTestsOf(failure) };
}

// The latest failure among some events that the server gave anything for, or, with `withLog`, that names a log.
function latestFailure(events, withLog = false) {
  for (let at = events.length - 1; at >= 0; at -= 1) {
    const failure = failureOf(events[at]);
    if (failure !== null && (!withLog || failure.log !== null)) return failure;
  }
  return null;
}

// How many lines above an error its log opens at, so what led up to it shows too.
const LINES_BEFORE_ERROR = 5;

// A run's Logs address for a failure's log: at its error line, marked, when the server placed it.
function failureLogAddress(runPath, log) {
  const file = runPath + "/logs/" + encodeURIComponent(log.file);
  return log.line === null ? file : file + "/after/" + Math.max(0, log.line - LINES_BEFORE_ERROR) + "/line/" + log.line;
}

// What a set-aside merge did with the checkout's changes: put back, or, when they conflicted, the stash that
// keeps them, the files in conflict and the run's note, shown like a warning.
function SetAside({ setAside }) {
  const texts = (list) => (Array.isArray(list) ? list.filter((item) => typeof item === "string") : []);
  const conflicted = texts(setAside.conflicted);
  if (setAside.restored === true && conflicted.length === 0) return <p className="event-meta set-aside" data-set-aside>Your changes were set aside and put back.</p>;
  const stash = typeof setAside.stash === "string" ? setAside.stash : "";
  const message = typeof setAside.message === "string" ? setAside.message : "";
  return (
    <div className="set-aside set-aside-conflict" role="note" data-set-aside data-set-aside-conflict>
      <Icon name="alert" size={16} />
      <div>
        {stash === "" ? null : <p>{"Your changes are in stash " + stash + (message === "" ? "" : " (" + message + ")")}</p>}
        {conflicted.length === 0 ? null : (
          <ul className="dirty-files">
            {conflicted.map((file, at) => (
              <li key={at}><code>{file}</code></li>
            ))}
          </ul>
        )}
        {typeof setAside.note === "string" && setAside.note !== "" ? <p>{setAside.note}</p> : null}
      </div>
    </div>
  );
}

// The set-aside merges among a run's events, on its timeline: where its changes went.
function SetAsideNotes({ events }) {
  const merged = events.filter((event) => event.set_aside && typeof event.set_aside === "object");
  if (merged.length === 0) return null;
  return (
    <div className="set-aside-notes">
      {merged.map((event) => (
        <SetAside key={event.event_id} setAside={event.set_aside} />
      ))}
    </div>
  );
}

// A start that could not pull the run's target, on its timeline: why, and that it began from the local one.
function TargetPullNotes({ events, target }) {
  const warned = events.filter((event) => event.target_pull && typeof event.target_pull === "object" && typeof event.target_pull.message === "string");
  if (warned.length === 0) return null;
  const branch = typeof target === "string" && target !== "" ? target : "the target";
  return (
    <div className="target-pull-notes">
      {warned.map((event) => (
        <p key={event.event_id} className="error-text" role="note" data-run-target-pull>
          <Icon name="alert" size={16} />
          {branch + " was not pulled before this run started: " + event.target_pull.message + ". It started from the local " + branch + "."}
        </p>
      ))}
    </div>
  );
}

// The run's backup reviewer, on its timeline: why the run went on without it, or how many review rounds it did.
function BackupReviewerNotes({ events }) {
  const about = events.filter((event) => event.backup_reviewer && typeof event.backup_reviewer === "object" && typeof event.backup_reviewer.harness === "string" && typeof event.backup_reviewer.model === "string");
  if (about.length === 0) return null;
  return (
    <div className="target-pull-notes">
      {about.map((event) => {
        const { harness, model, message, rounds } = event.backup_reviewer;
        const name = "The backup reviewer " + harness + " " + model;
        if (typeof message === "string") {
          return (
            <p key={event.event_id} className="error-text" role="note" data-run-backup-reviewer="dropped">
              <Icon name="alert" size={16} />
              {name + " cannot be used: " + message + ". The run goes on without it."}
            </p>
          );
        }
        if (!Number.isInteger(rounds)) return null;
        return (
          <p key={event.event_id} className="run-action-note" role="note" data-run-backup-reviewer="used">
            <Icon name="eye" size={16} />
            {name + " did " + rounds + (rounds === 1 ? " review round" : " review rounds") + ", as the reviewer had reached a limit or lost its access."}
          </p>
        );
      })}
    </div>
  );
}

// Each push of the target that carried this run's commits, on its timeline: where it went.
function PushedNotes({ events }) {
  const pushes = events.filter((event) => event.kind === "target.pushed" && event.pushed && typeof event.pushed === "object" && typeof event.pushed.remote === "string" && typeof event.pushed.target === "string");
  if (pushes.length === 0) return null;
  return (
    <div className="pushed-notes">
      {pushes.map((event) => (
        <p key={event.event_id} className="run-action-note" role="note" data-run-pushed>
          <Icon name="check" size={16} />
          {"Pushed to " + event.pushed.remote + "/" + event.pushed.target}
        </p>
      ))}
    </div>
  );
}

// The MCP servers the run set up: each one's version and where it came from, and what went wrong.
function McpSetup({ mcp }) {
  const servers = Array.isArray(mcp.servers) ? mcp.servers : [];
  const notes = Array.isArray(mcp.notes) ? mcp.notes : [];
  return (
    <ul className="mcp-setup">
      {servers.map((server, at) => (
        <li key={"s" + at} className="event-meta">{server.name + (server.version ? " " + server.version : "") + (server.source ? " (" + server.source + ")" : "")}</li>
      ))}
      {notes.map((note, at) => (
        <li key={"n" + at} className="event-meta mcp-note">{note}</li>
      ))}
    </ul>
  );
}

// The commands the run's project let its sessions run, from the run's settings event.
function SessionAllow({ forms }) {
  const shown = forms.filter((form) => typeof form === "string");
  return (
    <ul className="mcp-setup" data-run-session-allow>
      <li className="event-meta">Commands this project allows</li>
      {shown.map((form, at) => (
        <li key={at} className="event-meta"><code>{form}</code></li>
      ))}
    </ul>
  );
}

// Consecutive events of one stage and attempt become one group, so a retry is its own group and a
// later success never hides an earlier failure. A stage start always opens a new group, and a
// review group is named by its run-wide round (the server's `review_round`, else counted on).
function groupEvents(events, seed = 0) {
  const items = [];
  // Events with no stage seen since the last group: they join it if the same attempt carries on
  // after them, so an attempt is never split in two; otherwise they stand on their own.
  let between = [];
  let round = seed;
  for (const event of events) {
    if (!event.stage) {
      between.push(event);
      continue;
    }
    const review = event.stage === "review";
    if (review) round = Number.isInteger(event.review_round) ? event.review_round : event.kind === "stage.started" || round === 0 ? round + 1 : round;
    const last = items[items.length - 1];
    const starts = event.kind === "stage.started";
    if (last && last.events !== undefined && last.stage === event.stage && last.attempt === event.attempt && !starts && (!review || last.round === round)) {
      last.events.push(...between, event);
      if (event.kind.endsWith(".failed")) last.failed = true;
    } else {
      for (const loose of between) items.push({ event: loose });
      items.push({
        stage: event.stage,
        attempt: event.attempt,
        title: review ? "Review round " + round : event.stage + ", attempt " + event.attempt,
        failed: event.kind.endsWith(".failed"),
        round: review ? round : 0,
        events: [event],
      });
    }
    between = [];
  }
  for (const loose of between) items.push({ event: loose });
  return items;
}

// The run states in which a run that sent run.completed finished its work rather than stopping short.
const ENDED_STATES = ["completed", "merged", "needs_review"];
// The cleanup step's events: it has no .completed event, so one of these says it finished.
const WORKTREE_OUTCOMES = { "worktree.removed": null, "worktree.kept": "Worktree kept", "worktree.deleted": "Worktree deleted" };

// Whether the run ended without failing: run.completed is among its events and its state says so.
function runEnded(state, events) {
  return ENDED_STATES.includes(state) && events.some((event) => event.kind === "run.completed");
}

// One step's state, the same in the Timeline and the Events tab: failed; done when it completed, when the
// run moved on from it, or when it is the last step of a run that ended; else in progress or not finished.
function stepState(step, { last, ended, running }) {
  if (step.failed) return "failed";
  const completed = step.events.some((event) => event.kind.endsWith(".completed") || (step.stage === "cleanup" && event.kind in WORKTREE_OUTCOMES));
  if (completed || !last || ended) return "done";
  return running ? "current" : "open";
}

// What became of the worktree, from the cleanup step's latest word on it, or null when there is nothing to say.
function cleanupNote(step) {
  if (step.stage !== "cleanup") return null;
  const said = step.events.filter((event) => event.kind in WORKTREE_OUTCOMES);
  return said.length === 0 ? null : WORKTREE_OUTCOMES[said[said.length - 1].kind];
}

// What became of a step's re-run after its failure was reported unrelated, or null when it had none:
// `label` in a few words for its closed line, `text` in full with the summary.
function flakyNote(step) {
  const said = step.events.filter((event) => event.flaky && typeof event.flaky === "object");
  if (said.length === 0) return null;
  const { summary, passed, not_started: notStarted } = said[said.length - 1].flaky;
  const what = typeof summary === "string" && summary !== "" ? ": " + summary : "";
  if (passed !== true && typeof notStarted === "string") return { label: "could not be started", text: "the re-run could not be started (" + notStarted + "); the failure was reported unrelated" + what };
  return passed === true
    ? { label: "passed on a re-run", text: "passed on a re-run; the first failure was reported unrelated" + what }
    : { label: "the re-run failed too", text: "the re-run failed too; the failure was reported unrelated" + what };
}

// A step's mark: failed, finished, or still open (in progress or not finished).
function StepIcon({ state }) {
  const kind = state === "failed" || state === "done" ? state : "open";
  return <span className={"step-icon step-" + kind} aria-hidden="true"><Icon name={{ failed: "close", done: "check", open: "clock" }[kind]} size={16} /></span>;
}

// How long a step took, from its first event to its last, when both times are readable.
function stepDuration(events) {
  const first = validTime(events[0].occurred_at);
  const last = validTime(events[events.length - 1].occurred_at);
  if (first === null || last === null) return null;
  const seconds = Math.round((last - first) / 1000);
  if (seconds < 1) return null;
  return spanText(seconds);
}

function StepTime({ events }) {
  const text = stepDuration(events);
  return text === null ? null : <span className="attempt-time">{text}</span>;
}

// The events as a list, drawn the same way for the fetched page and for events that arrive live.
function EventTimeline({ events, rounds = 0, ended = false, running = false, onLog = null }) {
  const items = groupEvents(events, rounds);
  const lastStep = items.reduce((found, item, at) => (item.events === undefined ? found : at), -1);
  return (
    <ol className="run-events">
      {items.map((item, at) => {
        if (item.events === undefined) return <EventItem key={item.event.event_id} event={item.event} onLog={onLog} />;
        const state = stepState(item, { last: at === lastStep, ended, running });
        return (
          <li key={item.events[0].event_id} className="attempt" data-failed={item.failed ? "true" : undefined} data-step={state}>
            <div className="attempt-head">
              <StepIcon state={state} />
              <h3 className="attempt-title">{item.title}</h3>
              <StepTime events={item.events} />
            </div>
            {item.failed ? <strong className="attempt-outcome">Failed</strong> : null}
            <ol className="attempt-events">
              {item.events.map((event) => (
                <EventItem key={event.event_id} event={event} onLog={onLog} />
              ))}
            </ol>
          </li>
        );
      })}
    </ol>
  );
}

const STEP_STATES = { done: "Done", failed: "Failed", current: "In progress", open: "Not finished" };

// The run's stages as one line of steps: each finished, failed, or still going, with how long it took.
// Each step's state comes from stepState, so it matches the Events tab.
// The tests a step's gate passed only on a retry, from its gate.flaky_tests events: each with a name.
function flakyTests(events) {
  return events
    .filter((event) => event.kind === "gate.flaky_tests" && Array.isArray(event.flaky_tests))
    .flatMap((event) => event.flaky_tests)
    .filter((test) => test && typeof test.name === "string" && test.name !== "");
}

// The files the step's sessions changed outside their features' files, each once, in the order recorded.
function undeclaredFiles(events) {
  const files = events
    .filter((event) => event.kind === "session.undeclared_files" && Array.isArray(event.undeclared_files))
    .flatMap((event) => event.undeclared_files)
    .filter((file) => typeof file === "string" && file !== "");
  return [...new Set(files)];
}

// The files whose formatting orq undid after the step's sessions, outside their features' files, each once.
function formatReverted(events) {
  const files = events
    .filter((event) => event.kind === "session.format_reverted" && Array.isArray(event.format_reverted))
    .flatMap((event) => event.format_reverted)
    .filter((file) => typeof file === "string" && file !== "");
  return [...new Set(files)];
}

// A failed step's named tests behind one closed line, "Failed tests: N": opened, each name with its output
// under it (or a note that none was kept), and how many more failed than are named.
function StepFailedTests({ place, tests, more }) {
  if (tests.length === 0) return null;
  const label = "Failed tests: " + tests.length + (more > 0 ? " (and " + more + " more)" : "");
  return (
    <StepDetail place={place} kind="failed-tests" label={label}>
      <ul className="run-step-failed-tests" data-step-failed-tests>
        {tests.map((test, at) => (
          <li key={at}>
            <code className="failed-test-name" data-step-failed-test-name>{test.name}</code>
            {test.output === "" ? (
              <p className="field-hint muted">No output was kept.</p>
            ) : (
              <div className="run-step-excerpt">
                <pre data-step-failed-test-output tabIndex={0} aria-label={"Output of " + test.name}>{test.output}</pre>
              </div>
            )}
          </li>
        ))}
        {more > 0 ? <li className="field-hint muted" data-step-failed-tests-more>{"and " + more + " more"}</li> : null}
      </ul>
    </StepDetail>
  );
}

// What a group member's gate ran, from its start's gate_scope: the apps whose tests it ran (when it
// was scoped to some) and the member it ran after. Null for the full gate over the whole branch.
function memberGateNote(events) {
  const start = events.find((event) => event.kind === "stage.started" && event.gate_scope && event.gate_scope.scope === "member");
  if (start === undefined) return null;
  const { member, apps } = start.gate_scope;
  const after = typeof member === "string" && member !== "" ? " (after " + member + ")" : "";
  if (!Array.isArray(apps)) return "Member gate" + after;
  const named = apps.filter((app) => typeof app === "string" && app !== "");
  return "Member gate: " + (named.length === 0 ? "no app" : named.join(", ")) + " tests" + after;
}

function RunSteps({ runId, events, rounds, running, ended = false, failedRun = false, onLogs }) {
  const steps = groupEvents(events, rounds).filter((item) => item.events !== undefined);
  // The step a failed run ended on: the last failed one. Its excerpt starts open; every other starts closed.
  const failedOn = failedRun ? steps.reduce((found, step, at) => (step.failed ? at : found), -1) : -1;
  return (
    <ol className="run-steps">
      {steps.map((step, at) => {
        const last = at === steps.length - 1;
        const kind = stepState(step, { last, ended, running });
        const note = cleanupNote(step);
        const flaky = flakyNote(step);
        const took = stepDuration(step.events);
        const undeclared = undeclaredFiles(step.events);
        const reverted = formatReverted(step.events);
        const outside = undeclared.length + reverted.length;
        const flakyList = flakyTests(step.events);
        const memberGate = memberGateNote(step.events);
        const place = runId + "\n" + step.events[0].event_id;
        const name = step.round > 0 ? step.title : step.attempt > 1 ? step.stage + " · attempt " + step.attempt : step.stage;
        const failure = kind === "failed" ? latestFailure(step.events) : null;
        const failedLog = failure === null ? null : failure.log;
        return (
          <li key={step.events[0].event_id} className="run-step" data-step={kind}>
            <span className="run-step-mark" aria-hidden="true">{kind === "done" ? <Icon name="check" size={14} /> : kind === "failed" ? <Icon name="close" size={14} /> : null}</span>
            <span className="run-step-name">{name}</span>
            <span className="sr-only">{STEP_STATES[kind]}</span>
            <span className="run-step-time" aria-hidden={kind === "current" ? "true" : undefined}>{kind === "current" ? "In progress" + (took === null ? "" : " (" + took + ")") : took}</span>
            {note === null ? null : <p className="run-cleanup-note field-hint muted">{note}</p>}
            {memberGate === null ? null : <p className="run-step-note field-hint muted" data-step-gate-scope>{memberGate}</p>}
            {flaky === null ? null : (
              <StepDetail place={place} kind="rerun" label={"Re-run: " + flaky.label}>
                <p className="run-flaky-note field-hint muted">{flaky.text}</p>
              </StepDetail>
            )}
            {flakyList.length > 0 ? (
              <StepDetail place={place} kind="flaky" label={"Flaky tests: " + flakyList.length}>
                <ul className="run-step-undeclared-list">
                  {flakyList.map((test, n) => (
                    <li key={"flaky" + n} data-step-flaky>{"Flaky: " + test.name + (Number.isInteger(test.retry) ? " (passed on retry " + test.retry + ")" : " (passed on a retry)")}</li>
                  ))}
                </ul>
              </StepDetail>
            ) : null}
            {outside > 0 ? (
              <StepDetail place={place} kind="undeclared" label={"Changed outside its features' files: " + outside + (outside === 1 ? " file" : " files")}>
                <ul className="run-step-undeclared-list">
                  {undeclared.map((file) => <li key={file} data-step-undeclared>{file}</li>)}
                  {reverted.map((file) => <li key={"reverted" + file} data-step-format-reverted>{file + " (formatting undone)"}</li>)}
                </ul>
              </StepDetail>
            ) : null}
            {kind === "failed" ? (
              <p className="run-step-failure">
                <Icon name="alert" size={14} />
                <span>{"Failed: " + (failure !== null && failure.reason !== null ? failure.reason : step.events[step.events.length - 1].kind) + " "}<Moment at={step.events[step.events.length - 1].occurred_at} /></span>
                {onLogs ? <button type="button" className="link-button" data-step-logs onClick={() => onLogs(failedLog)}>See the logs</button> : null}
              </p>
            ) : null}
            {kind === "failed" && failure !== null && ALREADY_COMPLETED.test(failure.reason ?? "") ? (
              <p className="run-step-note muted" data-step-completed-note>The feature was already marked completed in the ledger, so the session could not start it again. Resume puts it back to pending and the session carries on under the same name.</p>
            ) : null}
            {failure === null ? null : <StepFailedTests place={place} tests={failure.failed.tests} more={failure.failed.more} />}
            {failedLog !== null && failedLog.excerpt !== "" ? (
              <StepDetail place={place} kind="excerpt" label="Log lines at the error" startOpen={at === failedOn}>
                <div className="run-step-excerpt">
                  <pre data-step-excerpt tabIndex={0} aria-label="Log lines at the error">{failedLog.excerpt}</pre>
                </div>
              </StepDetail>
            ) : null}
          </li>
        );
      })}
    </ol>
  );
}

// A failure whose reason says the feature was already marked 'completed' (the session's init_feature was refused).
const ALREADY_COMPLETED = /already marked ['"]?completed['"]?/i;

const RUN_TABS = [["timeline", "Timeline"], ["logs", "Logs"], ["events", "Events"]];

// One run: its header, then three tabs that switch in place: its steps, its logs, and every event.
// The events are fetched a page at a time; the next page is its own address, so every request stays
// one plain GET. The logs are fetched the first time their tab opens, and kept while it is hidden.
// A draft's fields as Draft with orq shows them, one block per field.
function PlanFields({ fields, ...marks }) {
  const list = (value) => (Array.isArray(value) && value.length > 0 ? value.join(", ") : "None");
  return (
    <div className="plan-fields" {...marks}>
      <p><strong>{fields.name}</strong></p>
      <p className="plan-description">{fields.description}</p>
      <p className="muted">{"Test file: " + (fields.test_file || "None")}</p>
      <p className="muted">{"Target files: " + list(fields.target_files)}</p>
      <p className="muted">{"Depends on: " + list(fields.depends_on)}</p>
    </div>
  );
}

const PLAN_DECISIONS = { replaced: "Replaced: the draft now has Claude's text.", discarded: "Discarded: the draft was left as it was." };

// What a Draft with orq run came to: still drafting, why it failed, the draft a Todo idea became, or an
// improvement shown beside the current draft (side by side where there is room, stacked on a phone) with
// Replace and Discard until one is chosen. Nothing changes the draft before Replace.
function PlanProposal({ plan, projectId, apiRun, control }) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  if (plan === null || typeof plan !== "object") return null;
  if (plan.state === "running") return <p className="plan-status" data-plan-status role="status">Claude is drafting…</p>;
  if (plan.state === "failed") return <p className="plan-status error-text" data-plan-status>{typeof plan.reason === "string" && plan.reason !== "" ? plan.reason : "Claude could not draft this."}</p>;
  if (plan.state !== "completed" || plan.proposal === null || typeof plan.proposal !== "object") return null;
  if (plan.source === "todo") {
    const href = projectId === null ? null : featureHref(projectId, plan.feature);
    const text = "Saved as the draft feature " + plan.feature;
    return (
      <p className="plan-status" data-plan-status>
        {href === null ? text : <a href={href} data-plan-feature onClick={(event) => { if (isPlainLeftClick(event)) { event.preventDefault(); navigate(href); } }}>{text}</a>}
      </p>
    );
  }
  const decide = async (leaf) => {
    setBusy(true);
    setNote("");
    let why = "The draft could not be changed.";
    try {
      const response = await actionRequest(apiRun + "/" + leaf, control.token, {});
      if (response.status === 401) return;
      const reply = await jsonOrNull(response);
      if (response.ok) {
        setBusy(false);
        control.onDone();
        return;
      }
      if (response.status === 403) why = "Not allowed.";
      else if (reply !== null && typeof reply.error === "string") why = reply.error;
    } catch (unreachable) {
      why = "The server could not be reached.";
    }
    setBusy(false);
    setNote(why);
  };
  const decided = typeof plan.decision === "string" ? PLAN_DECISIONS[plan.decision] || plan.decision : null;
  return (
    <div className="plan-proposal" data-plan-proposal>
      <div className="plan-diff" data-plan-diff style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(16rem, 1fr))", gap: "1rem" }}>
        <section>
          <h3>Current</h3>
          {plan.current !== null && typeof plan.current === "object" ? <PlanFields fields={plan.current} data-plan-current /> : <p className="muted" data-plan-current>No current draft.</p>}
        </section>
        <section>
          <h3>Proposed</h3>
          <PlanFields fields={plan.proposal} data-plan-proposed />
        </section>
      </div>
      {decided !== null ? (
        <p className="plan-status" data-plan-decision>{decided}</p>
      ) : control !== null && apiRun !== null ? (
        <div className="feature-editor-actions">
          <button type="button" className="primary-button" data-plan-replace disabled={busy} onClick={() => decide("plan-replace")}><Icon name="check" size={16} />Replace</button>
          <button type="button" data-plan-discard disabled={busy} onClick={() => decide("plan-discard")}><Icon name="close" size={16} />Discard</button>
        </div>
      ) : control === null ? (
        <p className="muted" data-actions-off-hint>Turn remote actions on in Settings to replace or discard this draft.</p>
      ) : null}
      {note !== "" ? <p role="status" className="run-action-note error-text">{note}</p> : null}
    </div>
  );
}

export function RunTimeline({ timeline, listPath, runPath, follow, logs, control = null, startTab = "timeline", projectId = null }) {
  const { run, events, next_cursor: next } = timeline;
  const delivery = deliveryOf(run);
  const [tab, setTab] = useState(startTab);
  const [logsOpened, setLogsOpened] = useState(startTab === "logs");
  // The Send back note, which an answer to a message can fill in: added to what is typed there already.
  const [note, setNote] = useState("");
  const addNote = (text) => setNote((was) => (was.trim() === "" ? text : was + "\n" + text).slice(0, NOTE_LIMIT));
  const review = typeof run.delivery_review === "object" && run.delivery_review !== null ? run.delivery_review : null;
  const rounds = timeline.review_rounds;
  const live = next === null && follow !== null;
  const choose = (id) => {
    setTab(id);
    if (id === "logs") setLogsOpened(true);
  };
  // A failure's log opens at its error, as an address of its own; without a log the tab opens as it is.
  const openLog = (log) => (log === null ? choose("logs") : navigate(failureLogAddress(runPath, log)));
  const panels = (all) => (
    <>
      <div className="feature-panel" id="run-panel-timeline" role="tabpanel" aria-labelledby="run-tab-timeline" hidden={tab !== "timeline"}>
        <SetAsideNotes events={all} />
        <TargetPullNotes events={all} target={run.target_branch} />
        <BackupReviewerNotes events={all} />
        <PushedNotes events={all} />
        {all.length === 0 ? <p>No events recorded.</p> : <RunSteps runId={run.run_id} events={all} rounds={rounds} running={run.state === "running"} ended={runEnded(run.state, all)} failedRun={run.state === "failed"} onLogs={openLog} />}
      </div>
      <div className="feature-panel" id="run-panel-events" role="tabpanel" aria-labelledby="run-tab-events" hidden={tab !== "events"}>
        {all.length === 0 ? null : <EventTimeline events={all} rounds={rounds} running={run.state === "running"} ended={runEnded(run.state, all)} onLog={openLog} />}
      </div>
    </>
  );
  // The events drawn last, live ones included, kept for the Logs tab, which is drawn after them and
  // reads them once, when it opens.
  const drawn = useRef(events);
  const panelsOf = (all) => {
    drawn.current = all;
    return panels(all);
  };
  if (run.state === "discarded") return <DiscardedRun run={run} listPath={listPath} control={control} projectId={projectId} />;
  return (
    <section className="card feature-detail run-detail">
      <div className="feature-detail-head">
        <button type="button" className="back-arrow" data-back="list" aria-label="Back to the runs" onClick={() => navigate(listPath)}><Icon name="arrowLeft" size={22} /></button>
        <div className="feature-detail-title">
          <div className="feature-detail-line">
            <h2>{projectId !== null && run.kind !== "plan" ? <FeatureLink projectId={projectId} name={run.feature}>{run.feature}</FeatureLink> : run.feature}</h2>
            <RunState state={run.state} />
          </div>
          <EndingReason run={run} events={events} />
          <Advice run={run} control={control} projectId={projectId} />
          <DirtyCheckout run={run} />
          <TasksForYou run={run} control={control} projectId={projectId} note={note} onNote={review !== null && offersSendBack(review, control) ? addNote : null} />
          <AcceptNotes run={run} runPath={runPath} />
          <MissingReport run={run} control={control} />
          <RowActions run={run} control={control} />
          <CleanupCard run={run} control={control} />
          {run.delivery === "merge_local" && follow !== null && projectId !== null ?<Unpushed unpushed={run.unpushed ?? null} push={{ token: follow.token, projectId }} /> : null}
          <ResumeLinks run={run} listPath={listPath} />
          <ResumeAnswer run={run} />
          <AutoResumes run={run} listPath={listPath} />
          {run.kind === "plan" ? <PlanProposal plan={run.plan === undefined ? null : run.plan} projectId={projectId} apiRun={follow === null ? null : follow.base} control={control} /> : null}
          {validTime(run.started_at) === null && delivery === null ? null : (
            <p className="feature-detail-sub run-detail-sub">
              {validTime(run.started_at) === null ? null : <span>Started <Moment at={run.started_at} /></span>}
              {delivery === null ? null : <span data-run-delivery>{"Delivery: " + delivery}</span>}
            </p>
          )}
          {typeof run.ledger_kind === "string" ? <p className="feature-detail-sub run-detail-sub" data-run-ledger-kind>{"Kind: " + ledgerKindOf(run.ledger_kind)}</p> : null}
          <RunAgent title="Implementer" agent={run.implementer} data-run-implementer />
          <RunAgent title="Reviewer" agent={run.reviewer} data-run-reviewer />
        </div>
      </div>
      {review === null ? null : <DeliveryReview review={review} runId={run.run_id} control={control} note={note} setNote={setNote} />}
      <InvestigateReport run={run} control={control} projectId={projectId} />
      <div className="feature-tabs" role="tablist" aria-label="Run details">
        {RUN_TABS.map(([id, label]) => (
          <button key={id} type="button" role="tab" id={"run-tab-" + id} aria-selected={tab === id ? "true" : "false"} aria-controls={"run-panel-" + id} data-run-tab={id} onClick={() => choose(id)}>{label}</button>
        ))}
      </div>
      {live ? <FollowLive key={follow.base} rounds={rounds} token={follow.token} base={follow.base} from={events.length > 0 ? events[events.length - 1].event_id : follow.cursor} shown={events} draw={panelsOf} quiet={tab === "logs"} /> : panelsOf(events)}
      {next !== null && tab !== "logs" && <button type="button" data-more="events" onClick={() => navigate(runPath + "/after/" + encodeURIComponent(next))}>Load more events</button>}
      {logsOpened && (
        <div className="feature-panel" id="run-panel-logs" role="tabpanel" aria-labelledby="run-tab-logs" hidden={tab !== "logs"}>
          <RunLogs {...logs} runId={run.run_id} preferred={latestFailure(drawn.current, true)?.log.file ?? null} />
        </div>
      )}
    </section>
  );
}

// A block of the event stream that carries an event: its `data:` line, read as an event.
function streamedEvent(block) {
  const line = block.split("\n").find((text) => text.startsWith("data: "));
  if (line === undefined) return null;
  try {
    const event = JSON.parse(line.slice(6));
    return isEvent(event) && RUN_ID.test(event.event_id) ? event : null;
  } catch (unreadable) {
    return null;
  }
}

// The events that came after the page was drawn, read from the run's event stream with the token in
// the header (the browser's own stream object cannot send one). A stream that ends or breaks is
// opened again from the last event seen, and an event already shown is never shown twice.
function FollowLive({ token, base, from, shown, rounds, draw, quiet = false }) {
  const [more, setMore] = useState([]);
  const [status, setStatus] = useState("live");
  const [retry, setRetry] = useState(0);
  const [gap, setGap] = useState(false);
  const last = useRef(from);
  // Set while the run is being read again from its start because the place to resume from is gone.
  const restarting = useRef(false);
  // Every event id accepted so far, so a repeat is told apart in constant time.
  const ids = useRef(new Set());
  useEffect(() => {
    let current = true;
    let timer = null;
    const controller = new AbortController();
    const path = base + "/events" + (last.current === null ? "" : "/after/" + encodeURIComponent(last.current));
    const again = () => {
      if (!current) return;
      setStatus("reconnecting");
      timer = setTimeout(() => setRetry((count) => count + 1), RECONNECT_MS);
    };
    (async () => {
      try {
        const response = await get(path, token, controller.signal);
        if (!current) return;
        if (response.status === 401) return;
        if (response.status === 404 && last.current !== null) {
          // The event to resume after is no longer in the run: read it from the start, and say so.
          last.current = null;
          restarting.current = true;
          setRetry((count) => count + 1);
          return;
        }
        if (response.status === 404 || response.status === 403) {
          restarting.current = false;
          setStatus("stopped");
          return;
        }
        if (!response.ok || !response.body) {
          again();
          return;
        }
        setStatus("live");
        if (restarting.current) {
          restarting.current = false;
          setGap(true);
        }
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        // A CR ends a line at once; an LF straight after it, even in the next read, is its other half.
        let afterCr = false;
        for (;;) {
          const { done, value } = await reader.read();
          if (!current) return;
          if (done || buffer.length > 1048576) break;
          let text = decoder.decode(value, { stream: true });
          if (text.length > 0) {
            if (afterCr && text.startsWith("\n")) text = text.slice(1);
            afterCr = text.endsWith("\r");
          }
          buffer += text.replace(/\r\n?/g, "\n");
          const blocks = buffer.split("\n\n");
          buffer = blocks.pop();
          const fresh = [];
          for (const event of blocks.map(streamedEvent)) {
            if (event === null) continue;
            // The place to resume from moves with every event read, shown already or not.
            last.current = event.event_id;
            if (ids.current.has(event.event_id)) continue;
            ids.current.add(event.event_id);
            fresh.push(event);
          }
          if (fresh.length > 0) setMore((known) => [...known, ...fresh]);
        }
        again();
      } catch (failure) {
        again();
      }
    })();
    return () => {
      current = false;
      controller.abort();
      if (timer !== null) clearTimeout(timer);
    };
  }, [token, base, retry]);
  const have = new Set(shown.map((event) => event.event_id));
  return (
    <>
      {draw([...shown, ...more.filter((event) => !have.has(event.event_id))])}
      {gap && <p className="stream-gap" role="status" hidden={quiet}>Some events may be missing</p>}
      <p className={status === "live" ? "live-status sr-only" : "live-status"} data-live hidden={quiet}>{status === "live" ? "Following live" : status === "stopped" ? "Live updates stopped" : "Reconnecting…"}</p>
    </>
  );
}

