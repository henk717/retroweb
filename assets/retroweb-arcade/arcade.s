/* RetroWeb Arcade: original 16-bit DOS serial door. SPDX-License-Identifier: MIT
 * Build: as --32 arcade.s -o arcade.o && ld -m elf_i386 -Ttext 0x100
 *        --oformat binary -e _start arcade.o -o ARCADE.COM
 * Entry DS=ES=CS, DOS functions int 21h, direct 16550 COM1. */
.intel_syntax noprefix
.code16
.section .text
.global _start
_start:
    push cs
    pop ds
    push cs
    pop es
    /* Configure COM1 as 38400 8N1, FIFO, DTR and RTS. */
    mov dx,0x3f9
    xor al,al
    out dx,al
    mov dx,0x3fb
    mov al,0x80
    out dx,al
    mov dx,0x3f8
    mov al,3
    out dx,al
    mov dx,0x3f9
    xor al,al
    out dx,al
    mov dx,0x3fb
    mov al,3
    out dx,al
    mov dx,0x3fa
    mov al,0xc7
    out dx,al
    mov dx,0x3fc
    mov al,0x0b
    out dx,al
    mov ah,0
    int 0x1a
    xor dx,cx
    xor dx,0xa53b
    mov [rng],dx
    call load_caller
    call load_scores
    mov si,offset welcome
    call puts
    mov si,offset caller
    call puts
    mov si,offset greeting_end
    call puts
main_menu:
    mov si,offset menu
    call puts
    call choice
    cmp al,'1'
    je play_guess
    cmp al,'2'
    je play_hilo
    cmp al,'3'
    je play_math
    cmp al,'S'
    je show_scores
    cmp al,'Q'
    je game_exit
    mov si,offset invalid
    call puts
    jmp main_menu
game_exit:
    mov si,offset goodbye
    call puts
    mov ax,0x4c00
    int 0x21
show_scores:
    mov si,offset scores_title
    call puts
    mov si,offset guess_name
    mov di,offset rec_guess
    call show_record
    mov si,offset hilo_name
    mov di,offset rec_hilo
    call show_record
    mov si,offset math_name
    mov di,offset rec_math
    call show_record
    cmp byte ptr [save_ok],0
    jne 1f
    mov si,offset no_save
    call puts
1:  jmp main_menu

/* Prints ASCIIZ at DS:SI. */
puts:
    push ax
    push si
1:  lodsb
    test al,al
    jz 2f
    call putc
    jmp 1b
2:  pop si
    pop ax
    ret
putc:
    push ax
    push cx
    push dx
    mov ah,al
    mov dx,0x3fd
1:  in al,dx
    test al,0x20
    jz 1b
    mov dx,0x3f8
    mov al,ah
    out dx,al
    mov cx,800
2:  loop 2b
    pop dx
    pop cx
    pop ax
    ret
getc:
    push dx
    mov dx,0x3fd
1:  in al,dx
    test al,1
    jz 1b
    mov dx,0x3f8
    in al,dx
    pop dx
    ret
newline:
    push ax
    mov al,13
    call putc
    mov al,10
    call putc
    pop ax
    ret
/* One non-newline character, uppercase, echo it. */
choice:
    call getc
    cmp al,13
    je choice
    cmp al,10
    je choice
    cmp al,'a'
    jb 1f
    cmp al,'z'
    ja 1f
    sub al,32
1:  call putc
    call newline
    ret
/* Decimal AX. All registers restored. */
number:
    push ax
    push bx
    push cx
    push dx
    xor cx,cx
    mov bx,10
1:  xor dx,dx
    div bx
    push dx
    inc cx
    test ax,ax
    jnz 1b
2:  pop ax
    add al,'0'
    call putc
    loop 2b
    pop dx
    pop cx
    pop bx
    pop ax
    ret
/* Read a decimal line 0..999, or Q. Returns AX=value or 0xffff for Q;
 * 0xfffe for malformed input. Ignores empty CR/LF. Handles backspace. */
read_number:
    mov byte ptr [nlen],0
    mov byte ptr [nbad],0
