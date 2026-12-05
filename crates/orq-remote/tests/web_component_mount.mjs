// Mounts components of the web page on their own: bundles a JSX module with React from web-src, runs it in jsdom
// and prints as JSON what its exported `run({ settle, listeners })` answered.
// Usage: node web_component_mount.mjs <entry.jsx>
//
// `settle()` waits for React's work to finish; `listeners(type)` counts the listeners of event `type` the document
// holds now, so a test sees a component remove the ones it added.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const web = join(here, "../web-src");
const require = createRequire(join(web, "package.json"));
const { JSDOM } = require("jsdom");
const { build } = require("esbuild");

const [, , entryPath] = process.argv;
const built = await build({
  stdin: { contents: readFileSync(entryPath, "utf8"), resolveDir: web, loader: "jsx" },
  bundle: true,
  write: false,
  format: "iife",
  globalName: "__mounted",
  jsx: "automatic",
  define: { "process.env.NODE_ENV": '"production"' },
  logLevel: "silent",
});

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost/", runScripts: "outside-only" });
const { window } = dom;

// The document's live listeners by event type, as the browser keeps them: one per listener and capture flag.
const live = new Map();
const capture = (options) => (typeof options === "boolean" ? options : Boolean(options && options.capture));
const same = (type, listener, options) => [...(live.get(type) || [])].find((held) => held.listener === listener && held.capture === capture(options));
const add = window.document.addEventListener.bind(window.document);
const remove = window.document.removeEventListener.bind(window.document);
window.document.addEventListener = (type, listener, options) => {
  if (!live.has(type)) live.set(type, new Set());
  if (same(type, listener, options) === undefined) live.get(type).add({ listener, capture: capture(options) });
  return add(type, listener, options);
};
window.document.removeEventListener = (type, listener, options) => {
  const held = same(type, listener, options);
  if (held !== undefined) live.get(type).delete(held);
  return remove(type, listener, options);
};
const listeners = (type) => (live.get(type) || new Set()).size;

// Any error the page raises fails the run, so a crashed render is never mistaken for a quiet one.
const pageErrors = [];
window.addEventListener("error", (event) => pageErrors.push(event.error && event.error.stack ? event.error.stack : event.message));

// React and jsdom schedule work on timers, so wait a little for it to finish.
const settle = async () => {
  for (let i = 0; i < 10; i++) await new Promise((resolve) => setTimeout(resolve, 5));
};

try {
  window.eval(built.outputFiles[0].text);
  const answer = await window.__mounted.run({ settle, listeners });
  if (pageErrors.length > 0) throw new Error("the page raised " + pageErrors.length + " error(s):\n" + pageErrors.join("\n"));
  window.close();
  process.stdout.write(JSON.stringify(answer));
} catch (error) {
  process.stderr.write(String(error && error.stack ? error.stack : error));
  process.exit(1);
}
