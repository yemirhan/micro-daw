#!/usr/bin/env bash
# Web spike: builds micro-daw for the browser into OUT (default rune/target/web) with Rune's own
# web-build.sh (from the pinned Rune checkout), then adds this crate's page and AudioWorklet.
#   crates/mdaw-web/build.sh [--dev] [--out DIR] [other web-build.sh options]
#   python3 -m http.server 8000 -d target/web   # open http://localhost:8000 in Chrome
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.."
out=target/web
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
    [[ ${args[i]} == --out ]] && out=${args[i + 1]}
done
rune_dir=$(cargo metadata --format-version 1 | python3 -c '
import json,sys,os
m=json.load(sys.stdin)
print(next(os.path.dirname(os.path.dirname(os.path.dirname(p["manifest_path"]))) for p in m["packages"] if p["name"]=="rune"))')
"$rune_dir/scripts/web-build.sh" mdaw-web --no-html "$@"
cp "$here/web/index.html" "$here/web/worklet.js" "$out/"
# Rune fetches its full Inter faces after the first frame; web-build.sh only copies them when it
# finds them in the build's dep-info, which this app's own fonts hide.
cp "$rune_dir"/crates/rune/assets/web/Inter-*.ttf "$out/"
echo "Page: $out/index.html"
