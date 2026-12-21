#!/usr/bin/env bash
# Build the orq package for this machine's platform: orq-<version>-<os>-<arch>.tar.gz in ./dist.
#
#   packaging/build-package.sh <mcp-cli checkout> <outside-in-tdd-mcp checkout> <project-mcp checkout>
#
# Run from the orq-cli checkout; the GitHub workflow .github/workflows/package.yml runs it on each platform.
# The package holds orq and mcpctl built here, the two MCPs' sources, install.sh and a VERSIONS file.
set -euo pipefail

MCP_CLI="$(cd "${1:?mcp-cli checkout}" && pwd)"
MCPS=("$(cd "${2:?outside-in-tdd-mcp checkout}" && pwd)" "$(cd "${3:?project-mcp checkout}" && pwd)")
ROOT="$(git rev-parse --show-toplevel)"

case "$(uname -s)" in Darwin) OS=darwin ;; Linux) OS=linux ;; *) echo "unsupported OS" >&2; exit 1 ;; esac
case "$(uname -m)" in arm64 | aarch64) ARCH=arm64 ;; x86_64 | amd64) ARCH=x86_64 ;; *) echo "unsupported CPU" >&2; exit 1 ;; esac
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
NAME="orq-$VERSION-$OS-$ARCH"
OUT="$ROOT/dist/$NAME"

echo "== building orq $VERSION"
(cd "$ROOT" && cargo build --release --locked -p orq-cli)
echo "== building mcpctl"
(cd "$MCP_CLI" && cargo build --release --locked)

[ -d "$OUT" ] && find "$OUT" -maxdepth 0 -exec rm -r {} +
mkdir -p "$OUT/bin" "$OUT/lib" "$OUT/mcp"
install -m 755 "$ROOT/target/release/orq" "$OUT/bin/orq"
install -m 755 "$MCP_CLI/target/release/mcp-cli" "$OUT/bin/mcpctl"
install -m 755 "$ROOT/packaging/install.sh" "$OUT/install.sh"
install -m 644 "$ROOT/packaging/lib/prompt.sh" "$OUT/lib/prompt.sh"
install -m 644 "$ROOT/packaging/README.md" "$OUT/README.md"

{
  echo "platform=$OS-$ARCH"
  echo "orq=$VERSION"
  echo "orq_commit=$(git -C "$ROOT" rev-parse --short HEAD)"
  echo "mcpctl=$(sed -n 's/^version = "\(.*\)"/\1/p' "$MCP_CLI/Cargo.toml" | head -1)"
} >"$OUT/VERSIONS"

for src in "${MCPS[@]}"; do
  name="$(basename "$src")"
  version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$src/pyproject.toml" | head -1)"
  mkdir -p "$OUT/mcp/$name"
  # Only what git tracks: no virtualenvs, caches or local files.
  git -C "$src" archive --format=tar HEAD | tar -x -C "$OUT/mcp/$name"
  echo "$name=$version" >>"$OUT/VERSIONS"
done

"$OUT/bin/orq" --version
tar -C "$ROOT/dist" -czf "$ROOT/dist/$NAME.tar.gz" "$NAME"
echo "== $ROOT/dist/$NAME.tar.gz"
cat "$OUT/VERSIONS"
