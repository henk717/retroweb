/* Cosmopolitan 4.0.2 AArch64 sigsetjmp ABI repair.
 * Based on libc/runtime/sigsetjmp.S in Cosmopolitan (Musl Libc,
 * copyright 2005-2014 Rich Felker et al.).
 *
 * Permission is hereby granted, free of charge, to any person obtaining
 * a copy of this software and associated documentation files (the
 * "Software"), to deal in the Software without restriction, including
 * without limitation the rights to use, copy, modify, merge, publish,
 * distribute, sublicense, and/or sell copies of the Software, and to
 * permit persons to whom the Software is furnished to do so, subject to
 * the following conditions:
 *
 * The above copyright notice and this permission notice shall be included
 * in all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
 * EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
 * MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
 * IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
 * CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
 * TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
 * SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
 * https://github.com/jart/cosmopolitan/blob/4.0.2/libc/runtime/sigsetjmp.S
 *
 * jmp_buf occupies bytes 0..175; the return address is at 176, the
 * saved x19 belongs at 184, and __sigsetjmp_tail stores the signal mask
 * at 192. The upstream assembly incorrectly saves x19 at 192, so a
 * siglongjmp restores the mask as a pointer in the caller's x19.
 * OpenSSL's startup SIGILL probes on ARM CPUs without crypto extensions
 * (e.g. Raspberry Pi 3/4) expose this before Rust main runs.
 *
 * Providing this symbol in the executable keeps the buggy archive member
 * from being linked. Use the existing Cosmopolitan setjmp and mask tail.
 * Remove this override when upgrading to a fixed Cosmopolitan release.
 */
.section .text.sigsetjmp,"ax",%progbits
.p2align 2
.global sigsetjmp
.type sigsetjmp,%function
.hidden __sigsetjmp_tail
sigsetjmp:
    cbnz w1, 1f
    b setjmp
1:
    str x30, [x0, #176]
    str x19, [x0, #184]
    mov x19, x0
    bl setjmp
    mov w1, w0
    mov x0, x19
    ldr x30, [x0, #176]
    ldr x19, [x0, #184]
    b __sigsetjmp_tail
.size sigsetjmp, .-sigsetjmp
