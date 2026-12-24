#!/usr/bin/env bash
# build-ape.sh — Build the RetroWeb modem DSP sidecar as a fat Cosmopolitan
# APE (`retroweb-modem-dsp.com`) that runs unmodified on Linux, macOS and
# Windows across x86-64 and arm64.
#
# The sidecar is a separate program on purpose:
#
#   * RetroWeb is MIT/Apache-2.0 and libv90modem is GPL-2.0-or-later, so the
#     modem DSP must not be linked into the RetroWeb binary. Keeping it in a
#     separate executable keeps the licences apart and lets the DSP be
#     replaced without rebuilding RetroWeb.
#   * RetroWeb ships as a single Cosmopolitan APE, so the sidecar is built as
#     an APE too and runs on exactly the same platforms.
#
# The finished file is embedded in the RetroWeb APE and extracted on first
# use, the same way the DOSEMU2 companion runtime is.
#
#   ./build-ape.sh                        # -> ./retroweb-modem-dsp.com
#   V90MODEM_DIR=/path/to/libv90modem ./build-ape.sh
#
# The Cosmopolitan toolchain (cosmocc 4.0.2, the version the pinned rust-ape
# SDK uses) is expected in the SDK checkout. If RUST_APE_HOME is not set the
# pinned SDK is fetched into the cache.

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The modem DSP library is vendored so that a fresh checkout builds without
# fetching anything else. Point V90MODEM_DIR at another checkout to build
# against a different revision.
V90MODEM_DIR="${V90MODEM_DIR:-$HERE/../../third_party/libv90modem}"
OUT="${OUT:-$HERE/retroweb-modem-dsp.com}"
BUILD="${BUILD:-$HERE/build-ape}"

SDK_COMMIT="0e2d0a89f4c089c7f21377a9c7ce51a6e82c2791"
SDK_REPO="${RUST_APE_REPO:-https://github.com/starccy/rust-ape.git}"
SDK="${RUST_APE_HOME:-$HOME/.cache/retroweb-rust-ape-${SDK_COMMIT:0:12}}"
COSMOCC_VERSION="4.0.2"
COSMOCC_SHA256="85b8c37a406d862e656ad4ec14be9f6ce474c1b436b9615e91a55208aced3f44"

if [[ "$SDK" =~ [[:space:]] ]]; then
    SDK="/var/tmp/retroweb-rust-ape-$(id -u)-${SDK_COMMIT:0:12}"
fi

if [ ! -d "$V90MODEM_DIR" ]; then
    echo "error: libv90modem not found at $V90MODEM_DIR" >&2
    echo "       set V90MODEM_DIR to a libv90modem checkout" >&2
    exit 1
fi

for cmd in git curl unzip make tar; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required host command '$cmd' not found on PATH" >&2
        exit 1
    fi
done

# ---------------------------------------------------------------- the SDK
if [ ! -d "$SDK/.git" ]; then
    if [ -e "$SDK" ]; then
        echo "error: SDK path exists but is not a git checkout: $SDK" >&2
        exit 1
    fi
    echo "==> fetching pinned rust-ape SDK $SDK_COMMIT"
    mkdir -p "$(dirname "$SDK")"
    temp_sdk="${SDK}.install.$$"
    rm -rf "$temp_sdk"
    git init -q "$temp_sdk"
    git -C "$temp_sdk" remote add origin "$SDK_REPO"
    git -C "$temp_sdk" fetch -q --depth 1 origin "$SDK_COMMIT"
    git -C "$temp_sdk" checkout -q --detach FETCH_HEAD
    mv "$temp_sdk" "$SDK"
fi

COSMO="$SDK/vendor/cosmocc/bin"
if [ ! -x "$COSMO/apelink" ]; then
    echo "==> fetching cosmocc $COSMOCC_VERSION"
    mkdir -p "$SDK/vendor/cosmocc" "$SDK/cache"
    zip="$SDK/cache/cosmocc-${COSMOCC_VERSION}.zip"
    if [ ! -f "$zip" ]; then
        curl -fsSL --retry 3 \
            "https://cosmo.zip/pub/cosmocc/cosmocc-${COSMOCC_VERSION}.zip" \
            -o "$zip" || \
        curl -fsSL --retry 3 \
            "https://github.com/jart/cosmopolitan/releases/download/${COSMOCC_VERSION}/cosmocc-${COSMOCC_VERSION}.zip" \
            -o "$zip"
    fi
    got="$(sha256sum "$zip" | cut -d' ' -f1)"
    if [ "$got" != "$COSMOCC_SHA256" ]; then
        echo "error: cosmocc zip failed its SHA256 check" >&2
        echo "       expected $COSMOCC_SHA256" >&2
        echo "       got      $got" >&2
        exit 1
    fi
    unzip -q "$zip" -d "$SDK/vendor/cosmocc"
fi

