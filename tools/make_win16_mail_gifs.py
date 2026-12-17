#!/usr/bin/env python3
"""Convert Explorer mail artwork to one shared Win16-compatible GIF set.
Usage: python3 tools/make_win16_mail_gifs.py SOURCE_ASSET_DIR OUTPUT_ASSET_DIR
Requires Pillow. Source assets may be taken from the previous source archive or
extracted from the 2001 mail.mar. The output intentionally replaces the usual
filenames, so every browser uses the same images and no duplicates are needed.
"""
from pathlib import Path
from PIL import Image
import sys
if len(sys.argv)!=3: raise SystemExit(__doc__)
src,dst=map(Path,sys.argv[1:]);dst.mkdir(parents=True,exist_ok=True)
names=['hm03_ban_tl','hm03_ban_l_on','hm03_ban_l_off','hm03_folder_online_on','hm03_folder_online_off','hm03_newmsg_unmarked','hm03_sort_dn_on','hm03_head_grad_left','hm03_tab_corner_on','hm03_tab_corner_off','hm03_tab_tile_on','hm03_tab_tile_off','hm03_tab_r_on-off','hm03_tab_r_off-on','hm03_tab_r_on','hm03_tab_r_off','hm03_tab_write_on','hm03_tab_write_off','hm03_tab_rb','msn9_message']
backgrounds={'hm03_folder_online_on':'#bed8ee','hm03_sort_dn_on':'#5f9fd4','msn9_message':'#e2ebf6'}
for name in names:
    source=src/(name+'.gif')
    # Banner extensions are newly recovered from the original MAR's img/ folder.
    if not source.exists() and name.startswith('hm03_ban_l_'):
        source=src/'img'/(name.removeprefix('hm03_')+'.gif')
    im=Image.open(source).convert('RGBA')
    rgb=Image.new('RGB',im.size,backgrounds.get(name,'white'));rgb.paste(im,mask=im.getchannel('A'))
    out=dst/(name+'.gif'); rgb.quantize(colors=256).save(out,format='GIF',interlace=False)
    assert out.read_bytes()[:6]==b'GIF87a',out
print('Converted',len(names),'mail images to shared, noninterlaced GIF87a')
