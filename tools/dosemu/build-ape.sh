#!/usr/bin/env bash
# Rebuild the DOSEMU2 companion APE from the modified source archive that ships
# beside it, so `third_party/dosemu-runtime/dosemu2.com` can be produced instead
# of only committed. build.rs calls this automatically when the companion is
# missing; you can also run it yourself:
#
#   bash tools/dosemu/build-ape.sh              # build only if absent/stale
#   bash tools/dosemu/build-ape.sh --force      # rebuild regardless
#   bash tools/dosemu/build-ape.sh --preflight  # just report what this host can do
#   bash tools/dosemu/build-ape.sh --status     # what is present now, and why
#
# HONEST SCOPE. PORT-EXPERIMENT.md, which is inside the source archive, describes
# this port as "unfinished research, not a usable RetroWeb release" and calls the
# command below "the recorded configuration, not a verified clean-build recipe".
# It is x86-64 only: the committed companion contains the string "this ape binary
# only supports x86_64". So a rebuilt companion is NOT a drop-in equivalent of the
# reviewed one, and it will not run on arm64. That is why the reviewed binary stays
# committed and this script only fills a gap rather than replacing what exists.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
rt="$here/third_party/dosemu-runtime"
src_zip="$rt/DOSEMU2-MODIFIED-SOURCE.zip"
RUNENV=(env -u CC -u CXX -u AR -u RANLIB -u LD -u NM -u STRIP -u OBJCOPY -u AS -u CPP
          -u CFLAGS -u CXXFLAGS -u LDFLAGS -u CPPFLAGS -u CHOST -u BUILD -u HOST
          -u CONDA_PREFIX -u CONDA_DEFAULT_ENV -u CONDA_PYTHON_EXE -u PREFIX -u ARCHES)
# OUT is deliberately NOT unset: that is how build.rs tells us where to write.

out="${OUT:-$rt/dosemu2.com}"
rt_out="$(dirname "$out")"
exitemu_out="$rt_out/commands/dosemu/EXITEMU.COM"
stamp="$rt_out/.dosemu-companion-stamp"

dos_rev="7e7f3da9596ce8035274843f61dc6c71e9733d3a"
cosmo_ver="${RETROWEB_COSMO_VERSION:-4.0.2}"
sdk="${RUST_APE_HOME:-$HOME/.cache/retroweb-rust-ape-0e2d0a89f4c0}"
work="${RETROWEB_DOS_BUILD_DIR:-$here/target/dosemu-build}"
jobs="${RETROWEB_DOS_JOBS:-2}"

force=0; preflight=0; status=0
for a in "$@"; do case "$a" in
  --force) force=1 ;; --preflight|--check) preflight=1 ;; --status) status=1 ;;
  *) echo "dosemu-companion: unknown flag '$a'" >&2; exit 2 ;;
esac; done

die()  { printf 'dosemu-companion: %s\n' "$*" >&2; exit 1; }
note() { printf '==> %s\n' "$*"; }

[ -f "$src_zip" ] || die "source archive not found at $src_zip"
sum="$(sha256sum "$src_zip" | cut -d' ' -f1)"

if [ "$status" = 1 ]; then
  printf 'companion : %s\n' "$([ -f "$out" ] && echo present || echo MISSING)"
  printf 'stamp     : %s\n' "$([ -f "$stamp" ] && cat "$stamp" || echo '(none - committed binary, provenance unrecorded)')"
  printf 'source    : %s (sha256 %s...)\n' "$src_zip" "${sum:0:16}"
  printf 'port      : DOSEMU2 %s, cosmopolitan %s, x86-64 only\n' "${dos_rev:0:12}" "$cosmo_ver"
  exit 0
fi

# ---------------------------------------------------------------- preflight
missing=()
for c in autoconf automake aclocal bison flex gawk make patch unzip sha256sum tar objcopy; do
  command -v "$c" >/dev/null 2>&1 || missing+=("$c")
