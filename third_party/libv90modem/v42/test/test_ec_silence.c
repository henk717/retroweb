/* A far end that stops answering LAPM's polls (v42ec_want_retrain,
 * v42ec_retrain_asked), and LAPM's timers while the line is stopped. Two
 * endpoints back to back, 56 line bits a millisecond each way; "deaf": the
 * caller (A) gets marks in the place of our bits from a given moment, and
 * goes on sending. B, the answerer, is the one watched.
 *   - a retrain is wanted once V42EC_SILENT_POLLS polls went unanswered, in
 *     4 to 6 s, early in the link and late;
 *   - the line stopped 15 s for it: no T401, the link up; heard again after
 *     it, every octet of both ends right and nothing more wanted;
 *   - deaf for good: two retrains asked for, then N400, in bounded time;
 *   - refused: N400 when it always came, asked once;
 *   - after a minute of answered data the count is forgotten;
 *   - nothing is asked of a far end that is busy (RNR), of an idle link, or
 *     with N400 at V42EC_SILENT_POLLS;
 *   - a release during a stop still runs out. */
#include <stdint.h>
#include <string.h>
#include "v42.h"
#include "test.h"

static v42ec_t A, B;
static int T;                   /* ms */
static int deaf;                /* A hears marks */
static int a_reads;
static uint32_t wa, wb, ra, rb; /* counters: octet n of a stream is n * 7 + n / 256 */
static long wrong;

static uint8_t oct(uint32_t n) { return (uint8_t)(n * 7u + (n >> 8)); }
static void put(v42ec_t *e, uint32_t *w)
{
    uint8_t o = oct(*w);
    while (v42ec_write(e, &o, 1) == 1) o = oct(++*w);
}
static void get(v42ec_t *e, uint32_t *r)
{
    uint8_t b[128];
    size_t n, i;
    while ((n = v42ec_read(e, b, sizeof b)) > 0)
        for (i = 0; i < n; i++) if (b[i] != oct((*r)++)) wrong++;
}
static void ms(int data)
{
    int i;
    if (!B.stopped)
        for (i = 0; i < 56; i++) {
            int a = v42ec_tx_bit(&A), b = v42ec_tx_bit(&B);
            v42ec_rx_bit(&B, a);
            v42ec_rx_bit(&A, deaf ? 1 : b);
        }
    v42ec_tick(&A, 1); v42ec_tick(&B, 1);
    if (data) { put(&A, &wa); put(&B, &wb); }
    if (a_reads) get(&A, &ra);
    get(&B, &rb);
    T++;
}
static void start(int n400)
{
    v42ec_cfg_t ca, cb;
    v42ec_cfg_default(&ca, 1); v42ec_cfg_default(&cb, 0);
    ca.lapm.n400 = 1000;        /* the far end never gives up first */
    cb.lapm.n400 = n400;
    v42ec_init(&A, &ca); v42ec_init(&B, &cb);
    T = 0; deaf = 0; a_reads = 1; wa = wb = ra = rb = 0; wrong = 0;
    while (T < 5000 && (v42ec_state(&A) != V42EC_CONNECTED || v42ec_state(&B) != V42EC_CONNECTED)) ms(0);
    CHECK_EQ_I(v42ec_state(&B), V42EC_CONNECTED);
}
/* ms until a retrain is wanted, -1 not within max or the link is gone */
static int wait_want(int max)
{
    int t0 = T;
    while (T - t0 < max && v42ec_state(&B) == V42EC_CONNECTED) {
        ms(1);
        if (v42ec_want_retrain(&B)) return T - t0;
    }
    return -1;
}
static int wait_end(int max)
{
    int t0 = T;
    while (T - t0 < max) { if (v42ec_state(&B) != V42EC_CONNECTED) return T - t0; ms(1); }
    return -1;
}
static void retrain(int len)
{
    unsigned long t401 = B.l.lapm.t401_expiries;
    int i;
    v42ec_retrain_asked(&B, 1);
    v42ec_line_stopped(&A); v42ec_line_stopped(&B);
    CHECK(!v42ec_want_retrain(&B));
    for (i = 0; i < len; i++) ms(1);
    CHECK_EQ_I(B.l.lapm.t401_expiries, t401);
    CHECK_EQ_I(v42ec_state(&B), V42EC_CONNECTED);
    v42ec_line_restored(&A); v42ec_line_restored(&B);
}
static void run_ms(int n) { while (n-- > 0) ms(1); }

