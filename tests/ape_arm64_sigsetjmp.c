/* Regression for Cosmopolitan 4.0.2 AArch64 sigsetjmp. See BUILDING.md. */
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>

sigjmp_buf checkpoint;
static void handler(int sig) { siglongjmp(checkpoint, sig); }
void trigger_sigill(void) { raise(SIGILL); }
extern int probe(void);

/* Keep a sentinel in the callee-saved x19 across a real signal handler's
 * siglongjmp. Assembly makes the check independent of compiler register
 * allocation and optimization. Restore this function's own caller state. */
asm(".text\n.global probe\n.type probe,%function\n"
    "probe:\n"
    " stp x29,x30,[sp,#-32]!\n"
    " mov x29,sp\n"
    " str x19,[sp,#16]\n"
    " mov x19,#0x345\n"
    " adrp x0,checkpoint\n"
    " add x0,x0,:lo12:checkpoint\n"
    " mov w1,#1\n"
    " bl sigsetjmp\n"
    " cbnz w0,1f\n"
    " bl trigger_sigill\n"
    " mov w0,#2\n"
    " b 2f\n"
    "1: cmp x19,#0x345\n"
    " cset w0,ne\n"
    "2: ldr x19,[sp,#16]\n"
    " ldp x29,x30,[sp],#32\n"
    " ret\n");

int main(void) {
    struct sigaction sa = {0};
    sigset_t mask;
    sa.sa_handler = handler;
    sigemptyset(&sa.sa_mask);
    sigemptyset(&mask);
    sigaddset(&mask, SIGILL);
    if (sigprocmask(SIG_UNBLOCK, &mask, NULL) || sigaction(SIGILL, &sa, NULL)) {
        perror("signal setup");
        return 1;
    }
    if (probe()) {
        fprintf(stderr, "FAIL: siglongjmp did not preserve x19\n");
        return 1;
    }
    if (sigprocmask(SIG_SETMASK, NULL, &mask) || sigismember(&mask, SIGILL) != 0) {
        fprintf(stderr, "FAIL: siglongjmp did not restore the signal mask\n");
        return 1;
    }
    puts("PASS: siglongjmp preserved x19 and restored the signal mask");
    return 0;
}
