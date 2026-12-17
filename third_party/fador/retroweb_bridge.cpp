// C ABI boundary. A dedicated RetroWeb child runs the guest so a fatal DOS
// emulator error or a hung game cannot terminate or block the BBS server.
#include <exception>
#include <cstdio>
extern int retroweb_fador_main(int argc, char **argv);
extern "C" int retroweb_fador_run(int argc, char **argv) {
    try { return retroweb_fador_main(argc, argv); }
    catch (const std::exception &e) { std::fprintf(stderr, "DOS emulator: %s\n", e.what()); return 1; }
    catch (...) { std::fprintf(stderr, "DOS emulator: unknown exception\n"); return 1; }
}
