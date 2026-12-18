#!/usr/bin/env bash
# Reproduces the numbers in docs/test-speed.md. Needs cargo-nextest and python3; `web` also needs
# node and `npm ci` in crates/orq-remote/web-src.
#
#   scripts/test-speed.sh gate            time both gate commands, then report per binary and the 50 slowest
#   scripts/test-speed.sh report <file>   report from a nextest JUnit file (*.xml) or a log such as gate.log
#   scripts/test-speed.sh web [runs]      split one web test into node start, jsdom + bundle, and scenario
#   scripts/test-speed.sh sccache         sccache statistics before and after a second worktree's build
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

tmp=$(mktemp -d)
second_worktree=
cleanup() {
    if [ -n "$second_worktree" ]; then
        git -C "$root" worktree remove --force "$second_worktree" || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT

now() { date +%s.%N; }
since() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.1f", b - a }'; }

load() { echo "load: $(cat /proc/loadavg) on $(nproc) CPUs"; }

# A TOML basic string holding $1: a quote, a backslash or a control character becomes a \u escape.
toml_string() {
    python3 -I -c 'import sys
print("\"" + "".join(f"\\u{ord(c):04x}" if c in "\"\\\x7f" or c < " " else c for c in sys.argv[1]) + "\"")' "$1"
}

# JUnit has a time stamp per test, so it gives each binary's wall time. A log has only durations.
report() {
    python3 -I - "$1" <<'PY'
import re
import sys
import xml.etree.ElementTree as ET
from datetime import datetime

path = sys.argv[1]
tests = {}  # (binary, test) -> (seconds, start or None)

if path.endswith(".xml"):
    for case in ET.parse(path).getroot().iter("testcase"):
        stamp = case.get("timestamp")
        start = datetime.fromisoformat(stamp).timestamp() if stamp else None
        tests[(case.get("classname"), case.get("name"))] = (float(case.get("time", "0")), start)
else:
    # A finished test: a retried one ends as "TRY 2 PASS" or "FLAKY 2/2"; the last line wins.
    line_re = re.compile(
        r"^\s*(?:TRY \d+ )?(?:PASS|FAIL|LEAK|TIMEOUT|FLAKY \d+/\d+)\s+"
        r"\[\s*([\d.]+)s\]\s+(?:\(\s*\d+/\d+\)\s+)?(\S+)\s+(\S+)\s*$"
    )
    with open(path, errors="replace") as log:
        for line in log:
            found = line_re.match(line)
            if found:
                tests[(found[2], found[3])] = (float(found[1]), None)

if not tests:
    sys.exit(f"no finished tests found in {path}")

binaries = {}
for (binary, _), timing in tests.items():
    binaries.setdefault(binary, []).append(timing)


def wall(timings):
    if any(start is None for _, start in timings):
        return "-"
    first = min(start for _, start in timings)
    return f"{max(start + seconds for seconds, start in timings) - first:.1f}"


total = sum(seconds for seconds, _ in tests.values())
print(f"{len(tests)} tests in {len(binaries)} binaries, {total:.0f} s summed\n")
print("| binary | tests | summed s | wall s |")
print("|---|---:|---:|---:|")
for binary, timings in sorted(binaries.items(), key=lambda item: -sum(s for s, _ in item[1])):
    print(f"| {binary} | {len(timings)} | {sum(s for s, _ in timings):.1f} | {wall(timings)} |")

print("\n| # | seconds | binary | test |")
print("|---:|---:|---|---|")
slowest = sorted(tests.items(), key=lambda item: -item[1][0])[:50]
for number, ((binary, name), (seconds, _)) in enumerate(slowest, 1):
    print(f"| {number} | {seconds:.1f} | {binary} | {name} |")
PY
}

gate() {
    cd "$root"
    load
    local start status=0 target
    # Where cargo really builds: the environment or a Cargo config file can move it.
    target=$(cargo metadata --format-version 1 --no-deps |
        python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
    start=$(now)
    cargo nextest run --workspace --no-run
    echo "build, nextest: $(since "$start") s"

    # The gate's own command, with JUnit output switched on in a copy of the repository's config.
    cp .config/nextest.toml "$tmp/nextest.toml"
    # An absolute path, so the file's place does not depend on where nextest keeps its own.
    local junit=$tmp/junit.xml
    # mktemp follows $TMPDIR, which may hold a quote, a backslash or a control character.
    printf '\n[profile.default.junit]\npath = %s\n' "$(toml_string "$junit")" >>"$tmp/nextest.toml"
    start=$(now)
    cargo nextest run --config-file "$tmp/nextest.toml" --workspace --no-fail-fast --no-tests=pass || status=$?
    echo "test run, nextest: $(since "$start") s (exit $status)"
    load

    start=$(now)
    cargo test --workspace --doc || status=$?
    echo "doc tests, build and run: $(since "$start") s (cargo's Finished line above is the build)"

    echo "target/: $(du -sh "$target" | cut -f1)"
    echo "CARGO_INCREMENTAL=${CARGO_INCREMENTAL-unset}; incremental/: $(du -sh "$target/debug/incremental" 2>/dev/null | cut -f1 || echo none)"
    sed -n '/^\[profile/,/^$/p' Cargo.toml

    if [ -f "$junit" ]; then
        cp "$junit" "$target/test-speed-junit.xml"
        echo "JUnit file kept at $target/test-speed-junit.xml"
        report "$junit"
    fi
    return "$status"
}

median() { sort -n | awk '{ v[NR] = $1 } END { print (NR % 2) ? v[(NR + 1) / 2] : (v[NR / 2] + v[NR / 2 + 1]) / 2 }'; }

web() {
    local runs=${1:-11} crate=$root/crates/orq-remote
    local bundle=$crate/web/app.react.js package=$crate/web-src/package.json
    local scenario='{"responses":[{"status":200,"json":[]}],"steps":[]}'
    local i start
    # Loaded into the real harness ahead of it. The phases are marked on node's own clock, which
    # starts with the process: up to here, up to the bundle having been evaluated, and up to exit.
    cat >"$tmp/marks.cjs" <<'JS'
const { appendFileSync } = require("fs");
const started = performance.now();
// The harness evaluates the bundle with vm.Script(...).runInContext, once per scenario: the mark is taken when
// that returns. Only the one-node-per-scenario run (a bundle and a scenario as arguments) is measured here; a
// harness server pays node start and the bundle's compile once, so its per-scenario phases are not these.
// jsdom runs scripts of its own through vm too while it builds the window, so only the Script the harness
// compiles from the bundle's own file name counts.
let loaded;
const vm = require("node:vm");
const bundle = process.argv[2];
const Script = vm.Script;
vm.Script = class extends Script {
    constructor(code, options) {
        super(code, options);
        const name = typeof options === "string" ? options : options && options.filename;
        if (name === bundle) {
            const run = this.runInContext;
            this.runInContext = (...args) => {
                const result = run.apply(this, args);
                if (loaded === undefined) loaded = performance.now();
                return result;
            };
        }
    }
};
process.on("exit", () => {
    const end = performance.now();
    if (loaded === undefined) loaded = end;
    const phases = [started, loaded - started, end - loaded];
    appendFileSync(process.env.WEB_MARKS, phases.map(Math.floor).join(" ") + "\n");
});
JS
    load
    for ((i = 0; i < runs; i++)); do
        start=$(now)
        WEB_PACKAGE=$package WEB_MARKS=$tmp/marks node --require "$tmp/marks.cjs" \
            "$crate/tests/web_react_harness.mjs" "$bundle" "$scenario" >/dev/null
        since_ms "$start" >>"$tmp/whole"
    done
    echo "median of $runs runs, a scenario with one reply and no steps:"
    echo "  node start:         $(awk '{ print $1 }' "$tmp/marks" | median) ms"
    echo "  jsdom and bundle:   $(awk '{ print $2 }' "$tmp/marks" | median) ms"
    echo "  scenario:           $(awk '{ print $3 }' "$tmp/marks" | median) ms"
    echo "  whole harness:      $(median <"$tmp/whole") ms, timed from outside the process"
}

since_ms() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.0f\n", (b - a) * 1000 }'; }

# Two fresh builds: this checkout's committed HEAD in a new worktree, so the second one can hit
# what earlier builds put in the cache. The statistics are the server's, so build nothing else meanwhile.
sccache_check() {
    git -C "$root" worktree add --detach "$tmp/second" HEAD
    second_worktree=$tmp/second
    echo "== before the second worktree's build"
    sccache --show-stats
    local start
    start=$(now)
    (cd "$second_worktree" && CARGO_TARGET_DIR="$second_worktree/target" cargo build --workspace --tests)
    echo "second worktree build: $(since "$start") s"
    echo "== after"
    sccache --show-stats
}

case ${1:-} in
    gate) gate ;;
    report) report "${2:?usage: $0 report <junit.xml or log>}" ;;
    web) web "${2:-}" ;;
    sccache) sccache_check ;;
    *)
        echo "usage: $0 gate | report <junit.xml or log> | web [runs] | sccache" >&2
        exit 2
        ;;
esac
