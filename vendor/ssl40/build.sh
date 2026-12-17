#!/usr/bin/env bash
set -euo pipefail
out="$1"; cc="$2"; prefix="$3"; root="$(pwd)"; src="$out/oldssl"
mkdir -p "$src"
if [ ! -f "$out/librw40ssl.a" ]; then
  tar -xzf "$root/vendor/ssl40/openssl-1.0.2u.tar.gz" -C "$src" --strip-components=1
  (cd "$src"; CC="$cc" ./Configure linux-generic64 no-shared no-asm no-dso no-engine no-threads enable-weak-ssl-ciphers enable-ssl3 enable-ssl3-method >"$out/configure.log" 2>&1
    make links >>"$out/configure.log" 2>&1
    ln -sf ../../crypto/engine/engine.h include/openssl/engine.h
    make -j"${NUM_JOBS:-2}" build_libs AR="${prefix}ar r" RANLIB="${prefix}ranlib" >"$out/make.log" 2>&1 || { tail -60 "$out/make.log"; exit 1; }
  )
  "${prefix}nm" -g --defined-only "$src/libssl.a" "$src/libcrypto.a" | awk 'NF>=3 && $(NF-1) ~ /^[A-Za-z]$/ && $NF ~ /^[A-Za-z_][A-Za-z_0-9]*$/ {print $NF}' | sort -u | awk '{print $1, "rw40priv_"$1}' >"$out/symbols.map"
  "${prefix}objcopy" --redefine-syms="$out/symbols.map" "$src/libssl.a" "$out/librw40ssl.a"
  "${prefix}objcopy" --redefine-syms="$out/symbols.map" "$src/libcrypto.a" "$out/librw40crypto.a"
  "${prefix}ranlib" "$out/librw40ssl.a"; "${prefix}ranlib" "$out/librw40crypto.a"
fi
"$cc" -I"$src/include" -c "$root/vendor/ssl40/shim.c" -o "$out/shim.o"
"${prefix}objcopy" --redefine-syms="$out/symbols.map" "$out/shim.o"
"${prefix}ar" rcs "$out/librw40shim.a" "$out/shim.o"
"${prefix}ranlib" "$out/librw40shim.a"
