#!/usr/bin/env bash
# build-ape.sh — Build `retroweb` into a single fat Cosmopolitan APE (`retroweb.com`)
# that runs unmodified on Linux, macOS, and Windows across both x86-64 and arm64.
#
# Modeled on shanty-rs & nostella's rust-ape workflow using https://github.com/starccy/rust-ape:
#   ./build-ape.sh              # debug APE   -> target/ape/debug/retroweb.com + bin/retroweb.com
#   ./build-ape.sh --release    # release APE -> target/ape/release/retroweb.com + bin/retroweb.com
#   ./build-ape.sh --release --tiny
# Sanitize before bootstrapping the SDK, compiling sidecars, or invoking Cargo.
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$HERE/tools/ape-clean-env.sh" || exit 1
ape_clean_environment "${BASH_SOURCE[0]}" "$@"

if [[ -e /proc/sys/fs/binfmt_misc/WSLInterop ]]; then
  sudo sh -c 'echo -1 > /proc/sys/fs/binfmt_misc/WSLInterop'
fi

# Do not change system binfmt handlers or require sudo. An enabled Mono CLI
# handler may intercept Cosmopolitan executables on some Linux installations.
if [[ -r /proc/sys/fs/binfmt_misc/cli ]] && grep -q '^enabled' /proc/sys/fs/binfmt_misc/cli; then
    echo "warning: enabled Mono binfmt handler may intercept APE executables; disable it if tool startup hangs" >&2
fi

set -euo pipefail

SDK_COMMIT="0e2d0a89f4c089c7f21377a9c7ce51a6e82c2791"
SDK="${RUST_APE_HOME:-$HOME/.cache/retroweb-rust-ape-${SDK_COMMIT:0:12}}"
SDK_REPO="${RUST_APE_REPO:-https://github.com/starccy/rust-ape.git}"
if [[ "$SDK" =~ [[:space:]] ]]; then
    if [ -n "${RUST_APE_HOME:-}" ]; then
        echo "error: RUST_APE_HOME must not contain whitespace; unset it to use the automatic SDK path" >&2
        exit 1
    fi
    SDK="/var/tmp/retroweb-rust-ape-$(id -u)-${SDK_COMMIT:0:12}"
fi
# build.rs and bundled native libraries must use this exact pinned SDK too.
export RUST_APE_HOME="$SDK"

if [ -d "$HOME/.local/cargo/bin" ]; then
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.local/rustup}"
    export CARGO_HOME="${CARGO_HOME:-$HOME/.local/cargo}"
    export PATH="$CARGO_HOME/bin:$PATH"
fi

PROFILE="debug"
EXTRA_ARGS=()
for arg in "$@"; do
    case "$arg" in
        --release)
            PROFILE="release"
            EXTRA_ARGS+=("--release")
            ;;
        --tiny|--clean-std)
            EXTRA_ARGS+=("$arg")
            ;;
        -h|--help)
            sed -n '2,9p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "error: unknown flag '$arg' (supported: --release, --tiny, --clean-std)" >&2
            exit 2
            ;;
    esac
done