1:  call getc
    cmp al,13
    je 4f
    cmp al,10
    je 4f
    cmp al,8
    je 3f
    cmp al,127
    je 3f
    cmp al,'q'
    je 2f
    cmp al,'Q'
    je 2f
    cmp al,'0'
    jb 6f
    cmp al,'9'
    ja 6f
    cmp byte ptr [nlen],3
    jae 6f
    call putc
    xor bx,bx
    mov bl,[nlen]
    mov [nbuf+bx],al
    inc byte ptr [nlen]
    jmp 1b
2:  cmp byte ptr [nlen],0
    jne 6f
    mov al,'Q'
    call putc
    call newline
    mov ax,0xffff
    ret
3:  cmp byte ptr [nlen],0
    je 1b
    dec byte ptr [nlen]
    mov si,offset erase
    call puts
    jmp 1b
4:  cmp byte ptr [nlen],0
    jne 5f
    cmp byte ptr [nbad],0
    je 1b
5:  call newline
    cmp byte ptr [nbad],0
    jne 7f
    xor ax,ax
    xor si,si
    xor cx,cx
    mov cl,[nlen]
8:  mov bx,10
    mul bx
    xor bx,bx
    mov bl,[nbuf+si]
    sub bl,'0'
    add ax,bx
    inc si
    loop 8b
    ret
6:  mov byte ptr [nbad],1
    call putc
    jmp 1b
7:  mov ax,0xfffe
    ret
/* Pseudo-random 1..BX. Not cryptographic. */
random_range:
    push bx
    push dx
    mov ax,[rng]
    mov dx,25173
    mul dx
    add ax,13849
    mov [rng],ax
    xor dx,dx
    div bx
    mov ax,dx
    inc ax
    pop dx
    pop bx
    ret

play_guess:
    mov si,offset guess_intro
    call puts
    mov bx,100
    call random_range
    mov [secret],ax
    mov word ptr [turn],0
guess_loop:
    mov si,offset guess_prompt
    call puts
    call read_number
    cmp ax,0xffff
    je main_menu
    cmp ax,1
    jb guess_bad
    cmp ax,100
    ja guess_bad
    inc word ptr [turn]
    cmp ax,[secret]
    je guess_win
    jb guess_low
    mov si,offset lower
    jmp guess_feedback
guess_low:
    mov si,offset higher
guess_feedback:
    call puts
    cmp word ptr [turn],7
    jb guess_loop
    mov si,offset guess_lose
    call puts
    mov ax,[secret]
    call number
    call newline
    jmp main_menu
guess_bad:
    mov si,offset range_err
    call puts
    jmp guess_loop
guess_win:
    mov ax,[turn]
    mov bx,10
    mul bx
    mov bx,110
    sub bx,ax
    mov ax,bx
    mov di,offset rec_guess
    call finish_score
    jmp main_menu

play_hilo:
    mov si,offset hilo_intro
    call puts
    mov word ptr [streak],0
    mov bx,13
    call random_range
    mov [card],ax
hilo_loop:
    mov si,offset card_msg
    call puts
    mov ax,[card]
    call number
    mov si,offset hilo_prompt
    call puts
    call choice
    cmp al,'Q'
    je hilo_finish
    cmp al,'H'
    je hilo_draw
    cmp al,'L'
    jne hilo_loop
hilo_draw:
    mov [hilo_choice],al
    mov bx,13
    call random_range
    mov [next_card],ax
    mov si,offset next_msg
    call puts
    mov ax,[next_card]
    call number
    call newline
    cmp ax,[card]
    je hilo_tie
    jb hilo_was_lower
    cmp byte ptr [hilo_choice],'H'
    jne hilo_finish
    jmp hilo_correct
hilo_was_lower:
    cmp byte ptr [hilo_choice],'L'
    jne hilo_finish
hilo_correct:
    inc word ptr [streak]
    mov si,offset correct
    call puts
    mov ax,[next_card]
    mov [card],ax
    cmp word ptr [streak],99
    jb hilo_loop
    jmp hilo_finish
hilo_tie:
    mov si,offset tie
    call puts
    jmp hilo_loop
