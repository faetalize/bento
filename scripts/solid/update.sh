#!/usr/bin/env bash
# Puts a Solid release in bento. Its parts have to come from the same release:
#
# - resources/shell/vendor/solid.js, the runtime bento's shell imports, bundled from entry.js
# - resources/shell/types/solid-js and types/@solidjs/signals, Solid's types for editors
# - solidjs-compiler in Cargo.toml, Solid's Rust compiler, at the commit npm says the release was
#   made from (Solid tags no 2.x releases in git)
# - the oxc_* crates in Cargo.toml, at the version that compiler uses, since bento hands the
#   compiler's syntax trees to its own Oxc code
#
#   scripts/solid/update.sh         # the release package.json names, e.g. after dependabot bumps it
#   scripts/solid/update.sh 2.0.4   # another release
#
# Needs node, npm, cargo and jq. Build bento afterwards to see the compiler still fits.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
shell=$root/resources/shell
cd "$here"

if [[ $# -gt 0 ]]; then
  # @solidjs/signals at the version solid-js was released with, not the newest one its range
  # takes, so that the runtime and the types are the release's own.
  signals=$(npm view "solid-js@$1" 'dependencies.@solidjs/signals')
  npm install --save-exact --no-audit --no-fund \
    "solid-js@$1" "@solidjs/universal@$1" "@solidjs/signals@${signals#[\^~]}"
else
  npm ci --no-audit --no-fund
fi
version=$(node -p 'require("solid-js/package.json").version')

{
  echo "// Solid $version (solid-js, @solidjs/signals and @solidjs/universal), bundled for bento with esbuild:"
  echo "// https://github.com/solidjs/solid. MIT License, Copyright (c) 2016-2025 Ryan Carniato."
  node_modules/.bin/esbuild entry.js --bundle --format=esm --minify --log-level=warning
} > "$shell/vendor/solid.js"

types=$shell/types
find "$types/solid-js" -mindepth 1 -maxdepth 1 ! -name README -exec rm -rf {} +
cp -R node_modules/solid-js/types/. "$types/solid-js/"
cat > "$types/solid-js/README" <<EOF
Solid's types, as solid-js $version ships them, for editors: https://github.com/solidjs/solid.
MIT License, Copyright (c) 2016-2025 Ryan Carniato.
EOF
rm -rf "$types/@solidjs/signals"
mkdir -p "$types/@solidjs/signals"
cp -R node_modules/@solidjs/signals/dist/types/. "$types/@solidjs/signals/"
cp node_modules/@solidjs/signals/LICENSE "$types/@solidjs/signals/"

rev=$(npm view "solid-js@$version" gitHead)
if [[ ! $rev =~ ^[0-9a-f]{40}$ ]]; then
  echo "npm doesn't say which commit solid-js $version was made from" >&2
  exit 1
fi
sed -i -E "s|^(solidjs-compiler = \{ git = \"https://github.com/solidjs/solid\", rev = \")[0-9a-f]+\"|\1$rev\"|" \
  "$root/Cargo.toml"
grep -q "rev = \"$rev\"" "$root/Cargo.toml" || {
  echo "couldn't find solidjs-compiler's rev in Cargo.toml" >&2
  exit 1
}

cd "$root"
# cargo metadata resolves Cargo.lock against the new revision.
oxc=$(cargo metadata --format-version 1 | jq -r '
  .packages[] | select(.name == "solidjs-compiler")
  | .dependencies[] | select(.name == "oxc_parser") | .req')
oxc=${oxc#[\^~=]}
oxc=$(cut -d. -f1-2 <<<"$oxc")
sed -i -E "s|^(oxc_[a-z_]+ = \")[^\"]+\"|\1$oxc\"|" "$root/Cargo.toml"
cargo metadata --format-version 1 >/dev/null

echo "Solid $version: compiler at $rev, Oxc $oxc"
