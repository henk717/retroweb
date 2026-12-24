/* v90d/vfc: the caller's ID receiver (vfc_call's watch) under the answer
 * tone, issue #70. The answerer's ID (vfc_ans) under V.25's tone (plain,
 * the Courier's) or V.8's ANSam (15 Hz AM), straight into vfc_call: the
 * ID heard and our 800 Hz started at the onset + 11540, for
 *   - the third phase reversal anywhere from 1.225 s to 1.45 s after the
 *     onset (V.25: every 450 +- 25 ms; before #70 one after about 1.27 s
 *     could cost the ID), at several sample alignments of the ID against
 *     the tone (before #70 some alignments lost it whatever the reversals);
 *   - the ID 11 dB under the tone (the Courier's) and 6 dB (our answerer's
 *     ANSam in test_call), and 9 dB under a louder tone;
 *   - the tone off 2100 Hz by up to 4.5 Hz;
 *   - any tone phase, the third reversal past the watch.
 * Each reversal is caught once (vfc_call rev_n), and none without one. And
 * a tone without the ID is not V.FC's. */
#include "test.h"
#include "vfc_call.h"
#include "vfc_ans.h"
#include "ansam.h"

#define ONSET 4000                  /* the caller's samples of silence first */
#define REV1 3600                   /* the first two reversals, after the tone's start */
#define REV2 7200

static int get_one(void *u) { (void)u; return 1; }
static void put_none(void *u, int b) { (void)u; (void)b; }

typedef struct { int amp, plain; double foff; int delay, rev3, id; uint32_t ph; int v8; } id_case;
static int am_told;                 /* the last watch's tone: ANSam (vfc_call ansam) */

/* one watch: the tone from ONSET, the ID from delay samples into it; the
 * caller's state at the end (VFCC_800 once the ID is heard) */
static int run(const id_case *k, int *rev_n)
{
    static vfc_call_t c;
    static vfc_ans_t a;
    ansam_t s;
    int n;
    vfc_call_init(&c, 4096, get_one, put_none, NULL);
    c.v8_too = (uint8_t)k->v8;
    vfc_ans_init(&a, 4096, get_one, put_none, NULL);
    ansam_init(&s, 8000, (int16_t)k->amp, 0);
    if (k->plain) ansam_plain(&s);
    s.dcar = (uint32_t)((2100.0 + k->foff) / 8000.0 * 4294967296.0);
    s.cph = k->ph;
    for (n = 0; n < ONSET; n++) (void)vfc_call_tick(&c, 0);
    for (n = 0; n < 2 * 8000 && c.state == VFCC_WATCH; n++) {
        int16_t tone, id = 0;
        if (n == REV1 || n == REV2 || n == k->rev3) s.rev ^= 0x80000000u;
        ansam_run(&s, &tone, 1);
        if (k->id && n >= k->delay) id = vfc_ans_id(&a);
        (void)vfc_call_tick(&c, (int16_t)(tone + id));
    }
    *rev_n = c.rev_n;
    am_told = c.ansam;
    CHECK(c.onset >= ONSET - 1 && c.onset <= ONSET + 1);
    return c.state;
}

/* the third reversal from 1.225 s to 1.45 s in steps of step samples, at
 * the ID alignments given; the misses counted */
static void sweep(const char *name, int amp, int plain, double foff, const int *delays, int nd, int step)
{
    int i, r3, runs = 0, missed = 0, miscount = 0, amiss = 0;
    for (i = 0; i < nd; i++)
        for (r3 = 9800; r3 <= 11600; r3 += step) {
            id_case k = { amp, plain, foff, delays[i], r3, 1, 0, 0 };
            int rev_n, st = run(&k, &rev_n);
            /* the third is caught before our 800 Hz when it comes 9 samples
             * (the receiver's lag) or more before */
            int want = r3 + VFCC_ID_LAG < VFC_C_ONSET_TO_800 ? 3 : 2;
            runs++;
            if (st != VFCC_800) { missed++; if (missed <= 5) printf("  missed: delay %d, third reversal at %d\n", delays[i], r3); }
            if (rev_n != want && !(want == 2 && rev_n == 3)) miscount++;
            amiss += am_told != !plain;
        }
    printf("%s: %s, tone at %d, %+.1f Hz: %d runs, the ID missed %d, reversals miscounted %d, the tone told wrong %d\n",
           name, plain ? "ANS" : "ANSam", amp, foff, runs, missed, miscount, amiss);
    CHECK_EQ_I(missed, 0);
    CHECK_EQ_I(miscount, 0);
    CHECK_EQ_I(amiss, 0);
}

