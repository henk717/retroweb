#!/usr/bin/env python3
"""Generate the original RIPscrip 1.x 640x350 EGA desktop; no image assets needed."""
from pathlib import Path
D='0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'
def n(v):
 assert 0 <= v < 1296
 return D[v//36]+D[v%36]
def xy(*v):return ''.join(n(x) for x in v)
a=[]
def cmd(s):a.append('!|'+s+'\r\n')
def fill(c,x,y,X,Y):cmd('S01'+n(c)+'|B'+xy(x,y,X,Y))
def line(c,x,y,X,Y):cmd('c'+n(c)+'|L'+xy(x,y,X,Y))
def rect(c,x,y,X,Y):cmd('c'+n(c)+'|R'+xy(x,y,X,Y))
def text(c,x,y,t):cmd('c'+n(c)+'|@'+xy(x,y)+t)
def tile(x,y,X,Y):
 fill(0,x+3,y+3,X+3,Y+3); fill(7,x,y,X,Y);line(15,x,y,X,y);line(15,x,y,x,Y);line(8,x,Y,X,Y);line(8,X,y,X,Y)
def icon(kind,x,y):
 # Small EGA pictograms use solid vector primitives: no terminal image downloads.
 if kind=='mail':
  fill(15,x,y+5,x+35,y+27);rect(1,x,y+5,x+35,y+27);line(1,x,y+5,x+17,y+18);line(1,x+35,y+5,x+17,y+18);line(9,x,y+27,x+12,y+17);line(9,x+35,y+27,x+23,y+17)
 elif kind=='post':
  fill(15,x+3,y,x+27,y+31);rect(1,x+3,y,x+27,y+31)
  for i in range(3):line(9,x+7,y+8+i*6,x+22,y+8+i*6)
  line(14,x+18,y+28,x+34,y+8);line(4,x+20,y+30,x+36,y+10)
 elif kind=='game':
  fill(1,x+4,y+13,x+34,y+29);rect(11,x+4,y+13,x+34,y+29);fill(8,x+13,y+3,x+23,y+13);line(15,x+18,y+3,x+18,y-2);fill(12,x+15,y-4,x+21,y);fill(14,x+8,y+19,x+11,y+22);fill(12,x+26,y+19,x+29,y+22)
 elif kind=='files':
  fill(14,x+2,y+6,x+16,y+12);fill(6,x+2,y+11,x+36,y+29);fill(14,x+5,y+14,x+35,y+28);rect(1,x+2,y+11,x+36,y+29)
 elif kind=='news':
  fill(15,x+2,y+1,x+32,y+31);rect(1,x+2,y+1,x+32,y+31);fill(9,x+6,y+5,x+28,y+10)
  for i in range(3):line(8,x+6,y+15+i*5,x+27,y+15+i*5)
 elif kind=='callers':
  fill(14,x+6,y+3,x+16,y+13);fill(11,x+1,y+17,x+21,y+29);fill(14,x+22,y+7,x+29,y+15);fill(9,x+21,y+19,x+34,y+29)
 elif kind=='gallery':
  fill(15,x,y,x+35,y+30);rect(1,x,y,x+35,y+30);fill(3,x+4,y+4,x+31,y+26);fill(14,x+23,y+6,x+27,y+10);line(10,x+5,y+25,x+15,y+13);line(10,x+15,y+13,x+25,y+25);line(15,x+23,y+25,x+30,y+18)
 elif kind=='display':
  fill(8,x+2,y+1,x+33,y+23);fill(1,x+5,y+4,x+30,y+20);rect(15,x+2,y+1,x+33,y+23);fill(7,x+13,y+24,x+21,y+28);fill(7,x+8,y+29,x+26,y+31);line(11,x+7,y+7,x+26,y+7)
 elif kind=='info':
  fill(9,x+6,y,x+28,y+31);rect(15,x+6,y,x+28,y+31);text(15,x+13,y+10,'i')
 else:
  fill(6,x+4,y,x+29,y+31);rect(14,x+4,y,x+29,y+31);fill(0,x+8,y+4,x+25,y+28);fill(14,x+22,y+15,x+24,y+17)
cmd('*');cmd('v'+xy(0,0,639,349));cmd('w'+xy(0,38,79,42)+'10');cmd('1K');cmd('E');cmd('Y00000100')
fill(1,0,0,639,349)
# restrained teal dither / circuitry over a dark-blue desktop
for y in range(26,301,24):
 xs=range(8+(12 if (y//24)%2 else 0),636,48)
 cmd('c03'+''.join('|L'+xy(x,y,x+3,y) for x in xs))
fill(7,0,0,639,20);line(15,0,0,639,0);line(8,0,20,639,20)
fill(1,5,3,634,17);text(15,12,7,'RETROWEB  /  THE EXCHANGE');text(11,456,7,'DESKTOP  -  NODE 01')
# One coherent 4:3 desktop, 2 rows of beveled application tiles.
items=[('R','MESSAGES','mail'),('P','COMPOSE','post'),('D','ARCADE','game'),('F','FILES','files'),('N','NEWS','news'),('C','CALLERS','callers'),('A','GALLERY','gallery'),('V','SETUP','display'),('I','ABOUT','info'),('G','SIGN OFF','exit')]
for i,(key,label,kind) in enumerate(items):
 x=13+(i%5)*125;y=48+(i//5)*108;X=x+110;Y=y+91
 tile(x,y,X,Y);fill(1,x+4,y+4,X-4,y+16);text(15,x+8,y+8,key+' / '+label)
 fill(3,x+5,y+20,X-5,y+65);rect(8,x+5,y+20,X-5,y+65)
 icon(kind,x+38,y+27)
 fill(1,x+5,y+69,X-5,y+86);line(15,x+5,y+69,X-5,y+69);text(15,x+11,y+74,'OPEN ['+key+']')
 cmd('1M'+n(i)+xy(x,y,X,Y)+'1000000$BEEP$'+key+'^M')
fill(7,0,267,639,301);line(15,0,267,639,267);line(8,0,301,639,301)
fill(1,7,273,153,294);text(15,14,280,'RETROWEB  OS')
text(1,170,280,'SELECT AN APP WITH THE MOUSE OR ITS LETTER')
fill(0,0,302,639,349);line(11,0,302,639,302)
Path('assets/bbs-desktop/main.rip').write_bytes(''.join(a).encode('ascii'))
print('desktop bytes',len(''.join(a)))
