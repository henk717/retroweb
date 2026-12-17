# Fador integration — experimental preview

**Update:** The portable preview now links this source into RetroWeb and launches it in a private child process. See `docs/dos-doors.md` for current use and limitations. Entries below are historical research notes.

This source is based on Fador commit `1b1a11e5dd259cf7b45111645091a1152b3b69d4` (MIT), with portability edits made during RetroWeb's APE exploration. See the upstream and nested fzip/ymfm license files. It is not currently built or shipped in the standard RetroWeb executable. `CMakeLists.txt` and `retroweb_bridge.cpp` are exploratory and do not yet constitute a working integration.

On Linux, the Fador frontend was compiled with Cosmopolitan's x86-64 and ARM64 cross-compilers at `-O0`, and linked with previously built dual-architecture Fador core, fzip, and ymfm archives into an APE. An x86-64 Linux probe passed a diagnostic DOS program (virtual COM1, drop file, input/output, persistence) and reached The Pit 4.17's new-player prompts over virtual COM1. ARM64 execution and Windows were not tested. This APE is a standalone feasibility probe, not part of the RetroWeb executable. The Pit was a test-only user-provided fixture and must not be included in a release.

Remaining work includes reproducible dual-architecture core/library generation, C++/Rust linking and child-process dispatch, process management on APE Windows and Linux, lossless virtual UART flow control/drain, safe save recovery, and real-client and platform testing. The host emulator is not a security sandbox.

When the native experimental BBS bridge was pointed at this APE, a PTY test lost the first byte of the diagnostic banner (`Oxide` became `xide`) and failed. The location and cause of the loss are not yet determined. Do not treat this combination as production-ready.

Experimental `SerialBackends.cpp` change: queue early output for outbound TCP before connect, and clear it on disconnect rather than on connect. The combined PTY test passed twice with this change; causation and general reliability remain unproven. Other known UART buffering and output-drain limitations remain.

The preview also advances the emulated UART on normal guest exit and attempts a bounded 500 ms transmit-queue drain. These are best-effort, not a general guarantee of lossless serial or binary transfers. Linux PTY test results and outstanding Windows/ARM64/client limitations are recorded in `docs/dos-door-investigation.md`.
