# Building RetroWeb APE

Extract the source ZIP, open a shell in the extracted directory, and run:

```sh
CARGO_BUILD_JOBS=1 ./build-ape.sh --release
```

The result is `bin/retroweb.com`. Without `--release`, the script makes a
debug build at the same location. If an extractor does not preserve executable
permissions, run `chmod +x build-ape.sh` or `bash build-ape.sh --release`.
The APE build discards inherited compiler/linker flags and cross-toolchain
overrides (including Conda's) before initializing the SDK. It preserves
`PATH`, the SDK location, and `CARGO_BUILD_JOBS`; it does not change your
interactive shell or Conda environment. Cosmopolitan supplies its own flags.

The build host needs a Linux shell with `git`, a C compiler, `curl`, `unzip`,
`patch`, `tar`, `xz`, `cmake`, `make`, `perl` and binutils (`ar`, `ranlib`).
For example, Debian/Ubuntu users can install these with:

```sh
sudo apt-get install git build-essential curl unzip patch xz-utils cmake perl
```

Internet access is needed for the first build to download Rust, the pinned
rust-ape SDK, Cosmopolitan and Rust dependencies. If Rust is not installed,
the script installs rustup under `~/.cache` without changing shell profiles.
The build may take several minutes and several gigabytes of cache/disk space.
Use `CARGO_BUILD_JOBS=1`: the legacy OpenSSL build may corrupt its archive when built in parallel.

The SDK is pinned to rust-ape commit
`0e2d0a89f4c089c7f21377a9c7ce51a6e82c2791` (Rust nightly 2026-07-28,
Cosmopolitan 4.0.2). The script creates its own versioned SDK cache. If you
set `RUST_APE_HOME`, it must point to a checkout at that revision, in a path
without spaces. If the extracted source path contains spaces, the script builds
from a temporary copy in a space-free path and returns the output to `bin/`.
The Rust lockfile is included. Downloads and differences in build environments can
still affect bit-for-bit output; this is not a promise of identical hashes.

Every `.com` file is a build product here, and the archive ships none of them.
`third_party/dosemu-runtime/` carries the modified DOSEMU2 source ZIP and the
configuration the door needs; the build produces the companion APE from it when a
doors feature asks for one, embeds it as data, and RetroWeb extracts and launches
it as a separate process. Component terms are in `third_party/dosemu-runtime/`.

### What the build regenerates, and from what

| Generated file | Producer | Reproducibility observed |
| --- | --- | --- |
| `third_party/modem-dsp-runtime/retroweb-modem-dsp.com` | `tools/modem-dsp/build-ape.sh` | bit-identical (`a74d9200b86d…`) |
| `third_party/dosemu-runtime/dosemu2.com` | `tools/dosemu/build-ape.sh` | same 2,805,760 B; hash follows the build |
| `third_party/dosemu-runtime/commands/dosemu/EXITEMU.COM` | the same DOSEMU2 build | bit-identical (`1807aee12427…`) |
| `assets/retroweb-action/ACTION.COM` | `assets/retroweb-action/build.sh` | same 9,667 B; hash follows gcc/binutils |
| `tests/fixtures/MODETEST.COM` | `nasm -f bin tests/fixtures/dos_openmode.asm` | bit-identical (`d09e9bd95649…`) |

`build.rs` drives the first three through `ensure_companion()` and
`ensure_arcade_asset()`. The arcade door is rebuilt only when a doors feature is
enabled, because that is the only configuration in which `src/bbs.rs` reaches it
with `include_bytes!`. The APE smoke harness assembles its own DOS fixture. A
file that is already present is never overwritten, so a binary you built by hand
stays put, and `RETROWEB_NO_RUNTIME_REBUILD=1` turns the hooks off entirely.

Hash drift between hosts is expected and is not a fidelity problem: a compiled
binary embeds the toolchain that made it, as noted above. `EXITEMU.COM` and
`MODETEST.COM` come out byte-for-byte the same because they are hand-written
assembly; `dosemu2.com` and `ACTION.COM` vary with the compiler and binutils on
the host (for instance the same `build.sh` produced `d5843de8…` on gcc 14.2 /
binutils 2.44 and `62e3a89c…` on gcc 13.3 / binutils 2.42, both 9,667 bytes).

The DOSEMU2 and arcade hooks need, on a Debian/Ubuntu host:

```bash
sudo apt-get install -y autoconf automake bison flex gawk nasm patch unzip tar pkg-config
```

`configure` aborts without `gawk` ("Install gawk and retry"), and the recorded
recipe drives `parser.y` through bison and flex. Expect about a minute for the
companion. Two limits: it is **x86-64 only**, like the binary it replaces, and
`PORT-EXPERIMENT.md` inside the source archive calls the port unfinished research;
a freshly built companion also needs its DOSEMU2 data paths installed before it
runs (`ERROR: dosemu2 commands not found at /usr/local/share/dosemu/...`
otherwise). `tools/dosemu/build-ape.sh --status` prints what you are holding, and
a rebuild records `REBUILT-BY-THIS-HOST.txt` beside it, which is gitignored.

### ARM64 startup on Raspberry Pi

The pinned Cosmopolitan 4.0.2 runtime has an AArch64 `sigsetjmp` bug: it
stores the callee-saved `x19` register at byte 192 of the jump buffer, where
`__sigsetjmp_tail` writes the signal mask. OpenSSL probes optional ARM crypto
instructions during process startup. On CPUs lacking PMULL (including Raspberry
Pi 3/4), the resulting SIGILL and `siglongjmp` corrupt `x19`, causing a
segmentation fault even for `--version`.

RetroWeb links a corrected `sigsetjmp` implementation from
`src/ape_aarch64_sigsetjmp.S` only for the ARM64 rust-ape target. This retains
Cosmopolitan's existing signal-mask and jump logic and keeps native and x86-64
builds unchanged. Remove the override when upgrading to a Cosmopolitan release
with the corrected jump-buffer layout.

To test the fix on an ARM64 Linux device, build the release, copy
`bin/retroweb.com` to that device, and run:

```sh
./retroweb.com --version
./retroweb.com --help
```

The focused register/signal-mask regression can also be cross-compiled with
this same SDK, then copied to and executed on the ARM64 device:

```sh
SDK="${RUST_APE_HOME:-$HOME/.cache/retroweb-rust-ape-0e2d0a89f4c0}"
"$SDK/vendor/cosmocc/bin/aarch64-unknown-cosmo-cc" -O2 \
    tests/ape_arm64_sigsetjmp.c src/ape_aarch64_sigsetjmp.S \
    -o /tmp/ape_arm64_sigsetjmp.com
```

On an ARM64 device it must return zero and print `PASS`. Omitting the assembly
file reproduces the bad register restoration in the pinned runtime.

### Compile-checking the APE code paths

A default-features check never compiles `#[cfg(feature = "ape")]`, so it proves
nothing about the APE build. Run both, and note that `CC` and `RUST_APE_HOME` are
required - `build.rs` asks the `cc` crate for a compiler before the SSL40 step,
and that step needs the cosmocc binutils:

```bash
cargo check --release --all-targets
RUST_APE_HOME="$HOME/.cache/retroweb-rust-ape-<commit>" CC=/usr/bin/gcc \
  cargo check --release --all-targets --features ape
```

`cargo test --features ape` does not link on Linux by design: the APE code
references Win32 entry points such as `LoadLibraryA` that only the cosmocc link
supplies, so APE artifacts come from `./build-ape.sh`. Building the APE through
`build-ape.sh` is the supported route, because it also exports `RUST_APE_HOME` to
the path the SSL40 step expects.

### Optional Browservice ad blocking

Put the files of a **trusted, unpacked** Chromium-compatible ad-blocking
extension directly in the configured data directory's `adblock/` folder
(default `data/adblock/`). For example:

```text
data/adblock/
  manifest.json
  rules/
  ...
```

Use a Manifest V3 blocker compatible with your installed runtime (for example
uBlock Origin Lite, configured to block without a toolbar interaction). A
Manifest V2 extension only works on runtimes that still support it. Do not put
a ZIP, CRX file, or extension ID in the directory. RetroWeb does not download
extensions or request access to the browser store. The empty or missing
directory means ad blocking is off. Remove its contents to disable the feature.

The extension is installed into the same isolated profile used for every
Browservice viewport, not into your personal desktop browser. Native Edge
WebView2 on Windows uses the runtime's extension API (requires a recent
runtime with `ICoreWebView2Profile7`); Chromium's new headless mode uses
`--load-extension` and verifies the enabled extension before serving pages.
Recent branded Edge and Chrome desktop releases ignore that switch: use
WebView2 on Windows or Chromium / Chrome for Testing for the CLI backend.
If a candidate cannot enable the extension, RetroWeb tries another backend
rather than silently serving an unblocked Browservice viewport. If all fail,
the usual runtime-unavailable handling applies (including raw-live fallback
where the configured pipeline allows it). Check the server logs for details.
Ad blocking affects Browservice, not the raw, historical or other HTTP routes.

