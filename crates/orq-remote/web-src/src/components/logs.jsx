import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { LINE_CURSOR, LOG_FILE } from "../lib/logs.js";
import { Loaded } from "./loaded.jsx";
import { PagerBar } from "./pager.jsx";

function parseLogFiles(data) {
  const ok = data && Array.isArray(data.files) && data.files.every((file) => file !== null && typeof file === "object" && typeof file.name === "string" && Number.isInteger(file.bytes));
  return ok ? data.files : null;
}

function parseLogPage(data) {
  const ok = data && typeof data.name === "string" && Array.isArray(data.lines) && data.lines.every((line) => typeof line === "string") && (data.next_cursor === null || (typeof data.next_cursor === "string" && LINE_CURSOR.test(data.next_cursor))) && typeof data.truncated === "boolean" && (data.start === undefined || (Number.isInteger(data.start) && data.start >= 0)) && (data.total === undefined || (Number.isInteger(data.total) && data.total >= 0));
  return ok ? data : null;
}

// The lines the server puts on one page.
const LOG_PAGE = 500;

// The run's logs inside its Logs tab: the file list is read once, then one file's page at a time.
export function RunLogs({ token, reloads, base, file, cursor, mark = null, runId, preferred = null }) {
  return <Loaded key={base} token={token} path={base} loading="Loading the logs…" parse={parseLogFiles} draw={(files) => <LogsPanel files={files} token={token} reloads={reloads} base={base} wanted={file} cursor={cursor} mark={mark} runId={runId} preferred={preferred} />} />;
}

// One file's lines with its filters, follow switch and pager. The filters stay while another page of
// the same file opens; choosing another file starts it unfiltered on its latest lines. Each page says
// how many lines come before it, which is where Prev goes back from.
// An address that names a line marks it: the page opens with it in view and Follow off, and it stays
// marked while its own page is shown unfiltered. Opened plainly, the tab starts at `preferred` (the
// latest failure's log) when the run has it, else at the first file.
function LogsPanel({ files, token, reloads, base, wanted, cursor, mark = null, runId, preferred = null }) {
  const openable = files.filter((file) => LOG_FILE.test(file.name));
  const first = wanted !== null ? wanted : openable.some((file) => file.name === preferred) ? preferred : openable.length > 0 ? openable[0].name : null;
  const [name, setName] = useState(first);
  // The page shown: null is the latest lines, "" the first page, else the cursor it comes after.
  const [at, setAt] = useState(wanted !== null ? cursor : null);
  // Counts the pages asked for, so each opens afresh.
  const [visit, setVisit] = useState(0);
  const [text, setText] = useState("");
  const [level, setLevel] = useState("all");
  const [follow, setFollow] = useState(mark === null && (wanted === null || cursor === null));
  const filters = { text, setText, level, setLevel };
  const open = (next) => {
    setAt(next);
    setVisit(visit + 1);
    setFollow(next === null);
  };
  // Follow goes to the latest lines. A page with nothing after it carries on where it is; one with
  // more after it is left for the latest.
  const latest = (more) => {
    if (more) setVisit(visit + 1);
    setAt(null);
    setFollow(true);
  };
  const pick = (next) => {
    setName(next);
    open(null);
    setText("");
    setLevel("all");
  };
  const pagePath = name === null ? null : base + "/" + encodeURIComponent(name) + (at === null ? "/after/latest" : at === "" ? "" : "/after/" + encodeURIComponent(at));
  const pager = {
    at,
    onPrev: (start) => open(start > LOG_PAGE ? String(start - LOG_PAGE) : ""),
    onNext: (next) => open(next),
    onLatest: latest,
  };
  // The line the address marks, in the page it opened.
  const marked = mark !== null && wanted !== null && name === wanted && visit === 0 ? mark : null;
  return (
    <div className="run-logs">
      <h3 className="run-logs-title">Logs</h3>
      {openable.length > 1 ? (
        <select className="log-file-select" data-log-file aria-label="Log file" value={name} onChange={(event) => pick(event.target.value)}>
          {openable.map((file) => (
            <option key={file.name} value={file.name}>{file.name + " · " + file.bytes + " bytes"}</option>
          ))}
        </select>
      ) : name !== null ? <p className="log-file-name">{name}</p> : null}
      {name === null ? <p>No logs for this run.</p> : <Loaded key={name + " " + visit} reloads={reloads} token={token} path={pagePath} loading="Loading the log…" parse={parseLogPage} draw={(page) => <HeldPage page={page} onSlide={(start) => { if (at === null) setAt(start > 0 ? String(start) : ""); }} filters={filters} follow={follow} onFollow={setFollow} pager={pager} marked={marked} />} />}
    </div>
  );
}

