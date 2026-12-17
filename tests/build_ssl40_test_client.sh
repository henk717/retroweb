#!/usr/bin/env bash
# Build an independent historical client with an IE-like SSLv2-compatible
# SSLv3 ClientHello. TEST ONLY; never use the binary for real browsing.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: bash tests/build_ssl40_test_client.sh /path/to/empty-directory}"
mkdir -p "$out"
tar -xzf "$root/vendor/ssl40/openssl-1.0.2u.tar.gz" -C "$out" --strip-components=1
cd "$out"
python3 - <<'PY'
p='ssl/s23_clnt.c'
s=open(p).read()
needle='    buf = (unsigned char *)s->init_buf->data;\n    if (s->state == SSL23_ST_CW_CLNT_HELLO_A)'
assert needle in s
s=s.replace(needle,'    /* TEST ONLY: force IE-style SSLv2-compatible ClientHello. */\n    ssl2_compat = 1;\n'+needle,1)
open(p,'w').write(s)
PY
./config enable-weak-ssl-ciphers enable-ssl3 enable-ssl3-method no-shared no-asm
make -j"${JOBS:-2}" build_libs build_apps
echo "Test client: $out/apps/openssl"
