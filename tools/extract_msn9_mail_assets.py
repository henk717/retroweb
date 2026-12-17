#!/usr/bin/env python3
"""Convert MSN 9 Gold mail artwork after extracting its CAB/MAR and PE resources.
Usage: python3 tools/extract_msn9_mail_assets.py <themedef.mar-extracted> <mailres.dll-resources> <destination>
Requires Pillow. No executable from the original disc is run.
"""
from pathlib import Path
from PIL import Image
import struct, sys

if len(sys.argv)!=4:
    raise SystemExit(__doc__)
theme, resources, destination = map(Path,sys.argv[1:]);destination.mkdir(parents=True,exist_ok=True)

def proprietary_palette_alpha_bmp(path):
    data=path.read_bytes();w,h=struct.unpack_from('<ii',data,18);offset=struct.unpack_from('<I',data,10)[0]
    assert data[:2]==b'BM' and 0<w<=1000 and 0<h<=4000 and data[28:30]==b'\x10\x00'
    stride=(w*2+3)&~3;assert offset+stride*h<=len(data)
    # MSN encodes each pixel as 8-bit palette index followed by 8-bit alpha;
    # conventional 16-bit BMP decoders misinterpret the identical masks as gray.
    palette=[tuple(data[66+i*4:69+i*4][::-1]) for i in range(256)]
    im=Image.new('RGBA',(w,h));pix=im.load()
    for y in range(h):
        row=offset+(h-1-y)*stride
        for x in range(w):
            color,alpha=data[row+2*x:row+2*x+2];pix[x,y]=(*palette[color],alpha)
    return im

def save_gif(name,image):
    im=image.convert('RGBA'); rgba=list(im.getdata()); rgb=im.convert('RGB')
    pal=rgb.quantize(colors=255,method=Image.Quantize.MEDIANCUT)
    indices=bytearray(pal.tobytes())
    for n,px in enumerate(rgba):
        if px[3] < 128: indices[n]=255
    pal.frombytes(bytes(indices));colors=(pal.getpalette() or [])[:768];colors += [0]*(768-len(colors));pal.putpalette(colors)
    pal.save(destination/(name+'.gif'),format='GIF',transparency=255)

folder=proprietary_palette_alpha_bmp(theme/'mail/fldr_icons.bmp')
for name,index in [('msn9_folder_yellow',0),('msn9_folder_white',1),('msn9_folder_msn',6),('msn9_folder_local',7),('msn9_folder_collapse',2)]:
    save_gif(name,folder.crop((0,index*18,19,(index+1)*18)))
mail=proprietary_palette_alpha_bmp(theme/'mail/list_icons.bmp')
for name,index in [('msn9_message',0),('msn9_paperclip',6),('msn9_important',21)]:
    save_gif(name,mail.crop((0,index*18,28,(index+1)*18)))
# These 16x16 Outlook-style mail and command resources live in mailres.dll.
for name,number in [('msn9_unread',13),('msn9_read',15)]:
    save_gif(name,Image.open(resources/'ICON'/f'{number}.ico'))
for name,num,tile in [('msn9_new',2,30),('msn9_delete',3,3),('msn9_junk',2,39)]:
    src=Image.open(resources/'BITMAP'/f'{num}.bmp').convert('RGBA');tileimg=src.crop((tile*16,0,(tile+1)*16,16));p=tileimg.load()
    for y in range(16):
        for x in range(16):
            r,g,b,a=p[x,y]
            if r>245 and g<10 and b>245:p[x,y]=(0,0,0,0)
    save_gif(name,tileimg)
Image.open(theme/'mail/list_header_tile.bmp').convert('RGB').save(destination/'msn9_listhead.gif',format='GIF')
print('Wrote converted original MSN 9 mail resources to',destination)