# OpenSSL's generated makefiles do not quote compiler/build paths containing
# whitespace. Build a temporary source copy at a safe path, then place the
# resulting single-file executable in the original directory. Never copy the
# user's data, build cache, or installed games into the staging directory.
if [[ "$HERE" =~ [[:space:]] ]]; then
    command -v tar >/dev/null 2>&1 || { echo "error: tar is required" >&2; exit 1; }
    STAGING_BASE="$HOME/.cache"
    if [[ "$STAGING_BASE" =~ [[:space:]] ]]; then STAGING_BASE="/var/tmp"; fi
    mkdir -p "$STAGING_BASE"
    STAGING="$(mktemp -d "$STAGING_BASE/retroweb-src.XXXXXX")"
    trap 'rm -rf "$STAGING"' EXIT
    echo "==> staging source in a path without spaces for the OpenSSL build"
    (cd "$HERE" && tar --exclude=./target --exclude=./bin --exclude=./.git --exclude=./data --exclude=./research/pit -cf - .) | (cd "$STAGING" && tar -xf -)
    (cd "$STAGING" && bash ./build-ape.sh "$@")
    mkdir -p "$HERE/bin" "$HERE/target/ape/$PROFILE"
    cp -f "$STAGING/bin/retroweb.com" "$HERE/bin/retroweb.com"
    cp -f "$STAGING/bin/retroweb.com" "$HERE/target/ape/$PROFILE/retroweb.com"
    chmod +x "$HERE/bin/retroweb.com" "$HERE/target/ape/$PROFILE/retroweb.com"
    echo "==> built $HERE/bin/retroweb.com"
    exit 0
fi

for cmd in git cc curl unzip patch tar xz cmake make perl ar ranlib; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required host command '$cmd' not found on PATH; see BUILDING.md" >&2
        exit 1
    fi
done

# A fresh Linux build host can bootstrap Rust without changing shell profiles or
# system packages. If Rust is already available, respect the existing toolchain.
if ! command -v rustup >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
    echo "==> installing rustup into a private cache (no system changes)"
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.cache/retroweb-rustup}"
    export CARGO_HOME="${CARGO_HOME:-$HOME/.cache/retroweb-cargo}"
    mkdir -p "$HOME/.cache"
    installer="$(mktemp "$HOME/.cache/retroweb-rustup-init.XXXXXX")"
    if ! curl -fsSL --retry 3 https://sh.rustup.rs -o "$installer"; then
        rm -f "$installer"; echo "error: could not download rustup" >&2; exit 1
    fi
    if ! sh "$installer" -y --profile minimal --default-toolchain stable --no-modify-path; then
        rm -f "$installer"; echo "error: rustup installation failed" >&2; exit 1
    fi
    rm -f "$installer"
    export PATH="$CARGO_HOME/bin:$PATH"
fi

if [ ! -d "$SDK/.git" ]; then
    if [ -e "$SDK" ]; then
        echo "error: SDK path exists but is not a git checkout: $SDK" >&2; exit 1
    fi
    echo "==> fetching pinned rust-ape SDK $SDK_COMMIT"
    mkdir -p "$(dirname "$SDK")"
    temp_sdk="${SDK}.install.$$"
    if [ -e "$temp_sdk" ]; then echo "error: SDK staging path exists: $temp_sdk" >&2; exit 1; fi
    if ! ( git init -q "$temp_sdk" && git -C "$temp_sdk" remote add origin "$SDK_REPO" &&
           git -C "$temp_sdk" fetch -q --depth 1 origin "$SDK_COMMIT" &&
           git -C "$temp_sdk" checkout -q --detach FETCH_HEAD ); then
        rm -rf "$temp_sdk"; echo "error: could not fetch pinned rust-ape SDK" >&2; exit 1
    fi
    mv "$temp_sdk" "$SDK"
fi
SDK_ACTUAL="$(git -C "$SDK" rev-parse HEAD 2>/dev/null || true)"
if [ "$SDK_ACTUAL" != "$SDK_COMMIT" ]; then
    echo "error: $SDK is not the pinned rust-ape revision $SDK_COMMIT (found $SDK_ACTUAL)" >&2
    echo "Use the default SDK path or set RUST_APE_HOME to the pinned checkout." >&2
    exit 1
fi

NIGHTLY="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$SDK/rust-toolchain.toml")"
if [ -z "$NIGHTLY" ]; then
    echo "error: could not parse [toolchain].channel from $SDK/rust-toolchain.toml" >&2
    exit 1
fi

if ! rustup toolchain list | grep -q "^${NIGHTLY}"; then
    echo "==> installing Rust toolchain $NIGHTLY (minimal + rust-src)"
    rustup toolchain install "$NIGHTLY" --profile minimal --component rust-src