Restart RetroWeb to apply extension changes immediately, or wait until the
Browservice backend is stopped by its idle timer. Browser profiles remain
ephemeral, so extension settings and cookies reset with each backend restart.
Install a blocker that works with its packaged default settings; extension
toolbar popups and interactive configuration are not exposed by RetroWeb.
The extension runs with its requested host permissions in the backend, so
only install extensions you trust.

Test network-request blocking and a cosmetic rule against a local fixture:

```sh
python3 tests/browservice_adblock_smoke.py /path/to/retroweb.com /path/to/chromium
```

On Windows, omit the second argument to exercise the automatically selected
WebView2 backend instead.

### Viewport compatibility smoke tests

The served client can be exercised against IE5-like missing JavaScript APIs and
modern APIs using Node.js and Python 3:

```sh
python3 tests/browservice_ie5_shell_smoke.py /path/to/retroweb.com
```

For an optional ECMAScript 3 parse check, provide `acorn` on `NODE_PATH` and set
`BV_ES3_CHECK=1`. To additionally test the real headless rendering backend with
a local fixture and an installed Chromium binary:

```sh
python3 tests/browservice_backend_smoke.py /path/to/retroweb.com /path/to/chromium
```

An optional browser-level test exercises the served Windows 98 shell and a
local Chromium backend together. Install Playwright for Node, make it available
on `NODE_PATH`, and run:

