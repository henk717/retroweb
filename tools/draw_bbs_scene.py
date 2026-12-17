#!/usr/bin/env python3
"""Original pixel-art composition: square-pixel 4:3 master, EGA colours only."""
from PIL import Image, ImageDraw
from pathlib import Path
import random
EGA=[(0,0,0),(0,0,170),(0,170,0),(0,170,170),(170,0,0),(170,0,170),(170,85,0),(170,170,170),(85,85,85),(85,85,255),(85,255,85),(85,255,255),(255,85,85),(255,85,255),(255,255,85),(255,255,255)]
im=Image.new('RGB',(144,108),EGA[0]); d=ImageDraw.Draw(im)
def box(xy,c):d.rectangle(xy,fill=EGA[c])
def poly(xy,c):d.polygon(xy,fill=EGA[c])
def line(xy,c,w=1):d.line(xy,fill=EGA[c],width=w)
# A dark blue, dithered midnight wall, in a 4:3 composition.
box((0,0,143,107),1)
for y in range(1,67):
 for x in range(1,143):
  if ((x*3+y*5)%17==0 and y<55) or ((x+y*2)%19==0 and y>=55):im.putpixel((x,y),EGA[0])
# Slim decorative frame with highlighted corners and visible edge.
box((2,2,141,3),9);box((2,2,3,104),9);box((2,104,141,105),0);box((140,3,141,104),0)
line([(5,6),(138,6)],3); line([(5,7),(5,101)],3)
# Twinkling constellation/network wires, not photographic conversion.
for x,y in [(15,17),(20,36),(126,13),(132,32),(117,52),(12,54)]:
 box((x,y,x,y),14);box((x-1,y,x+1,y),7);box((x,y-1,x,y+1),7)
line([(10,23),(19,23),(19,27),(29,27)],3);line([(117,21),(130,21),(130,25),(135,25)],3)
# Desk: near-edge bands give the computer a grounded, dimensional silhouette.
poly([(6,82),(138,82),(141,88),(3,88)],6);box((3,89,141,95),6);box((3,96,141,99),0)
line([(8,83),(135,83)],14);line([(6,89),(137,89)],14);line([(6,92),(137,92)],8)
# Monitor body, old cream plastic with hard dark outline and top-lit bevel.
box((34,10,106,69),0);box((36,9,104,67),8);box((38,8,102,66),7)
line([(39,9),(101,9),(103,11)],15);line([(103,11),(103,64),(100,67)],6,2)
box((40,12,100,58),6);box((41,13,99,57),0);box((43,15,97,55),3)
# Glass bezel and background: disciplined cyan/blue bands, no quantization.
box((44,16,96,54),1);box((45,17,95,20),9);box((45,21,95,51),0)
for y in (23,26,29,32,35,38,41,44,47,50):line([(46,y),(94,y)],1)
# terminal window title and faux menu, keyboard grid; text drawn pixel by pixel.
box((48,19,92,23),3);box((49,20,51,21),11);box((86,20,87,21),14);box((89,20,90,21),12)
# >_ prompt, blocky enough to survive both EGA and ANSI downsampling.
line([(50,28),(54,31),(50,34)],11,2);box((57,34,64,35),15)
# Lines of screen text / transfer progress, staggered rather than noisy.
for x,y,w,c in [(50,39,22,3),(50,42,30,9),(50,45,17,3),(50,48,28,9)]:box((x,y,x+w,y),c)
box((73,39,91,46),3);box((75,41,88,44),0);box((76,42,84,43),10)
# tiny glass reflection
line([(91,25),(95,25),(95,31)],11)
# stand and stacked desktop case
poly([(56,68),(83,68),(87,73),(52,73)],8);box((48,73,92,75),0);box((50,72,90,74),7)
box((34,76,106,84),0);box((36,76,104,82),7);line([(37,77),(103,77)],15);box((39,79,66,81),8);box((70,79,82,81),0);box((86,79,88,81),10);box((91,79,93,81),14)
# Slanted keyboard on desk, many manually placed keys.
poly([(34,88),(100,88),(108,99),(27,99)],0);poly([(35,87),(98,87),(104,96),(29,96)],7)
line([(35,88),(97,88)],15);line([(30,96),(103,96)],8)
for row in range(3):
 y=89+row*2; start=36-row*2
 for k in range(12): box((start+k*5,y,start+k*5+2,y),8 if (k+row)%3 else 15)
box((49,95,80,95),8)
# Left diskette, right external modem: recognizable at small sizes.
box((9,67,28,82),0);box((10,66,27,80),9);box((12,67,25,71),7);box((14,68,22,70),0);box((12,73,25,79),8);box((14,75,23,77),7)
box((112,71,135,84),0);box((113,70,134,82),7);line([(114,71),(133,71)],15);box((115,74,132,79),8)
for x,c in [(117,10),(121,10),(125,14),(129,12)]:box((x,76,x+1,77),c)
line([(123,70),(123,63),(116,63),(116,60)],3)
# Outer bottom rim and status lights.
box((6,101,137,103),1);box((9,102,15,102),11);box((18,102,24,102),10);box((27,102,33,102),14)
assert all(px in EGA for px in im.getdata())
out=Path(__file__).resolve().parents[1]/'assets/bbs-classic/scene-ega.png'
im.save(out,optimize=True)
