/* Optional RIPlib-based rendering / mouse-field integration test.
 * Build against an independently installed MIT-licensed RIPlib, e.g.:
 * cc -I$RIPLIB/include -I$RIPLIB/fonts -I$RIPLIB/icons \
 *    tests/bbs_rip_scene_riplib.c $RIPLIB_BUILD/libriplib.a -lm -o rip-check
 * ./rip-check assets/bbs-classic/main.rip
 * RIPlib is a test dependency, not linked into the RetroWeb release.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include "drawing.h"
#include "ripscrip.h"
static uint8_t framebuffer[640 * 400];
static uint16_t palette[256];
static char tx[512];
static int tx_len;
void palette_write_rgb565(uint8_t i, uint16_t c) { palette[i] = c; }
uint16_t palette_read_rgb565(uint8_t i) { return palette[i]; }
void riplib_host_tx(const char *buf, int n) {
    if (n > 0 && tx_len + n <= (int)sizeof(tx)) { memcpy(tx + tx_len, buf, n); tx_len += n; }
}
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    rip_state_t *state = calloc(1, sizeof(*state));
    comp_context_t context = { .target = framebuffer };
    if (!state) return 2;
    draw_init(framebuffer, 640, 640, 400);
    rip_init_first(state);
    FILE *f = fopen(argv[1], "rb"); if (!f) return 2;
    int ch; while ((ch = fgetc(f)) != EOF) rip_process(state, &context, (uint8_t)ch);
    fclose(f);
    if (state->num_mouse_regions != 9) { fprintf(stderr, "expected 9 mouse regions, got %u\n", state->num_mouse_regions); return 1; }
    const char *expected = "RPDFNCVIG";
    for (int i = 0; i < 9; ++i) {
        const rip_mouse_region_t *r = &state->mouse_regions[i];
        if (!r->active || r->text_len < 1 || r->text[0] != expected[i] || r->x0 >= r->x1 || r->y0 >= r->y1) return 1;
    }
    for (int i = 0; i < 9; ++i) {
        rip_mouse_region_t *r = &state->mouse_regions[i];
        tx_len = 0;
        rip_mouse_event_state(state, (r->x0 + r->x1)/2, (r->y0 + r->y1)/2, 1);
        rip_mouse_event_state(state, (r->x0 + r->x1)/2, (r->y0 + r->y1)/2, 0);
        if (tx_len < 2 || tx[0] != expected[i] || tx[tx_len-1] != '\r') {
            fprintf(stderr, "button %d sent unexpected command\n", i); return 1;
        }
    }
    puts("PASS: RIP scene parsed, 9 active regions, all nine buttons send their command and carriage return");
    return 0;
}