// A line's level is the first level word in it, whatever its case; "warning" counts as "warn".
const LOG_LEVELS = ["error", "warn", "info", "debug"];

function lineLevel(line) {
  const found = /\b(error|warn|warning|info|debug)\b/i.exec(line);
  if (found === null) return "other";
  const name = found[1].toLowerCase();
  return name === "warning" ? "warn" : name;
}

// Whether a line holds the already lowercased text and, unless the level is "all", is of that level.
// Filtering is done in the page only.
function lineMatches(line, wanted, level) {
  return (wanted === "" || line.toLowerCase().includes(wanted)) && (level === "all" || lineLevel(line) === level);
}

// Hands the browser the shown lines as a plain-text file, then releases its temporary address.
function saveLines(name, lines) {
  const url = URL.createObjectURL(new Blob([lines.map((line) => line + "\n").join("")], { type: "text/plain;charset=utf-8" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

// How near the bottom still counts as at the bottom, in pixels.
const BOTTOM_SLACK = 24;
// A time a line starts with, drawn apart from the rest of the line.
const LOG_TIME = /^(\[?(?:\d{4}-\d\d-\d\d[T ])?\d\d:\d\d:\d\d(?:[.,]\d+)?(?:Z|[+-]\d\d:?\d\d)?\]?)(?=\s)/;

// A line as the reference draws it: its number, its level as a short word in a column of its own
// (blank when it has none), its time, then its text.
function LogLine({ line, number, marked = false }) {
  const time = LOG_TIME.exec(line);
  const level = lineLevel(line);
  // Only the one separator LOG_TIME requires after the time goes; any further indentation is the line's own.
  const text = time === null ? line : line.slice(time[1].length + 1);
  return (
    <div className="log-line" data-level={level} id={marked ? "log-mark" : undefined} data-log-mark={marked ? "" : undefined}>
      <span className="log-num" aria-hidden="true">{number}</span>
      <span className="log-level">{level === "other" ? "" : level.toUpperCase()}</span>
      <span className="log-time">{time === null ? "" : time[1]}</span>
      <span className="log-text">{text}</span>
    </div>
  );
}

// The lines, which follow new ones while Follow is on. Scrolling up turns it off, and the lines that
// arrived since are counted beside a control that jumps to the latest; reaching the bottom turns it on.
function LogLines({ shown, total, ended = true, follow = true, onFollow = () => {}, marked = null, numbers = null }) {
  const box = useRef(null);
  const atBottom = useRef(true);
  const first = useRef(true);
  const mounted = useRef(false);
  const pinned = useRef(null);
  const [seen, setSeen] = useState(total);
  const onScroll = () => {
    const el = box.current;
    // The browser moves a scroller whose content shrank and says so with a scroll event; that is the
    // content moving, not the viewer, so it must not change whether they are following.
    if (pinned.current === el.scrollTop) return;
    pinned.current = null;
    atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight <= BOTTOM_SLACK;
    // The bottom of a page with more after it is not the log's end, so reaching it does not follow.
    onFollow(atBottom.current && ended);
    if (atBottom.current && ended) setSeen(total);
  };
  const toLatest = () => {
    const el = box.current;
    el.scrollTop = el.scrollHeight;
    atBottom.current = true;
    onFollow(true);
    setSeen(total);
  };
  useLayoutEffect(() => {
    if (total < seen) setSeen(total);
    if (first.current) {
      first.current = false;
      const el = box.current;
      // A marked line is brought into view as the page opens.
      const mark = marked === null ? null : el.querySelector("[data-log-mark]");
      if (mark !== null && typeof mark.scrollIntoView === "function") mark.scrollIntoView({ block: "center" });
      // A followed log opens at its end.
      if (follow) el.scrollTop = el.scrollHeight;
      else atBottom.current = false;
      return;
    }
    if (atBottom.current && ended) {
      box.current.scrollTop = box.current.scrollHeight;
      setSeen(total);
    } else {
      // Reading the offset settles any clamp now, so the scroll event that follows can be told apart.
      pinned.current = box.current.scrollTop;
    }
  }, [shown.length, total]);
  // The Follow switch: on jumps to the latest line, off stops following where the viewer is.
  useEffect(() => {
    if (!mounted.current) {
      mounted.current = true;
      return;
    }
    if (follow && !atBottom.current) toLatest();
    if (!follow) atBottom.current = false;
  }, [follow]);
  const waiting = Math.max(0, total - seen);
  return (
    <>
      <pre className="log-lines" ref={box} onScroll={onScroll}>
        {shown.map((line, at) => (
          <LogLine key={at} line={line} number={numbers === null ? at + 1 : numbers[at]} marked={at === marked} />
        ))}
      </pre>
      {waiting > 0 && (
        <p className="new-lines" role="status">
          <span>{waiting + (waiting === 1 ? " new line" : " new lines")}</span>
          <button type="button" data-jump-latest onClick={toLatest}>Jump to latest</button>
        </p>
      )}
    </>
  );
}

// The page to draw. The latest lines move on as the log grows, so while Follow is off a reply that
// starts further on is not drawn: the lines in view are asked for again by where they start. Only
// its count of the log's lines is taken.
function HeldPage({ page, follow, onSlide, ...rest }) {
  const held = useRef(page);
  const slid = !follow && page.start > held.current.start;
  if (!slid) held.current = page;
  useEffect(() => {
    if (slid) onSlide(held.current.start);
  }, [slid]);
  return <LogPage page={slid ? { ...held.current, total: page.total } : held.current} follow={follow} {...rest} />;
}

// The level select's words: "Level: All", then each level by name.
const LEVEL_WORDS = { error: "Error", warn: "Warn", info: "Info", debug: "Debug" };

// One page of a log's already-redacted lines, drawn as plain text under one filter bar: search, level,
// the pager, then Follow live and Download. Each line keeps its number in the file while filtered.
function LogPage({ page, filters: { text, setText, level, setLevel }, follow, onFollow, pager: { at, onPrev, onNext, onLatest }, marked = null }) {
  const { lines, next_cursor: next, truncated, start = Number(at || 0), total = start + lines.length } = page;
  const turn = (on) => (on ? onLatest(next !== null) : onFollow(false));
  const prev = start > 0 ? () => onPrev(start) : null;
  const wanted = text.toLowerCase();
  const kept = lines.map((line, at) => [line, start + at + 1]).filter(([line]) => lineMatches(line, wanted, level));
  const shown = kept.map(([line]) => line);
  // A filtered list has other lines at each place, so the mark is only drawn on the whole page.
  const place = marked === null ? -1 : marked - 1 - start;
  const mark = text === "" && level === "all" && place >= 0 && place < lines.length ? place : null;
  return (
    <>
      <div className="log-filters">
        <label className="search-box">
          <Icon name="search" size={18} />
          <input type="search" data-log-filter aria-label="Filter lines" placeholder="Filter logs (text)" autoComplete="off" spellCheck={false} value={text} onChange={(event) => setText(event.target.value)} />
        </label>
        <select data-log-level aria-label="Level" value={level} onChange={(event) => setLevel(event.target.value)}>
          <option value="all">Level: All</option>
          {LOG_LEVELS.map((name) => (
            <option key={name} value={name}>{LEVEL_WORDS[name]}</option>
          ))}
        </select>
        {prev !== null || next !== null ? <PagerBar label="Log pages" status={"Page " + (Math.ceil(start / LOG_PAGE) + 1)} prev={{ attrs: { "data-log-prev": "" }, onClick: prev }} next={{ attrs: { "data-more": "lines" }, onClick: next === null ? null : () => onNext(next) }} /> : null}
        <span className="log-filters-end">
          <button type="button" role="switch" className="follow-switch" data-log-follow aria-checked={follow ? "true" : "false"} onClick={() => turn(!follow)}>
            <span>Follow live</span>
            <span className="switch-track" aria-hidden="true"><span className="switch-thumb" /></span>
          </button>
          <button type="button" className="secondary-button log-download" data-log-download disabled={shown.length === 0} onClick={() => saveLines(LOG_FILE.test(page.name) ? page.name : "log.log", shown)}><Icon name="download" size={16} />Download</button>
        </span>
      </div>
      {lines.length === 0 ? <p>This log has no more lines.</p> : null}
      {lines.length > 0 && shown.length === 0 ? <p>No lines match the filter.</p> : null}
      <LogLines shown={shown} total={total} ended={next === null} follow={follow} onFollow={turn} marked={mark} numbers={kept.map(([, at]) => at)} />
      <p className="log-count">{shown.length + " of " + lines.length + " lines"}</p>
      {truncated && next === null ? <p>The log was cut short: only its first part is shown.</p> : null}
    </>
  );
}

