#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Browser build into ui-native/dist, for `ogm-web --files ui-native/dist`.
#
#   scripts/build-web.sh          optimized
#   scripts/build-web.sh --dev    quick, large
set -euo pipefail
cd "$(dirname "$0")/.."

profile=web dir=web
if [[ "${1:-}" == --dev ]]; then
  profile=dev dir=debug
fi

# The command-line tool and the library must be the same version.
want=$(sed -n '/^name = "wasm-bindgen"$/{n;s/version = "\(.*\)"/\1/p}' Cargo.lock)
have=$(wasm-bindgen --version 2>/dev/null | cut -d' ' -f2 || true)
if [[ "$have" != "$want" ]]; then
  echo "needs: cargo install wasm-bindgen-cli --locked --version $want (found: ${have:-none})" >&2
  exit 1
fi

cargo build --locked --target wasm32-unknown-unknown --profile "$profile"
rm -rf dist
wasm-bindgen --target web --no-typescript --remove-name-section --out-dir dist --out-name ogm-ui \
  "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$dir/ogm-ui.wasm"
cp web/index.html web/start.js web/fonts/OFL.txt dist/
# ogm-web sends the compressed files to browsers that accept them.
gzip --keep --best dist/*.js dist/*.wasm
ls -l dist