hilo_finish:
    mov ax,[streak]
    mov di,offset rec_hilo
    call finish_score
    jmp main_menu

play_math:
    mov si,offset math_intro
    call puts
    mov word ptr [streak],0
math_loop:
    mov bx,20
    call random_range
    mov [operand1],ax
    mov bx,20
    call random_range
    mov [operand2],ax
    mov si,offset math_prompt
    call puts
    mov ax,[operand1]
    call number
    mov si,offset plus
    call puts
    mov ax,[operand2]
    call number
    mov si,offset equals
    call puts
    call read_number
    cmp ax,0xffff
    je math_finish
    mov bx,[operand1]
    add bx,[operand2]
    cmp ax,bx
    jne math_miss
    inc word ptr [streak]
    mov si,offset correct
    call puts
    cmp word ptr [streak],10
    jb math_loop
    jmp math_finish
math_miss:
    mov si,offset answer_was
    call puts
    mov ax,bx
    call number
    call newline
math_finish:
    mov ax,[streak]
    mov bx,10
    mul bx
    mov di,offset rec_math
    call finish_score
    jmp main_menu

/* DI -> 26-byte record: word score, NUL-terminated 24-byte name. */
show_record:
    call puts
    mov ax,[di]
    call number
    cmp ax,0
    je 1f
    mov si,offset by_msg
    call puts
    lea si,[di+2]
    call puts
1:  call newline
    ret
finish_score:
    push ax
    push di
    mov si,offset score_msg
    call puts
    pop di
    pop ax
    call number
    call newline
    cmp ax,[di]
    jbe 2f
    mov [di],ax
    push di
    add di,2
    mov si,offset caller
    mov cx,24
    rep movsb
    pop di
    mov si,offset new_record
    call puts
    call save_scores
    ret
2:  mov si,offset no_record
    call puts
    ret

/* Load DORINFO1.DEF lines 7 and 8 into caller, sanitized and bounded. */
load_caller:
    mov dx,offset drop_name
    mov ax,0x3d00
    int 0x21
    jc 9f
    mov bx,ax
    mov dx,offset filebuf
    mov cx,1024
    mov ah,0x3f
    int 0x21
    jc 8f
    mov bp,ax
    mov ah,0x3e
    int 0x21
    mov si,offset filebuf
    mov di,offset caller
    mov byte ptr [di],0
    mov bl,1
    xor cx,cx
1:  cmp bp,0
    je 5f
    lodsb
    dec bp
    cmp al,13
    je 1b
    cmp al,10
    je 4f
    cmp bl,7
    je 2f
    cmp bl,8
    jne 1b
2:  cmp al,32
    jb 1b
    cmp al,126
    ja 1b
    cmp cx,22
    jae 1b
    stosb
    inc cx
    jmp 1b
4:  cmp bl,7
    jne 6f
    cmp cx,0
    je 6f
    cmp cx,22
    jae 6f
    mov al,' '
    stosb
    inc cx
6:  inc bl
    cmp bl,9
    jb 1b
5:  cmp cx,0
    je 7f
    cmp byte ptr [di-1],' '
    jne 10f
    dec di
10: mov byte ptr [di],0
    ret
7:  mov si,offset guest
    mov di,offset caller
    mov cx,6
    rep movsb
    ret
8:  mov ah,0x3e
    int 0x21
9:  ret

load_scores:
    mov dx,offset score_file
    mov ax,0x3d00
    int 0x21
    jnc 1f
    cmp ax,2
    je 5f
    mov byte ptr [save_ok],0
    ret
1:  mov bx,ax
    mov dx,offset read_scores
    mov cx,82
    mov ah,0x3f
    int 0x21
    jc 3f
    mov bp,ax
    mov ah,0x3e
    int 0x21
    cmp bp,82
    jne 4f
    cmp word ptr [read_scores],0x5752 /* RW */
    jne 4f
    cmp word ptr [read_scores+2],0x3141 /* A1 */
    jne 4f
    mov si,offset read_scores
    mov di,offset scores
    mov cx,82
    rep movsb
    /* terminate record names even if the score file is corrupted */
    mov byte ptr [rec_guess+25],0
    mov byte ptr [rec_hilo+25],0
    mov byte ptr [rec_math+25],0
