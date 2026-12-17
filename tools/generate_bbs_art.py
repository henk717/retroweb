#!/usr/bin/env python3
"""Generate original ANSI CP437 and RIP screens; see BBS-CLASSIC-README.txt."""
from PIL import Image,ImageDraw,ImageFont
from pathlib import Path
p=Path('assets/bbs-classic'); font='/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf'
# A deliberately low-resolution bitmap logo; two vertically stacked pixels per
# CP437 cell make high-contrast shaded letters, not Unicode/truecolor output.
# Hand-drawn 5x7 block alphabet.  One bitmap pixel is a CP437 half-cell;
# unlike rescaled proportional fonts, every stem and letter gap survives.
FONT={
 'A':['01110','10001','10001','11111','10001','10001','10001'],
 'B':['11110','10001','10001','11110','10001','10001','11110'],
 'C':['01111','10000','10000','10000','10000','10000','01111'],
 'D':['11110','10001','10001','10001','10001','10001','11110'],
 'E':['11111','10000','10000','11110','10000','10000','11111'],
 'F':['11111','10000','10000','11110','10000','10000','10000'],
 'G':['01111','10000','10000','10111','10001','10001','01111'],
 'H':['10001','10001','10001','11111','10001','10001','10001'],
 'I':['11111','00100','00100','00100','00100','00100','11111'],
 'L':['10000','10000','10000','10000','10000','10000','11111'],
 'M':['10001','11011','10101','10101','10001','10001','10001'],
 'N':['10001','11001','11001','10101','10011','10011','10001'],
 'O':['01110','10001','10001','10001','10001','10001','01110'],
 'R':['11110','10001','10001','11110','10100','10010','10001'],
 'S':['01111','10000','10000','01110','00001','00001','11110'],
 'T':['11111','00100','00100','00100','00100','00100','00100'],
 'U':['10001','10001','10001','10001','10001','10001','01110'],
 'V':['10001','10001','10001','10001','01010','01010','00100'],
 'W':['10001','10001','10001','10101','10101','10101','01010'],
 'X':['10001','10001','01010','00100','01010','10001','10001'],
 ' ':['00000']*7,
}
def logo(text):
 pixels=['0'.join(FONT[c][y] for c in text) for y in range(7)]
 colors=['1;37','1;33','1;36','1;34'];out=[]
 left=' '*max(3,(74-len(pixels[0]))//2)
 for y in range(0,8,2):
  top=pixels[y] if y<7 else '0'*len(pixels[0]);bottom=pixels[y+1] if y+1<7 else '0'*len(pixels[0])
  line=left+'\x1b['+colors[y//2]+'m'
  for a,b in zip(top,bottom):line+=('█' if a=='1' and b=='1' else '▀' if a=='1' else '▄' if b=='1' else ' ')
  out.append(line+'\x1b[0m')
 return out

# In 80x25 EGA text, each cell is 8x14. A 28x12-cell panel is
# displayed at exactly 4:3; two vertical samples per cell become CP437
# upper-half blocks. Always resample the complete 4:3 source, never squash
# a wide composition into a different display aspect ratio.
ega=[(0,0,0),(0,0,170),(0,170,0),(0,170,170),(170,0,0),(170,0,170),(170,85,0),(170,170,170),(85,85,85),(85,85,255),(85,255,85),(85,255,255),(255,85,85),(255,85,255),(255,255,85),(255,255,255)]
def nearest(rgb, count=16):
 # The master is hand-drawn directly in EGA colors. Preserve those colors;
 # do not gamma-shift or quantize a photographic source.
 return min(range(count),key=lambda i: sum((a-b)**2 for a,b in zip(rgb,ega[i])))
def picture_rows():
 image=Image.open(p/'scene-ega.png').convert('RGB').resize((28,24),Image.Resampling.NEAREST)
 ansi=[30,34,32,36,31,35,33,37,90,94,92,96,91,95,93,97]
 rows=[]
 for y in range(12):
  row=''; state=None
  for x in range(28):
   upper=image.getpixel((x,y*2)); lower=image.getpixel((x,y*2+1))
   def error(rgb,index):
    return sum((a-b)**2 for a,b in zip(rgb,ega[index]))
   upfg=nearest(upper); upbg=nearest(lower,8)
   lofg=nearest(lower); lobg=nearest(upper,8)
   if error(upper,upfg)+error(lower,upbg) <= error(lower,lofg)+error(upper,lobg):
    fg,bg,glyph=upfg,upbg,'▀'
   else:fg,bg,glyph=lofg,lobg,'▄'
   pair=(fg,bg)
   if pair!=state:
    row+='\x1b[0;'+('1;' if fg>=8 else '')+str(ansi[fg%8])+';'+str(ansi[bg]+10)+'m';state=pair
   row+=glyph
  rows.append(row+'\x1b[0m')
 return rows

def make(title,sub, picture=False):
 lines=['\x1b[0m\x1b[2J\x1b[H','\x1b[1;34m  ╔══════════════════════════════════════════════════════════════════════╗', '\x1b[1;36m  ║  ░▒▓  R E T R O W E B  / /  T H E   E X C H A N G E  ▓▒░     NODE 01 ║','\x1b[1;34m  ╠══════════════════════════════════════════════════════════════════════╣']+logo(title)+['\x1b[1;34m  ╠══════════════════════════════════════════════════════════════════════╣','\x1b[1;36m  ║ \x1b[1;37m'+sub.ljust(68)+'\x1b[1;36m ║','\x1b[1;34m  ╚══════════════════════════════════════════════════════════════════════╝','\x1b[0m']
 if picture:
  captions=['', '   *  THE EXCHANGE  *', '', '   MESSAGES / FILES / DOORS', '', '   8 DATA  NO PARITY  1 STOP', '', '   CARRIER DETECTED', '', '   DIAL 5  /  NODE 01', '', '']
  lines += ['\x1b[1;36m'+captions[i].ljust(40)+'\x1b[0m'+row for i,row in enumerate(picture_rows())]
 return '\r\n'.join(lines).encode('cp437')+b'\r\n' 
for name,title,sub in [('welcome','RETROWEB',' A NETWORK OF PIXELS, PEOPLE & POSSIBILITIES'),('main','EXCHANGE',' YOUR GATEWAY TO THE ONLINE WORLD  -  8-N-1  /  NODE 01'),('messages','MESSAGES',' THE PUBLIC MESSAGE BOARD'),('files','FILE VAULT',' DOWNLOADS VIA XMODEM CRC / CHECKSUM'),('bulletins','BULLETINS',' NEWS AND NOTICES FROM THE SYSOP'),('callers','CALLERS',' THE LAST VISITORS TO THE EXCHANGE')]:
 (p/(name+'.ans')).write_bytes(make(title,sub, name == 'welcome'))
# Native RIP drawing primitives. All coordinates are 640x350 EGA pixels.
def n(v):return '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'[v//36]+'0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'[v%36]
def xy(*v):return ''.join(n(x) for x in v)
a=[]
def cmd(s):a.append('!|'+s+'\r\n')
def line(color,x,y,X,Y):cmd('c'+n(color)+'|L'+xy(x,y,X,Y))
def rect(color,x,y,X,Y):cmd('c'+n(color)+'|R'+xy(x,y,X,Y))
def fill(color,x,y,X,Y):cmd('c'+n(color)+'|S01'+n(color)+'|B'+xy(x,y,X,Y))
def text(color,x,y,t):cmd('c'+n(color)+'|@'+xy(x,y)+t)
cmd('*');cmd('v'+xy(0,0,639,349));cmd('w'+xy(0,31,79,42)+'10');cmd('1K');cmd('E')
# Ornamental layered masthead
for i,c in enumerate([1,1,9,9,3,11,3,9]): fill(c,6,5+i*4,633,8+i*4)
rect(11,6,5,633,40);rect(15,10,8,629,36)
cmd('Y00000200');text(0,202,19,'R E T R O W E B');text(15,200,17,'R E T R O W E B');cmd('Y00000100')
text(14,160,43,'T H E   E X C H A N G E    / /    N O D E  0 1')
# 4:3 source mapped into a physical 4:3 panel on a 640x350 EGA
# monitor: 216x118 EGA pixels (pixel aspect ratio 0.729). Horizontal
# colour runs keep the vector scene reasonably small over a modem.
fill(8,20,68,258,215);fill(0,24,72,254,211)
img=Image.open(p/'scene-ega.png').convert('RGB').resize((72,54),Image.Resampling.NEAREST)
last=None
for row in range(54):
 colors=[nearest(img.getpixel((x,row))) for x in range(72)]
 x=0
 while x<72:
  color=colors[x]; end=x+1
  while end<72 and colors[end]==color: end+=1
  x0=29+x*216//72; x1=29+end*216//72-1
  y0=77+row*118//54; y1=77+(row+1)*118//54-1
  if color!=last:cmd('S01'+n(color));last=color
  cmd('B'+xy(x0,y0,x1,y1));x=end
rect(11,27,75,246,197);rect(15,24,72,249,200)
text(14,40,215,'CARRIER DETECTED')
# Background stars and accent wires
for x,y in [(218,80),(229,97),(212,142),(234,161),(218,190)]:line(14,x-2,y,x+2,y);line(14,x,y-2,x,y+2)
text(11,43,233,'DIAL 5  /  8-N-1')
buttons=[('R','READ'),('P','POST'),('D','ARCADE'),('F','FILES'),('N','NEWS'),('C','CALLERS'),('V','DISPLAY'),('A','GALLERY'),('G','GOODBYE')]
for i,(key,label) in enumerate(buttons):
 col=i%3; row=i//3;x=274+col*116;y=74+row*51
 fill(0,x+4,y+5,x+108,y+43);fill(1,x,y,x+104,y+38);fill(9,x+3,y+3,x+101,y+15);rect(11,x,y,x+104,y+38);line(15,x+2,y+2,x+102,y+2);line(3,x+2,y+37,x+102,y+37)
 text(15,x+8,y+25,'['+key+'] '+label)
 cmd('1M'+xy(i,x,y,x+104,y+38)+'1000000$BEEP$'+key+'^M')
text(7,278,244,'CLICK A PANEL OR TYPE A COMMAND')
(p/'main.rip').write_text(''.join(a),encoding='ascii',newline='')