int main(void)
{
#if TEST_SHORT
    enum { STEP = 97, STEP_W = 193 };
#else
    enum { STEP = 19, STEP_W = 37 };
#endif
    static const int five[] = { 0, 1, 3, 5, 8 }, ten[] = { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9 }, two[] = { 0, 3 };
    int i, rev_n, heard = 0, flips = 0;
    sweep("Courier", 6891, 1, 0.0, five, 5, STEP);         /* ID 11 dB under the tone */
    sweep("ANSam", 6891, 0, 0.0, five, 5, STEP);
    sweep("ANSam", 4000, 0, 0.0, ten, 10, STEP_W);         /* 6 dB: test_call's answerer */
    sweep("loud", 12000, 0, 0.0, two, 2, STEP_W);          /* 16 dB */
    sweep("offset", 6891, 1, 2.0, two, 2, STEP_W);
    sweep("offset", 6891, 0, -2.0, two, 2, STEP_W);
    sweep("offset", 4000, 0, 4.5, two, 2, STEP_W);
    /* the third reversal past the watch: the ID from any tone phase, no
     * reversal caught but the two */
    for (i = 0; i < 64; i++) {
        id_case k = { i & 1 ? 4000 : 6891, i & 2, 0.0, i % 10, -1, 1, (uint32_t)i * 67108864u, 0 };
        int st;
        st = run(&k, &rev_n);
        heard += st == VFCC_800;
        flips += rev_n - 2;         /* REV1 and REV2 still come */
    }
    printf("the tone from 64 phases: the ID heard %d, reversals over the two %d\n", heard, flips);
    CHECK_EQ_I(heard, 64);
    CHECK_EQ_I(flips, 0);
    /* no ID: not V.FC's */
    for (i = 0, heard = 0; i < 8; i++) {
        id_case k = { 6891, i & 1, 0.0, 0, 9800 + 250 * i, 0, 0, 0 };
        heard += run(&k, &rev_n) == VFCC_800;
    }
    printf("the tone without the ID: heard %d of 8\n", heard);
    CHECK_EQ_I(heard, 0);
    /* the host with V.8 to offer (v8_too): the ID under ANSam (an answerer
     * offering V.8 too, the Courier at its defaults) left to V.8, under
     * the plain tone (a V.FC-only answerer) still V.FC's */
    {
        int ansam_vfc = 0, plain_vfc = 0, k8;
        for (i = 0; i < 16; i++) {
            id_case k = { i & 1 ? 4000 : 6891, 0, 0.0, i % 10, 9800 + 113 * i, 1, (uint32_t)i * 268435456u, 1 };
            ansam_vfc += run(&k, &rev_n) == VFCC_800;
            k.plain = 1;
            plain_vfc += run(&k, &rev_n) == VFCC_800;
        }
        printf("with V.8 to offer: the ID under ANSam V.FC's %d of 16, under the plain tone %d of 16\n", ansam_vfc, plain_vfc);
        CHECK_EQ_I(ansam_vfc, 0);
        CHECK_EQ_I(plain_vfc, 16);
        for (k8 = 0; k8 < 2; k8++) {
            id_case k = { 6891, 0, 0.0, 0, 10400, 1, 0, k8 };
            int st = run(&k, &rev_n);
            CHECK_EQ_I(st, k8 ? VFCC_NONE : VFCC_800);
            CHECK_EQ_I(am_told, 1);
        }
    }
    T_REPORT("vfc test_id");
}