else
    rustup component add rust-src --toolchain "$NIGHTLY" >/dev/null 2>&1 || true
fi

if [ ! -d "$SDK/vendor/library" ] || [ ! -d "$SDK/vendor/cosmocc/bin" ] || [ ! -f "$SDK/generated/x86_64-unknown-linux-musl.json" ]; then
    echo "==> running initial rust-ape SDK setup"
    if ! (cd "$SDK" && CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo xtask setup); then
        COSMO_VER="$(sed -n 's/^pub const COSMOCC_VERSION: &str = "\(.*\)";/\1/p' "$SDK/xtask/src/config.rs")"
        if [ -n "$COSMO_VER" ] && [ ! -f "$SDK/cache/cosmocc-${COSMO_VER}.zip" ]; then
            echo "==> retrying cosmocc-${COSMO_VER}.zip via official GitHub release mirror"
            mkdir -p "$SDK/cache"
            curl -fsSL --retry 3 \
                "https://github.com/jart/cosmopolitan/releases/download/${COSMO_VER}/cosmocc-${COSMO_VER}.zip" \
                -o "$SDK/cache/cosmocc-${COSMO_VER}.zip"
            (cd "$SDK" && CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo xtask setup)
        else
            exit 1
        fi
    fi
fi

if [ -f "$HERE/.cargo/config.toml" ] && grep -q 'aarch64-unknown-linux-musl' "$HERE/.cargo/config.toml"; then
    echo "error: .cargo/config.toml sets aarch64-unknown-linux-musl, which overrides rust-ape's cosmocc linker" >&2
    exit 1
fi

BACKUP_DIR="$HERE/ape-overrides/.backup.$$"
mkdir -p "$BACKUP_DIR"
cp "$HERE/Cargo.toml" "$BACKUP_DIR/Cargo.toml"
if [ -f "$HERE/Cargo.lock" ]; then
    cp "$HERE/Cargo.lock" "$BACKUP_DIR/Cargo.lock"
fi
HAD_TOOLCHAIN=0
if [ -f "$HERE/rust-toolchain.toml" ]; then
    HAD_TOOLCHAIN=1
    cp "$HERE/rust-toolchain.toml" "$BACKUP_DIR/rust-toolchain.toml"
fi

restore() {
    if [ -d "$BACKUP_DIR" ]; then
        cp "$BACKUP_DIR/Cargo.toml" "$HERE/Cargo.toml"
        if [ -f "$BACKUP_DIR/Cargo.lock" ]; then
            cp "$BACKUP_DIR/Cargo.lock" "$HERE/Cargo.lock"
        fi
        if [ "$HAD_TOOLCHAIN" -eq 1 ]; then
            cp "$BACKUP_DIR/rust-toolchain.toml" "$HERE/rust-toolchain.toml"
        else
            rm -f "$HERE/rust-toolchain.toml"
        fi
        rm -rf "$BACKUP_DIR"
        rmdir "$HERE/ape-overrides" 2>/dev/null || true
    fi
}
trap restore EXIT

VENDOR_PATCHES="$SDK/vendor/patches"
if grep -q '^\[patch\.crates-io\]' "$HERE/Cargo.toml"; then
    cat >> "$HERE/Cargo.toml" <<EOF
# === APE-BUILD-BEGIN ===
errno = { path = "$VENDOR_PATCHES/errno" }
libc = { path = "$VENDOR_PATCHES/libc" }
# === APE-BUILD-END ===
EOF
else
    cat >> "$HERE/Cargo.toml" <<EOF

# === APE-BUILD-BEGIN ===
[patch.crates-io]
errno = { path = "$VENDOR_PATCHES/errno" }
libc = { path = "$VENDOR_PATCHES/libc" }
# === APE-BUILD-END ===
EOF
fi

cp "$SDK/rust-toolchain.toml" "$HERE/rust-toolchain.toml"

