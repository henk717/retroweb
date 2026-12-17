#!/usr/bin/env bash
# Build Fador's MIT-licensed headless DOS engine into one static archive per
# APE target. The large frontend is O0; the emulation core uses O2. Keep each
# architecture and compilation job separate to limit peak memory.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
sdk="${RUST_APE_HOME:-$HOME/.cache/rust-ape}/vendor/cosmocc"
out="${RETROWEB_FADOR_BUILD_DIR:-$root/target/fador-ape}"
for arch in x86_64 aarch64; do
  dir="$out/$arch"
  cmake -S "$root/third_party/fador" -B "$dir" \
    -DCMAKE_CXX_COMPILER="$sdk/bin/$arch-unknown-cosmo-c++" \
    -DCMAKE_AR="$(command -v ar)" -DCMAKE_RANLIB="$(command -v ranlib)" \
    -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS_RELEASE='-O2 -DNDEBUG'
  cmake --build "$dir" --parallel "${RETROWEB_FADOR_JOBS:-1}"
done