5:  ret
3:  mov ah,0x3e
    int 0x21
4:  mov byte ptr [save_ok],0
    ret
save_scores:
    cmp byte ptr [save_ok],0
    je 4f
    mov dx,offset score_file
    xor cx,cx
    mov ah,0x3c
    int 0x21
    jc 3f
    mov bx,ax
    mov dx,offset scores
    mov cx,82
    mov ah,0x40
    int 0x21
    jc 2f
    cmp ax,82
    jne 2f
    mov ah,0x3e
    int 0x21
    jc 3f
    mov si,offset saved
    call puts
    ret
2:  mov ah,0x3e
    int 0x21
3:  mov byte ptr [save_ok],0
4:  mov si,offset no_save
    call puts
    ret

welcome: .asciz "\r\n+-------------------------------------+\r\n|          RETROWEB ARCADE            |\r\n+-------------------------------------+\r\nWelcome, "
greeting_end: .asciz "! Three quick games, one high-score board.\r\n"
menu: .asciz "\r\n[1] Number Guess   [2] High-Low   [3] Math Challenge\r\n[S] High scores    [Q] Return to BBS\r\nYour choice: "
invalid: .asciz "Choose 1, 2, 3, S or Q.\r\n"
goodbye: .asciz "Thanks for playing! Returning to the BBS.\r\n"
scores_title: .asciz "\r\n--- HIGH SCORES ---\r\n"
guess_name: .asciz "Number Guess: "
hilo_name: .asciz "High-Low:     "
math_name: .asciz "Math:         "
by_msg: .asciz " by "
no_save: .asciz "WARNING: high-score file could not be loaded or saved; scores will not persist.\r\n"
erase: .asciz "\b \b"
guess_intro: .asciz "\r\nNUMBER GUESS: Find the secret number from 1 to 100.\r\nYou have 7 guesses; fewer guesses earn more points. Q returns to the menu.\r\n"
guess_prompt: .asciz "Your guess (1-100): "
range_err: .asciz "Please enter a number from 1 to 100, or Q.\r\n"
lower: .asciz "Too high! Try lower.\r\n"
higher: .asciz "Too low! Try higher.\r\n"
guess_lose: .asciz "Out of guesses! The number was "
hilo_intro: .asciz "\r\nHIGH-LOW: Predict the next card, numbered 1 to 13.\r\nEach correct guess earns a point. Ties are free. Q banks your streak.\r\n"
card_msg: .asciz "Current card: "
hilo_prompt: .asciz "  [H]igher, [L]ower or [Q]uit: "
next_msg: .asciz "Next card: "
tie: .asciz "A tie! No point and no penalty.\r\n"
correct: .asciz "Correct!\r\n"
math_intro: .asciz "\r\nMATH CHALLENGE: Answer up to 10 addition questions.\r\nEarn 10 points per correct answer; one miss ends the round. Q banks your score.\r\n"
math_prompt: .asciz "What is "
plus: .asciz " + "
equals: .asciz "? "
answer_was: .asciz "Not quite. The answer was "
score_msg: .asciz "Your score: "
new_record: .asciz "New high score! "
no_record: .asciz "See the high-score board from the main menu.\r\n"
saved: .asciz "High score saved.\r\n"
drop_name: .asciz "DORINFO1.DEF"
score_file: .asciz "ARCADE.DAT"
guest: .asciz "Guest"
caller: .ascii "Guest\0"
        .space 18
save_ok: .byte 1
nlen: .byte 0
nbad: .byte 0
nbuf: .space 3
hilo_choice: .byte 0
rng: .word 1
secret: .word 0
turn: .word 0
card: .word 0
next_card: .word 0
streak: .word 0
operand1: .word 0
operand2: .word 0
scores: .ascii "RWA1"
rec_guess: .word 0
           .space 24
rec_hilo: .word 0
          .space 24
rec_math: .word 0
          .space 24
read_scores: .space 82
filebuf: .space 1024