ERRNO_VER="$(sed -n 's/^version = "\(.*\)"/\1/p' "$VENDOR_PATCHES/errno/Cargo.toml" | head -n 1)"
LIBC_VER="$(sed -n 's/^version = "\(.*\)"/\1/p' "$VENDOR_PATCHES/libc/Cargo.toml" | head -n 1)"

echo "==> aligning Cargo.lock to cosmo-patched crates (errno=$ERRNO_VER, libc=$LIBC_VER)"
(
    cd "$HERE"
    if ! RUSTUP_TOOLCHAIN="$NIGHTLY" cargo update -p libc --precise "$LIBC_VER" 2>/dev/null; then
        RUSTUP_TOOLCHAIN="$NIGHTLY" cargo update -p mio --precise 1.2.0 || true
        RUSTUP_TOOLCHAIN="$NIGHTLY" cargo update -p libc --precise "$LIBC_VER"
    fi
    RUSTUP_TOOLCHAIN="$NIGHTLY" cargo update -p errno --precise "$ERRNO_VER"
)

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
# OpenSSL's GNU strerror_r detection does not match Cosmopolitan's POSIX ABI.
# Apply POSIX feature macros only to OpenSSL's o_str.c compile, leaving other
# C dependencies on the SDK's standard compatibility flags.
TOOLS_DIR="$HERE/target/ape/build-tools"
mkdir -p "$TOOLS_DIR"
for arch in x86_64 aarch64; do
    real_cc="$SDK/vendor/cosmocc/bin/${arch}-unknown-cosmo-cc"
    wrapper="$TOOLS_DIR/${arch}-openssl-cc"
    cat > "$wrapper" <<EOF
#!/bin/sh
case " \$* " in
  *crypto/o_str.c*) exec "$real_cc" "\$@" -U_GNU_SOURCE -D_POSIX_C_SOURCE=200809L ;;
  *) exec "$real_cc" "\$@" ;;
esac
EOF
    chmod +x "$wrapper"
done
export CC_x86_64_unknown_linux_musl="$TOOLS_DIR/x86_64-openssl-cc"
export CC_aarch64_unknown_linux_musl="$TOOLS_DIR/aarch64-openssl-cc"
# The modem DSP sidecar is a separate Cosmopolitan APE, for the same reason
# the DOSEMU2 companion is: its library is GPL-2.0-or-later while RetroWeb is
# MIT/Apache-2.0. Build it first so the RetroWeb APE can embed it.
echo "==> building the modem DSP sidecar APE"
(
    cd "$HERE/tools/modem-dsp"
    V90MODEM_DIR="${RETROWEB_V90MODEM_DIR:-$HERE/third_party/libv90modem}" \
        OUT="$HERE/third_party/modem-dsp-runtime/retroweb-modem-dsp.com" \
        bash ./build-ape.sh
)

echo "==> building retroweb.com with separate DOSEMU2 companion ($PROFILE, jobs=$CARGO_BUILD_JOBS)"
(
    cd "$SDK"
    cargo xtask build "$HERE" --bin retroweb --features ape,dosemu-doors "${EXTRA_ARGS[@]}"
)

OUT_APE="$HERE/target/ape/$PROFILE/retroweb.com"
if [ ! -f "$OUT_APE" ]; then
    echo "error: expected APE output not found at $OUT_APE" >&2
    exit 1
fi

chmod +x "$OUT_APE"
mkdir -p "$HERE/bin"
cp -f "$OUT_APE" "$HERE/bin/retroweb.com"
chmod +x "$HERE/bin/retroweb.com"
# The runtime and matching modified source are embedded as data. RetroWeb
# extracts the separate DOSEMU2 process lazily on first door launch.
echo "==> built fat APE with lazily extracted separate DOSEMU2 runtime:"
ls -lh "$OUT_APE" "$HERE/bin/retroweb.com"