# ------------------------------------------------------------ the sources
# The library's own build lists, so the APE build compiles exactly the same
# translation units as the upstream Makefile.
cd "$V90MODEM_DIR"
V42_SRC="v42/v42_hdlc.c v42/v42_detect.c v42/v42_comp.c v42/v44_comp.c v42/v42_lapm.c v42/v42.c v42/v42_mnp.c v42/mnp_frame.c v42/mnp.c v42/mnp5.c"
LIB_SRC="api/v90modem.c api/v90modem_diag.c api/v90m_spec.c"
for d in modem v90 v34 v32 v92 vfc; do
    for f in "$d"/*.c; do
        LIB_SRC="$LIB_SRC $f"
    done
done
for f in $V42_SRC; do
    LIB_SRC="$LIB_SRC $f"
done
INC="-Iinclude -Iapi -Imodem -Iv90 -Iv92 -Iv34 -Iv32 -Iv42 -Ivfc -Isim"

ARCHES="${ARCHES:-x86_64 aarch64}"
# libv90modem puns float*/int16_t* through its filter and G.711 paths.  At -O2 the
# Cosmopolitan toolchain exploits strict-aliasing assumptions there and the
# modem stops after V.8 done (phase 2 never starts; loopback ends at 3.6s while
# a glibc build of the same sources connects in 5.2s).  Aliasing rules must stay
# relaxed for the shipped APE.  APE_CFLAGS remains available for experiments.
APE_CFLAGS="${APE_CFLAGS:-}"

for arch in $ARCHES; do
    CC="$COSMO/${arch}-unknown-cosmo-cc"
    if [ ! -x "$CC" ]; then
        echo "error: the cosmocc compiler for $arch is missing at $CC" >&2
        exit 1
    fi
    objdir="$BUILD/$arch"
    mkdir -p "$objdir/lib"
    # The compile flags are part of the cache key.  Without this, editing a flag
    # (as with -fno-strict-aliasing below) leaves the previous objects in place and
    # the relink silently ships the old codegen: mtime alone cannot see that.
    DSPFLAGS="-std=c99 -O2 -fno-strict-aliasing -w -D_POSIX_C_SOURCE=200809L $APE_CFLAGS"
    stamp="$objdir/.flags"
    if [ "$(cat "$stamp" 2>/dev/null)" != "$DSPFLAGS" ]; then
        echo "==> compile flags changed for $arch, dropping cached objects"
        rm -f "$objdir"/lib/*.o
        printf '%s' "$DSPFLAGS" > "$stamp"
    fi
    echo "==> compiling the modem DSP for $arch"
    lib_objects=()
    for src in $LIB_SRC; do
        obj="$objdir/lib/$(echo "$src" | tr '/' '_').o"
        lib_objects+=("$obj")
        if [ ! -f "$obj" ] || [ "$V90MODEM_DIR/$src" -nt "$obj" ] || \
            [ -n "$(find include api modem v90 v34 v32 v92 v42 vfc -name '*.h' -newer "$obj" -print -quit)" ]; then
            sh "$CC" $DSPFLAGS $INC \
                -c "$V90MODEM_DIR/$src" -o "$obj"
        fi
    done
    echo "==> compiling the sidecar for $arch"
    sh "$CC" -std=c99 -O2 -fno-strict-aliasing -Wall -Wextra -D_POSIX_C_SOURCE=200809L $APE_CFLAGS \
        -I"$V90MODEM_DIR/include" \
        -c "$HERE/retroweb-modem-dsp.c" -o "$objdir/retroweb-modem-dsp.o"
    echo "==> linking the sidecar for $arch"
    sh "$CC" -o "$objdir/retroweb-modem-dsp.com" \
        "$objdir/retroweb-modem-dsp.o" "${lib_objects[@]}" -lm
done

# --------------------------------------------------------------- the APE
echo "==> linking the fat APE"
mkdir -p "$BUILD"
# apelink takes the ELF images, not the Cosmopolitan binaries, so the
# `.com.dbg` files the compiler leaves next to them are used here.
sh "$COSMO/apelink" \
    -l "$COSMO/ape-x86_64.elf" \
    -l "$COSMO/ape-aarch64.elf" \
    -M "$COSMO/ape-m1.c" \
    -o "$OUT" \
    "$BUILD/x86_64/retroweb-modem-dsp.com.dbg" \
    "$BUILD/aarch64/retroweb-modem-dsp.com.dbg"

if [ -x "$COSMO/pecheck" ]; then
    sh "$COSMO/pecheck" "$OUT" || true
fi

chmod +x "$OUT"
echo "==> built $OUT"
ls -lh "$OUT"

# ------------------------------------------------------- the source archive
# GPL-2.0-or-later requires the corresponding source to travel with the
# binary. Drop it next to the APE, the way the DOSEMU2 runtime carries its
# modified source alongside dosemu2.com.
SOURCE_OUT="$(dirname "$OUT")/retroweb-modem-dsp-source.tar.gz"
STAGE="$(mktemp -d)"
mkdir -p "$STAGE/retroweb-modem-dsp-source"
cp "$HERE/retroweb-modem-dsp.c" "$HERE/Makefile" "$HERE/build-ape.sh" \
    "$STAGE/retroweb-modem-dsp-source/"
cp -R "$V90MODEM_DIR" "$STAGE/retroweb-modem-dsp-source/libv90modem"
tar -czf "$SOURCE_OUT" -C "$STAGE" retroweb-modem-dsp-source
rm -rf "$STAGE"
echo "==> dropped the matching source archive $SOURCE_OUT"
