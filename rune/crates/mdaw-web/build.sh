#!/usr/bin/env bash
# Web spike: builds micro-daw for the browser into OUT (default rune/target/web) with Rune's own
# web-build.sh (from the pinned Rune checkout), then adds this crate's page and AudioWorklets.
#   crates/mdaw-web/build.sh [--threads] [--dev] [--out DIR] [other web-build.sh options]
#   crates/mdaw-web/serve.py 8000 target/web     # open http://localhost:8000 in Chrome
#
# --threads: the engine core runs on the browser's audio thread (docs/web-wasm-spike.md). The
# AudioWorklet then instantiates this same wasm on the same memory, which needs:
#   - a shared memory: the `atomics` target feature, and a standard library built with it
#     (`-Z build-std`; RUSTC_BOOTSTRAP=1 lets the pinned stable toolchain do that, with its
#     `rust-src` component: rustup component add rust-src);
#   - Rune itself to compile and run with `atomics`: three small changes (rune-atomics.patch),
#     applied to a copy of the pinned checkout, which this build uses in place of the git one
#     (through cargo --config, with its own lockfile: the workspace's files are not touched);
#   - a page that is cross-origin isolated (serve.py sends the two headers).
# It builds into its own target folder (target/web-threads): other flags, another std.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.."
out=target/web
threads=false
args=()
for arg in "$@"; do
    if [[ $arg == --threads ]]; then threads=true; else args+=("$arg"); fi
done
for ((i = 0; i < ${#args[@]}; i++)); do
    [[ ${args[i]} == --out ]] && out=${args[i + 1]}
done
meta=$(cargo metadata --format-version 1)
rune_dir=$(python3 -c '
import json,sys,os
m=json.load(sys.stdin)
print(next(os.path.dirname(os.path.dirname(os.path.dirname(p["manifest_path"]))) for p in m["packages"] if p["name"]=="rune"))' <<< "$meta")
if $threads; then
    if ! rustup component list --installed | grep -q '^rust-src'; then
        echo "--threads builds the standard library: rustup component add rust-src" >&2
        exit 2
    fi
    target=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' <<< "$meta")/web-threads
    patched=$target/rune-atomics
    # The copy is made again only when the checkout or the patch changed (a fresh copy would
    # rebuild Rune every time).
    stamp="$rune_dir $(shasum "$here/rune-atomics.patch" | cut -d' ' -f1)"
    if [[ ! -f $patched/.stamp || $(cat "$patched/.stamp") != "$stamp" ]]; then
        rm -rf "$patched"
        mkdir -p "$patched"
        cp -R "$rune_dir/crates" "$rune_dir/vendor" "$rune_dir/Cargo.toml" "$patched/"
        patch -d "$patched" -p1 --quiet < "$here/rune-atomics.patch"
        echo "$stamp" > "$patched/.stamp"
    fi
    mkdir -p "$target/lock"
    cp Cargo.lock "$target/lock/Cargo.lock"
    real_cargo=$(rustup which cargo)
    cat > "$target/cargo" <<WRAPPER
#!/usr/bin/env bash
exec "$real_cargo" "\$@" \\
    --config 'resolver.lockfile-path="$target/lock/Cargo.lock"' \\
    --config 'patch."https://github.com/anomalyco/rune".rune.path="$patched/crates/rune"'
WRAPPER
    chmod +x "$target/cargo"
    export CARGO="$target/cargo" CARGO_TARGET_DIR="$target" RUSTC_BOOTSTRAP=1 \
        CARGO_UNSTABLE_BUILD_STD=std,panic_abort
    # The shared memory is imported (the page makes it, the worklet gets the same one) and
    # needs a maximum: 2 GiB. The TLS symbols are what wasm-bindgen sets each thread up with.
    export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+atomics,+bulk-memory,+mutable-globals \
-C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=2147483648 \
-C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size \
-C link-arg=--export=__tls_align -C link-arg=--export=__tls_base"
fi
"$rune_dir/scripts/web-build.sh" mdaw-web --no-html ${args[@]+"${args[@]}"}
cp "$here"/web/* "$out/"
# Rune fetches its full Inter faces after the first frame; web-build.sh only copies them when it
# finds them in the build's dep-info, which this app's own fonts hide.
cp "$rune_dir"/crates/rune/assets/web/Inter-*.ttf "$out/"
if $threads; then
    echo "Page: $out/index.html (shared memory: serve it with crates/mdaw-web/serve.py PORT $out)"
else
    echo "Page: $out/index.html"
fi