```sh
python3 tests/browservice_win98_integration.py /path/to/retroweb.com /path/to/chromium
```

None of these tests substitutes for actual Internet Explorer 5 on Windows 98.

For JScript versions lacking `encodeURIComponent`, copy/cut use a synchronous
HTTP action so the clipboard write occurs in the keydown event, rather than an
asynchronous callback. This can block the old browser while the server or
network is slow. If earlier input is still in flight, the user is asked to retry
so that copy does not overtake a pending mouse selection. On cut, the clipboard
write is attempted before sending the destructive cut action. Actual IE5 and
Windows 2000 verification is still required.

For Windows 98 IE 5.0/5.01 user agents, the viewport uses a separate
ES3 client with named global callbacks and stable image handlers; it avoids
repeatedly creating closures. The standard Windows 2000 and newer-browser
client remains unchanged. The legacy client attempts popups directly and uses
the existing blocked-popup bar if they fail. User-agent detection is not proof
of the actual scripting engine version. The local diagnostics do not establish
causation; real vintage-browser verification is still required.

On the Windows 98-specific client, copy uses a focused selected textarea and
`document.execCommand("Copy")` during the shortcut event instead of
`clipboardData.setData`: some Windows 98 IE 5 installations expose the latter
but silently do nothing. The copy command must report success before a cut is
sent; that return value is not independent proof of the clipboard contents.
Local browser tests simulate the clipboard command, so real IE verification is
still needed; clipboard permission and security-zone settings can differ.

### Browservice lifecycle tests

With a native debug build and Chromium installed, the lifecycle test uses short
**debug-only** timeouts and checks target cleanup, independent clients, busy
pages, browser restart and cookie isolation:

```sh
python3 tests/browservice_lifecycle.py target/debug/retroweb /path/to/chromium
python3 tests/browservice_download_idle.py target/debug/retroweb /path/to/chromium
```

Set `BV_LIFECYCLE_REAL=1` for the full real-time 30-second / 10-minute test.
The release executable ignores the debug-only timeout overrides. The PPP PTY
harness's `brow-slow` mode also checks that actual guest acknowledgements keep
a slowly transferring image's backend target alive. These Linux Chromium tests
are not a substitute for testing the Windows WebView2 host.

### Navigator resource regression

`python3 tests/portal_resource_smoke.py PATH_TO_RETROWEB` exercises the real
Navigator iframe using offline ProtoWeb and Wayback fixtures. Set `NODE_PATH`
to a Playwright installation and `CHROME` to a Chromium executable. It checks
HTML bases, images, scripts, CSS imports and backgrounds, redirects, cached
responses, attachments and year-port routing, while also checking that normal
forward-proxy responses remain unchanged. Navigator rewriting handles common
HTML and CSS references; arbitrary URLs constructed by scripts and pages that
refuse uncompressed responses cannot always be rewritten safely.

### AOL portal and mail

`python3 tests/aol_archive_smoke.py PATH_TO_RETROWEB` checks both UA-selected
AOL layouts, archived local graphics, RSS/weather, search, signup, login and
mail in the forward proxy and Navigator. Pass `--ape` for the portable build.
The emulated pages are reproductions of the era layout; the node supplies the content.md`.
