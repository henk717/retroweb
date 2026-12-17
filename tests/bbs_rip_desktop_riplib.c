/* Optional independent RIP parser check. RIPterm itself interprets $BEEP$ and ^M.
 * cc -I$RIPLIB/include -I$RIPLIB/fonts -I$RIPLIB/icons tests/bbs_rip_desktop_riplib.c $RIPLIB_BUILD/libriplib.a -lm -o rip-desktop-check
 * ./rip-desktop-check assets/bbs-desktop/main.rip
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include "drawing.h"
#include "ripscrip.h"
static uint8_t fb[640*400]; static uint16_t pal[256]; static char tx[512]; static int tx_len;
void palette_write_rgb565(uint8_t i,uint16_t v){pal[i]=v;}
uint16_t palette_read_rgb565(uint8_t i){return pal[i];}
void riplib_host_tx(const char *b,int n){if(n>0 && tx_len+n<(int)sizeof(tx)){memcpy(tx+tx_len,b,n);tx_len+=n;}}
int main(int argc,char **argv){
 if(argc!=2)return 2; rip_state_t *s=calloc(1,sizeof(*s));comp_context_t c={.target=fb};
 if(!s)return 2;draw_init(fb,640,640,400);rip_init_first(s);
 FILE *f=fopen(argv[1],"rb");if(!f)return 2;int ch;while((ch=fgetc(f))!=EOF)rip_process(s,&c,(uint8_t)ch);fclose(f);
 const char *keys="RPDFNCAVIG";
 if(s->num_mouse_regions!=10){fprintf(stderr,"expected 10 regions, got %u\n",s->num_mouse_regions);return 1;}
 for(int i=0;i<10;i++){
  rip_mouse_region_t *r=&s->mouse_regions[i];if(!r->active||r->x0>=r->x1||r->y0>=r->y1)return 1;
  tx_len=0;rip_mouse_event_state(s,(r->x0+r->x1)/2,(r->y0+r->y1)/2,1);rip_mouse_event_state(s,(r->x0+r->x1)/2,(r->y0+r->y1)/2,0);
  char expected[16];int len=snprintf(expected,sizeof(expected),"$BEEP$%c^M",keys[i]);
  if(tx_len<len || memcmp(tx,expected,(size_t)len)){fprintf(stderr,"wrong button %d\n",i);return 1;}
 }
 puts("PASS: desktop RIP parsed and all 10 mouse fields map to the intended commands");free(s);return 0;
}
