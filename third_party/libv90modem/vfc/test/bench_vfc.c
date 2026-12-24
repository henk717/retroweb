/* v90d/vfc: the answerer's CPU in data mode, for the box (ARMv5).
 *
 *   bench_vfc -r FILE [BPS]
 *                       (host) a whole call of vfc_ans against sim/vfccall
 *                       over sim/v32line (echo 20 dB down, -50 dBm0 noise,
 *                       mu-law; with BPS the caller at that rate, the line
 *                       linear and -65 dBm0, clean enough for 28800);
 *                       writes what the answerer received, int16 LE, from
 *                       the 800 Hz's start to 4 s into data mode
 *   bench_vfc -p FILE   the answerer alone on FILE (open loop: it is
 *                       deterministic, so it does what it did in the call);
 *                       bench_vfc_mark() 1 s and 3 s into data mode, so
 *                       tools/armcount.sh -m counts 2 s of it; prints a
 *                       hash of what it sent and decoded, the same on
 *                       every target
 *
 * make -C vfc cost: the count under qemu, as instructions a second
 * (COST_BPS=28800: at that rate). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include "vfc_ans.h"
#include "v32line.h"
#include "vfccall.h"

#define FS 8000

volatile int bench_vfc_marked;
void bench_vfc_mark(int i);
void bench_vfc_mark(int i) { bench_vfc_marked += i + 1; }
/* called through this, so that it is never inlined: armcount needs its entry */
static void (*volatile mark)(int) = bench_vfc_mark;

typedef struct { uint32_t s; } src_t;
static int src_bit(void *u) { src_t *g = u; g->s = g->s * 1103515245u + 12345u; return (int)(g->s >> 30 & 1u); }
typedef struct { src_t g; uint32_t hash, n; } io_t;
static int io_get(void *u) { return src_bit(&((io_t *)u)->g); }
static void io_put(void *u, int bit) { io_t *o = u; o->hash = (o->hash ^ (uint32_t)bit) * 16777619u; o->n++; }

static double caller_tick(void *u, double rxd)
{
    long q = lrint(rxd);
    return vfccall_tick(u, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
}

static int record(const char *path, int bps)
{
    static vfccall_t c;
    static vfc_ans_t v;
    static v32line_t line;
    static io_t io, cio;
    v32line_cfg cfg;
    ansam_t ans;
    FILE *f = fopen(path, "wb");
    int16_t a_tx = 0;
    int32_t n, end = 30 * FS, data_n = -1;
    int started = 0;
    if (!f) { perror(path); return 1; }
    io.g.s = 0x5EED1u; cio.g.s = 0xCA11u;
    vfccall_init(&c, io_get, io_put, &cio);
    if (bps) {
        if (!vfc_rate_of_bps(bps)) { fprintf(stderr, "bench_vfc: no rate %d\n", bps); fclose(f); return 2; }
        vfccall_rate(&c, vfc_rate_of_bps(bps));
    }
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    memset(&cfg, 0, sizeof cfg);
    cfg.loss_db = 6; cfg.delay = 120; cfg.mulaw = !bps;
    cfg.near_db = 20; cfg.c_near_db = 300; cfg.far_db = cfg.c_far_db = 300;
    cfg.noise_a_dbm0 = cfg.noise_c_dbm0 = bps ? -65 : -50; cfg.seed = 5;
    v32line_init(&line, &cfg);
    ansam_init(&ans, FS, 4000, 1);
    for (n = 0; n < end; n++) {
        int16_t a_rx = v32line_tick(&line, a_tx, caller_tick, &c);
        if (!started) {
            ansam_run(&ans, &a_tx, 1);
            if (vfc_ans_watch(&v, a_rx)) { vfc_ans_start(&v, &ans); started = 1; }
            continue;
        }
        {
            uint8_t b[2] = { (uint8_t)((uint16_t)a_rx & 0xFFu), (uint8_t)((uint16_t)a_rx >> 8) };
            if (fwrite(b, 1, 2, f) != 2) { perror(path); fclose(f); return 1; }
        }
        a_tx = vfc_ans_tick(&v, a_rx);
        if (data_n < 0 && vfc_ans_data(&v)) { data_n = n; end = n + 4 * FS; }
        if (v.state == VFCA_FAILED) break;
    }
    fclose(f);
    printf("recorded %ld samples; state %d err %d, data at %.2f s, %u bit/s\n", (long)n, v.state, v.err, data_n / (double)FS,
           (unsigned)v.rate->bps);
    return v.state == VFCA_DATA ? 0 : 1;
}

static int play(const char *path)
{
    static vfc_ans_t v;
    static io_t io;
    ansam_t ans;
    FILE *f = fopen(path, "rb");
    int16_t *x;
    long n, len = 0, cap = 40 * FS, data_n = -1;
    uint32_t txh = 2166136261u;
    if (!f) { perror(path); return 1; }
    x = malloc((size_t)cap * sizeof *x);
    if (!x) { fclose(f); return 1; }
    for (;;) {
        uint8_t b[2];
        if (fread(b, 1, 2, f) != 2) break;
        if (len == cap) break;
        x[len++] = (int16_t)(uint16_t)(b[0] | b[1] << 8);
    }
    fclose(f);
    io.g.s = 0x5EED1u; io.hash = 2166136261u;
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    ansam_init(&ans, FS, 4000, 1);
    vfc_ans_start(&v, &ans);
    for (n = 0; n < len; n++) {
        int16_t y = vfc_ans_tick(&v, x[n]);
        txh = (txh ^ (uint16_t)y) * 16777619u;
        if (data_n < 0 && vfc_ans_data(&v)) data_n = n;
        if (data_n >= 0 && (n == data_n + FS || n == data_n + 3 * FS)) mark(n == data_n + FS ? 0 : 1);
    }
    free(x);
    printf("state %d err %d, data at sample %ld; %lu bits decoded, hash %08lx; sent hash %08lx; %u shell errors\n",
           v.state, v.err, data_n, (unsigned long)io.n, (unsigned long)io.hash, (unsigned long)txh, (unsigned)v.rx.shell_bad);
    /* the same two, in the form tools/bench-hashes.sh reads */
    printf("tx hash %08lx\nrx hash %08lx\n", (unsigned long)txh, (unsigned long)io.hash);
    return v.state == VFCA_DATA && len >= data_n + 3 * FS ? 0 : 1;
}

int main(int argc, char **argv)
{
    if ((argc == 3 || argc == 4) && !strcmp(argv[1], "-r")) return record(argv[2], argc == 4 ? atoi(argv[3]) : 0);
    if (argc == 3 && !strcmp(argv[1], "-p")) return play(argv[2]);
    fprintf(stderr, "usage: bench_vfc -r FILE [BPS] | -p FILE\n");
    return 2;
}