done
if [ ${#missing[@]} -ne 0 ]; then
  die "host build tools missing: ${missing[*]}
       The recorded recipe needs them (configure.ac drives parser.y through bison
       and flex, and dosemu2 assembles x86 sources). Install them, or keep the
       committed $out and do not delete it."
fi

cosmo_cc="$sdk/vendor/cosmocc/bin/x86_64-unknown-cosmo-cc"
cosmo_objcopy="$sdk/vendor/cosmocc/bin/x86_64-unknown-cosmo-objcopy"
[ -x "$cosmo_cc" ] || die "cosmocc $cosmo_ver not found at $cosmo_cc
       Run ./build-ape.sh once so it can fetch the pinned rust-ape SDK, or set
       RUST_APE_HOME to an existing checkout."
[ -x "$cosmo_objcopy" ] || cosmo_objcopy="$(command -v objcopy)"

# The decisive test: does cosmocc actually compile and link here? Probing with
# `env -i ... -E /dev/null` is unreliable - on the WSL2 host it returns 1 even when
# real compiles succeed, so it reports a blocker that is not there. Compile and link
# a real translation unit the same way the build will invoke it.
probe="$(mktemp -d)"
printf 'int main(void){return 0;}\n' > "$probe/t.c"
if ! "$cosmo_cc" -c "$probe/t.c" -o "$probe/t.o" >"$probe/c.log" 2>&1; then
  head -3 "$probe/c.log" >&2
  die "cosmocc cannot compile on this host, so no companion can be produced here.
       If the message above mentions WSL or /proc/1/stat, that is the host-side
       binfmt/interop problem described in BUILDING.md; fix it there or restore the
       committed binary from version control."
fi
if ! "$cosmo_cc" "$probe/t.c" -o "$probe/t.bin" >"$probe/l.log" 2>&1; then
  head -3 "$probe/l.log" >&2
  die "cosmocc compiles but cannot link an APE on this host; refusing to emit a half-built companion."
fi
rm -rf "$probe"

if [ "$preflight" = 1 ]; then
  note "preflight passed: cosmocc $cosmo_ver runs, source archive is $sum"
  exit 0
fi

# ------------------------------------------------- never overwrite silently
if [ -f "$out" ] && [ "$force" != 1 ]; then
  if [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$sum" ]; then
    note "companion is present and matches this source archive; nothing to do"
    exit 0
  fi
  note "companion already present with no recorded provenance; leaving it alone"
  note "  (it is the reviewed binary; use --force to replace it with a rebuild)"
  exit 0
fi

# ------------------------------------------------------------------- build
# OpenSSL-style build systems and dosemu's generated makefiles both dislike
# spaces in paths, so keep the work tree under a plain directory.
case "$work" in *[[:space:]]*) work="/var/tmp/retroweb-dosemu-$(id -u)"; esac
build="$work/${sum:0:16}"
note "building DOSEMU2 ${dos_rev:0:12} with cosmocc $cosmo_ver in $build"
rm -rf "$build"; mkdir -p "$build"
unzip -q "$src_zip" -d "$build"
src="$build/dosemu2-source"
[ -d "$src" ] || die "archive did not contain a dosemu2-source directory"
cd "$src"

patch="$(ls retroweb-dosemu.patch dosemu2-port.patch 2>/dev/null | head -1 || true)"
if [ -n "$patch" ]; then
  # The archive is the *modified* tree, so the patch is normally already applied;
  # --forward makes that a no-op instead of a failure.
  if patch -p1 --forward --dry-run -s -i "$patch" >/dev/null 2>&1; then
    note "applying $patch"
    patch -p1 --forward -s -i "$patch"
  else
    note "port changes already present in the archive; not re-applying $patch"
  fi
else
  note "no separate port patch file in the archive; using the source as shipped"
fi
[ -f src/base/lib/timer/evtimer_cosmo.c ] || die "evtimer_cosmo.c is missing; the archive is incomplete"

if [ ! -x configure ]; then
  note "regenerating configure (autogen.sh)"
  "${RUNENV[@]}" sh -c "(./autogen.sh || autoreconf -fiv)" >/dev/null
fi

note "configuring (the recorded interpreter configuration)"
"${RUNENV[@]}" ./configure \
  --disable-fdpp --disable-dj64 --disable-searpc \
  --disable-dlplugins --disable-solib --disable-mcontext --disable-lto \
  --disable-cpuemu-jit \
  --enable-plugins=dosdrv,doscmd,periph,msdos,charsets \
  CC="$cosmo_cc"

note "making (-j$jobs)"
"${RUNENV[@]}" make -j"$jobs"

bin="$(find . -path '*/bin/dosemu2.bin' -type f | head -1)"
[ -n "$bin" ] || die "the build produced no bin/dosemu2.bin; the recorded recipe did not work on this host"

tmp="$build/dosemu2.com.new"
note "packaging $bin -> APE"
"$cosmo_objcopy" -O binary "$bin" "$tmp"
[ -s "$tmp" ] || die "objcopy produced an empty companion"
chmod 755 "$tmp"

# ------------------------------------------------------- stage and swap in
mkdir -p "$(dirname "$out")" "$(dirname "$exitemu_out")"
if [ -f "$out" ]; then cp -p "$out" "$out.replaced-$(date +%Y%m%dT%H%M%SZ)"; fi
mv -f "$tmp" "$out"
note "installed $out ($(wc -c < "$out") bytes)"

# The doscmd plugin builds generic.com from generic.s and then makes every builtin
# name - including exitemu.com - a SYMLINK to it (src/plugin/doscmd/Makefile:16-29),
# in LOWERCASE. The bundle stores the DOS-convention uppercase name. So match the
# case make used and do not require a regular file; copy with -L to derefer the link.
gen_emi="$(find . \( -iname 'exitemu.com' -o -iname 'generic.com' \) 2>/dev/null | head -1)"
if [ -z "$gen_emi" ]; then
  gen_emi="$(find . -iname 'exitemu.com' -o -iname 'generic.com' 2>/dev/null | head -1)"
fi
if [ -n "$gen_emi" ]; then
  if [ -f "$exitemu_out" ]; then cp -p "$exitemu_out" "$exitemu_out.replaced-$(date +%Y%m%dT%H%M%SZ)"; fi
  cp -fL "$gen_emi" "$exitemu_out"
  note "installed $exitemu_out from the same build"
else
  note "this build emitted no exitemu.com/generic.com; kept the existing one"
fi

printf '%s\n' "$sum" > "$stamp"
cat > "$rt_out/REBUILT-BY-THIS-HOST.txt" <<EOF
third_party/dosemu-runtime/dosemu2.com was REBUILT locally by tools/dosemu/build-ape.sh.

  date            $(date -u +%Y-%m-%dT%H:%M:%SZ)
  host            $(uname -srm)
  DOSEMU2 source  $dos_rev (from DOSEMU2-MODIFIED-SOURCE.zip, sha256 $sum)
  cosmopolitan    $cosmo_ver
  architectures   x86-64 only

PORT-EXPERIMENT.md in the source archive calls this port "unfinished research"
and the command set "not a verified clean-build recipe". This binary has NOT been
through the review that the committed companion received, and it will not run on
arm64. Delete this file and restore the committed binary to go back.
EOF
note "wrote provenance to $rt_out/REBUILT-BY-THIS-HOST.txt"
note "done. Build retroweb.com with ./build-ape.sh --release"
