; DOS open-mode regression fixture. Assemble: nasm -f bin dos_openmode.asm -o MODETEST.COM
; Creates MODEDATA.DAT and writes PASS or a failure stage to RESULT.TXT.
bits 16
org 100h
start:
 push cs
 pop ds
 mov byte [stage], '1'
 mov dx, datafile
 xor cx,cx
 mov ah,3ch
 int 21h
 jc fail
 mov bx,ax
 mov dx, contents
 mov cx,5
 mov ah,40h
 int 21h
 jc fail
 cmp ax,5
 jne fail
 mov ah,3eh
 int 21h
 jc fail
 ; DOS 7 read-only, no-access-date update via ordinary open, deny-none.
 mov byte [stage], '2'
 mov dx,datafile
 mov ax,3d44h
 int 21h
 jc fail
 mov bx,ax
 call verify_read_only
 jc fail
 mov ah,3eh
 int 21h
 jc fail
 ; Same mode through extended open. Ensure action=status opened.
 mov byte [stage], '3'
 mov si,datafile
 mov bx,0044h
 xor cx,cx
 mov dx,0001h
 mov ax,6c00h
 int 21h
 jc fail
 cmp cx,1
 jne fail
 cmp bx,0044h
 jne fail
 mov bx,ax
 call verify_read_only
 jc fail
 mov ah,3eh
 int 21h
 jc fail
 ; Ordinary read/write access remains writable.
 mov byte [stage], '4'
 mov dx,datafile
 mov ax,3d42h
 int 21h
 jc fail
 mov bx,ax
 mov dx,contents
 mov cx,1
 mov ah,40h
 int 21h
 jc fail
 cmp ax,1
 jne fail
 mov ah,3eh
 int 21h
 jc fail
 ; Invalid mode 5 must remain invalid, not silently mapped to read.
 mov byte [stage], '5'
 mov dx,datafile
 mov ax,3d45h
 int 21h
 jnc fail
 ; Missing file returns file-not-found and preserves the mode register.
 mov byte [stage], '6'
 mov si,missingfile
 mov bx,0044h
 xor cx,cx
 mov dx,0001h
 mov ax,6c00h
 int 21h
 jnc fail
 cmp ax,2
 jne fail
 cmp bx,0044h
 jne fail
 mov byte [stage], 'P'
fail:
 mov dx,resultfile
 xor cx,cx
 mov ah,3ch
 int 21h
 jc exit
 mov bx,ax
 mov dx,stage
 mov cx,1
 mov ah,40h
 int 21h
 mov ah,3eh
 int 21h
exit:
 mov ax,4c00h
 int 21h
verify_read_only:
 ; First verify the opened file can be read.
 mov dx,buf
 mov cx,1
 mov ah,3fh
 int 21h
 jc .bad
 cmp ax,1
 jne .bad
 cmp byte [buf],'h'
 jne .bad
 ; A read-only handle must not allow writing.
 mov dx,contents
 mov cx,1
 mov ah,40h
 int 21h
 jnc .bad
 clc
 ret
.bad:
 stc
 ret
datafile db 'MODEDATA.DAT',0
resultfile db 'RESULT.TXT',0
missingfile db 'NOFILE.DAT',0
contents db 'hello'
stage db '?'
buf db 0