int main(void)
{
    int t, t2, t3, early;
    uint32_t r0, r1;

    for (early = 1; early >= 0; early--) {
        start(10);
        run_ms(early ? 50 : 120000);
        deaf = 1;
        t = wait_want(20000);
        CHECK(t >= 3900 && t <= 6000);
        r0 = ra; r1 = rb;
        retrain(15000);
        deaf = 0;
        run_ms(20000);
        CHECK_EQ_I(v42ec_state(&B), V42EC_CONNECTED);
        CHECK(ra > r0 + 50000 && rb > r1 + 50000);
        CHECK_EQ_I(wrong, 0);
        CHECK(!v42ec_want_retrain(&B));
        printf("  %-5s: wanted after %d ms, heard again: octets %lu and %lu more, %ld wrong\n",
               early ? "early" : "late", t, (unsigned long)(ra - r0), (unsigned long)(rb - r1), wrong);
    }

    /* the count: one asked above; a minute of answered data forgets it */
    CHECK_EQ_I(B.silent_asks, 1);
    run_ms(45000);
    CHECK_EQ_I(B.silent_asks, 0);

    start(10); run_ms(5000); deaf = 1;
    t = wait_want(20000); retrain(15000);
    t2 = wait_want(20000); retrain(15000);
    t3 = wait_end(60000);
    CHECK(t > 0 && t2 > 0 && t2 < 6000);
    CHECK(t3 > 9000 && t3 < 13000);
    CHECK_EQ_I(B.reason, V42LAPM_R_N400);
    printf("  deaf for good: wanted after %d ms and %d ms, ended %d ms after the second\n", t, t2, t3);

    start(10); run_ms(5000); deaf = 1;
    t = wait_want(20000); v42ec_retrain_asked(&B, 0);
    CHECK(!v42ec_want_retrain(&B));
    t2 = wait_end(60000);
    CHECK(t + t2 > 10000 && t + t2 < 13000);
    CHECK_EQ_I(B.reason, V42LAPM_R_N400);
    printf("  refused: ended after %d ms\n", t + t2);

    /* N400 at the limit: as before, never wanted */
    start(V42EC_SILENT_POLLS); run_ms(5000); deaf = 1;
    CHECK_EQ_I(wait_want(20000), -1);
    CHECK_EQ_I(B.reason, V42LAPM_R_N400);

    /* the far user does not read: RNR, its polls answered */
    start(10); run_ms(5000); a_reads = 0;
    CHECK_EQ_I(wait_want(60000), -1);
    CHECK_EQ_I(v42ec_state(&B), V42EC_CONNECTED);

    /* idle and deaf: nothing unacknowledged, nothing polled */
    start(10); deaf = 1;
    for (t = 0; t < 30000; t++) { ms(0); if (v42ec_want_retrain(&B)) break; }
    CHECK_EQ_I(t, 30000);

    /* a stop longer than N400 x T401 loses nothing; a release in it ends */
    start(10); run_ms(5000); retrain(40000); run_ms(5000);
    CHECK_EQ_I(v42ec_state(&B), V42EC_CONNECTED); CHECK_EQ_I(wrong, 0);
    v42ec_line_stopped(&A); v42ec_line_stopped(&B);
    v42ec_release(&B);
    t = 0;
    while (t < 60000 && v42ec_state(&B) != V42EC_DISCONNECTED) { ms(0); t++; }
    CHECK(t < 15000);
    T_REPORT("test_ec_silence");
}
