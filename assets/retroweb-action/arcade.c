/* RetroWeb Action Arcade - original DOS BBS door, MIT license.
 * Freestanding 386 real mode, GNU GCC -m16. Uses COM1 and ANSI terminal.
 * No libc, no FOSSIL, no direct video writes. */
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef signed short i16;
#define W 20
#define H 18
#define CELLS (W*H)
static u16 seed;
static char caller[24] = "Guest";
static u8 dropbuf[1024];
static const char drop_name[]="DORINFO1.DEF";
static const char score_name[]="ACTION.DAT";
struct rec { u16 score; char name[24]; } __attribute__((packed));
struct scores { char magic[4]; struct rec snake,blocks,race; } __attribute__((packed));
static struct scores scores = {{'R','W','A','2'},{0,""},{0,""},{0,""}};
static u8 score_read[sizeof(struct scores)];
static int score_ok = 1;
static u8 frame[CELLS], previous[CELLS];
static int frame_width, last_hud = -1, escape_state;
static u32 last_time;
static u8 board[CELLS];
static u8 sx[CELLS], sy[CELLS];
static int slen, sdir, snext, foodx, foody;
static int px,py,piece,rot;
static u16 points;
static int paused;
static const u8 shapes[7][8] = {
  {0,1,1,1,2,1,3,1}, /* I */
  {1,0,2,0,1,1,2,1}, /* O */
  {1,0,0,1,1,1,2,1}, /* T */
  {1,0,2,0,0,1,1,1}, /* S */
  {0,0,1,0,1,1,2,1}, /* Z */
  {0,0,0,1,1,1,2,1}, /* J */
  {2,0,0,1,1,1,2,1}  /* L */
};
static u8 in8(u16 p) { u8 v; __asm__ volatile("inb %w1,%0":"=a"(v):"d"(p)); return v; }
static void out8(u16 p,u8 v) { __asm__ volatile("outb %0,%w1"::"a"(v),"d"(p)); }
static void serial_init(void) {
 out8(0x3f9,0);out8(0x3fb,0x80);out8(0x3f8,3);out8(0x3f9,0);
 out8(0x3fb,3);out8(0x3fa,0xc7);out8(0x3fc,0x0b);
}
static void put(u8 c) {
 unsigned n;while(!(in8(0x3fd)&0x20)){} out8(0x3f8,c);
 for(n=0;n<700;n++) __asm__ volatile("" ::: "memory");
}
static void text(const char *s) { while(*s)put((u8)*s++); }
static void num(unsigned v) { char b[6];int n=0; do{b[n++]=(char)('0'+v%10);v/=10;}while(v&&n<6);while(n)put(b[--n]); }
static void pos(int row,int col) { text("\033[");num(row);put(';');num(col);put('H'); }
static void cls(void) { text("\033[0m\033[2J\033[H"); }
static u32 ticks(void) { u16 a=0,c,d; __asm__ volatile("int $0x1a":"+a"(a),"=c"(c),"=d"(d)::"cc","memory");return ((u32)c<<16)|d; }
static int randomn(int n) { seed=(u16)(seed*25173u+13849u);return ((u32)seed*n)>>16; }
/* DOS functions use DS:DX. */
static int dos(u16 a,u16 b,u16 c,u16 d,u16 *result) {
 u8 failed;
 __asm__ volatile("int $0x21\n\tsetc %0":"=qm"(failed),"+a"(a),"+b"(b),"+c"(c),"+d"(d)::"cc","memory");
 *result=a;return failed?-1:0;
}
static u16 off(const void *p) { return (u16)(u32)p; }
static void load_caller(void) {
 u16 h,n,unused;int i,line=1,k=0;
 if(dos(0x3d00,0,0,off(drop_name),&h))return;
 if(dos(0x3f00,h,sizeof(dropbuf),off(dropbuf),&n)){dos(0x3e00,h,0,0,&unused);return;}
 dos(0x3e00,h,0,0,&unused);caller[0]=0;
 for(i=0;i<n;i++) {
  int c=dropbuf[i];if(c=='\r')continue;
  if(c=='\n'){if(line==7&&k>0&&k<22)caller[k++]=' ';line++;if(line>8)break;continue;}
  if((line==7||line==8)&&c>=32&&c<=126&&k<22)caller[k++]=(char)c;
 }
 if(k&&caller[k-1]==' ')k--;
 caller[k]=0;
 if(!k){caller[0]='G';caller[1]='u';caller[2]='e';caller[3]='s';caller[4]='t';caller[5]=0;}
}
static void load_scores(void) {
 u16 h,n,u;int i;
 if(dos(0x3d00,0,0,off(score_name),&h)){if(h!=2)score_ok=0;return;}
 if(dos(0x3f00,h,sizeof(score_read),off(score_read),&n)){dos(0x3e00,h,0,0,&u);score_ok=0;return;}
 dos(0x3e00,h,0,0,&u);
 if(n!=sizeof(score_read)||score_read[0]!='R'||score_read[1]!='W'||score_read[2]!='A'||score_read[3]!='2'){score_ok=0;return;}
 for(i=0;i<(int)sizeof(scores);i++)((u8*)&scores)[i]=score_read[i];
 scores.snake.name[23]=scores.blocks.name[23]=scores.race.name[23]=0;
}
static int save_scores(void) {
 u16 h,n,u;if(!score_ok)return 0;
 if(dos(0x3c00,0,0,off(score_name),&h)){score_ok=0;return 0;}
 if(dos(0x4000,h,sizeof(scores),off(&scores),&n)||n!=sizeof(scores)){dos(0x3e00,h,0,0,&u);score_ok=0;return 0;}
 if(dos(0x3e00,h,0,0,&u)){score_ok=0;return 0;}return 1;
}
/* Nonblocking ANSI arrow or WASD input. */
static int key(void) {
 u8 c;if(!(in8(0x3fd)&1))return 0;c=in8(0x3f8);
 if(escape_state==1){escape_state=(c=='['||c=='O')?2:0;return 0;}
 if(escape_state==2){escape_state=0;if(c=='A')return 'W';if(c=='B')return 'S';if(c=='C')return 'D';if(c=='D')return 'A';return 0;}
 if(c==27){escape_state=1;return 0;}
 if(c>='a'&&c<='z')c-=32;
 return c;
}
static int wait_key(void) { int k; do{k=key();}while(!k);return k; }
static void draw_screen(const char *title,int width,const char *instructions) {
 int y,x;frame_width=width;last_hud=-1;paused=0;escape_state=0;
 for(x=0;x<CELLS;x++)frame[x]=previous[x]=0;
 cls();text("\033[?25l");text(title);text("\r\n+");
 for(x=0;x<width*2;x++)put('-');
 text("+\r\n");
 for(y=0;y<H;y++){put('|');for(x=0;x<width*2;x++)put(' ');text("|\r\n");}
 put('+');for(x=0;x<width*2;x++)put('-');text("+\r\n");text("Score: 0\r\n");text(instructions);
}
static void clear_frame(void){int i;for(i=0;i<CELLS;i++)frame[i]=0;}
static void render(int score) {
 int x,y,i;static const char *tile[]={"  ","[]","@@","<>","XX","||"};
 for(y=0;y<H;y++)for(x=0;x<frame_width;x++){
  i=y*W+x;if(frame[i]!=previous[i]){pos(y+3,x*2+2);text(tile[frame[i]]);previous[i]=frame[i];}
 }
 if(last_hud!=score){pos(22,1);text("Score: ");num(score);text("\033[K");last_hud=score;}
}
static void pause_key(void) {
 paused=!paused;pos(22,20);text(paused?"PAUSED  ":"        ");last_time=ticks();
}
static void copy_name(char *d) {int i;for(i=0;i<24;i++)d[i]=caller[i];d[23]=0;}
static void record(struct rec *r,int value) {
 int was_new=value>r->score;
 cls();text("\033[?25h");text("Round over. Score: ");num(value);text("\r\n");
 if(was_new){r->score=(u16)value;copy_name(r->name);text("New high score! ");if(save_scores())text("Saved.\r\n");else text("WARNING: score could not be saved.\r\n");}
 else text("High score: "),num(r->score),text("\r\n");
 text("Press any key to return to the arcade.");
 while(in8(0x3fd)&1)(void)in8(0x3f8);
 (void)wait_key();
}
static void score_board(void){
 cls();text("--- HIGH SCORES ---\r\nSnake: ");num(scores.snake.score);if(scores.snake.score){text(" by ");text(scores.snake.name);}
 text("\r\nBlocks: ");num(scores.blocks.score);if(scores.blocks.score){text(" by ");text(scores.blocks.name);}
 text("\r\nRoad Dodge: ");num(scores.race.score);if(scores.race.score){text(" by ");text(scores.race.name);}
 if(!score_ok)text("\r\nWARNING: score file unreadable; it will not be overwritten.");
 text("\r\n\r\nPress any key to return.");while(in8(0x3fd)&1)(void)in8(0x3f8);(void)wait_key();
}
/* Snake: 20x18 cells, 10 points per food, no reverse into self. */
static void food(void){
 int i,tries=0,used;do{foodx=randomn(W);foody=randomn(H);used=0;for(i=0;i<slen;i++)if(sx[i]==foodx&&sy[i]==foody)used=1;tries++;}while(used&&tries<1000);
 if(used)for(foody=0;foody<H;foody++)for(foodx=0;foodx<W;foodx++){used=0;for(i=0;i<slen;i++)if(sx[i]==foodx&&sy[i]==foody)used=1;if(!used)return;}
}
static void snake_render(void){int i;clear_frame();frame[foody*W+foodx]=3;for(i=slen-1;i>=0;i--)frame[sy[i]*W+sx[i]]=(i==0?2:1);render(points);}
/* Returns 0 on collision, 1 after a move, 2 when the board is full. */
static int snake_step(void){
 int i,nx=sx[0]+(sdir==1)-(sdir==3),ny=sy[0]+(sdir==2)-(sdir==0),grow;
 if(nx<0||nx>=W||ny<0||ny>=H)return 0;
 grow=nx==foodx&&ny==foody;
 for(i=0;i<slen-(grow?0:1);i++)if(sx[i]==nx&&sy[i]==ny)return 0;
 if(grow&&slen<CELLS)slen++;
 for(i=slen-1;i>0;i--){sx[i]=sx[i-1];sy[i]=sy[i-1];}
 sx[0]=(u8)nx;sy[0]=(u8)ny;
 if(grow){points+=10;if(slen==CELLS)return 2;food();}
 return 1;
}
static void snake(void){
 int k,desired,step;slen=3;sx[0]=8;sx[1]=7;sx[2]=6;sy[0]=sy[1]=sy[2]=9;sdir=snext=1;points=0;food();
 draw_screen("SNAKE - Eat <>. Avoid walls and your tail.",W,"Arrows/WASD: steer   P: pause   Q: finish");snake_render();last_time=ticks();
 for(;;){
  k=key();if(k=='Q')break;if(k=='P'){pause_key();continue;}
  desired=-1;if(k=='W')desired=0;if(k=='D')desired=1;if(k=='S')desired=2;if(k=='A')desired=3;
  if(desired>=0&&((desired+2)&3)!=sdir)snext=desired;
  if(paused)continue;
  if((u32)(ticks()-last_time)<7)continue;
  last_time=ticks();sdir=snext;step=snake_step();if(!step)break;
  snake_render();if(step==2)break;
 }
 record(&scores.snake,points);
}
/* Falling blocks, rotation, line clears, hard drop; 1/lock + 100/line. */
static void block_coords(int p,int r,int i,int *x,int *y){int n,t;*x=shapes[p][i*2];*y=shapes[p][i*2+1];if(p==1)r=0;for(n=0;n<r;n++){t=*x;*x=3-*y;*y=t;}}
static int fits(int x,int y,int r){int i,bx,by;for(i=0;i<4;i++){block_coords(piece,r,i,&bx,&by);bx+=x;by+=y;if(bx<0||bx>=10||by<0||by>=H||board[by*W+bx])return 0;}return 1;}
static void blocks_render(void){int i,x,y;clear_frame();for(y=0;y<H;y++)for(x=0;x<10;x++)if(board[y*W+x])frame[y*W+x]=1;for(i=0;i<4;i++){block_coords(piece,rot,i,&x,&y);frame[(py+y)*W+px+x]=2;}render(points);}
static int lock_piece(void){
 int i,x,y,yy,full;for(i=0;i<4;i++){block_coords(piece,rot,i,&x,&y);board[(py+y)*W+px+x]=1;}
 if(points<65000)points++;
 for(y=H-1;y>=0;y--){full=1;for(x=0;x<10;x++)if(!board[y*W+x])full=0;if(full){for(yy=y;yy>0;yy--)for(x=0;x<10;x++)board[yy*W+x]=board[(yy-1)*W+x];for(x=0;x<10;x++)board[x]=0;if(points<64000)points+=100;y++;}}
 piece=randomn(7);rot=0;px=3;py=0;return fits(px,py,rot);
}
static void blocks(void){
 int i,k,alive=1;for(i=0;i<CELLS;i++)board[i]=0;points=0;piece=randomn(7);rot=0;px=3;py=0;
 draw_screen("BLOCKS - Complete horizontal lines.",10,"A/D: move  W: rotate  S: down  Space: drop  P: pause  Q: finish");blocks_render();last_time=ticks();
 while(alive){
  k=key();if(k=='Q')break;if(k=='P'){pause_key();continue;}if(paused)continue;
  if(k=='A'&&fits(px-1,py,rot)){px--;blocks_render();}
  if(k=='D'&&fits(px+1,py,rot)){px++;blocks_render();}
  if(k=='W'&&fits(px,py,(rot+1)&3)){rot=(rot+1)&3;blocks_render();}
  if(k=='S'){if(fits(px,py+1,rot))py++;else alive=lock_piece();if(alive)blocks_render();last_time=ticks();}
  if(k==' '){while(fits(px,py+1,rot))py++;alive=lock_piece();if(alive)blocks_render();last_time=ticks();}
  if((u32)(ticks()-last_time)>=12){last_time=ticks();if(fits(px,py+1,rot))py++;else alive=lock_piece();if(alive)blocks_render();}
 }
 record(&scores.blocks,points);
}
/* Road dodge: survive traffic; x position controlled left/right. */
static void road_render(int car){int i;clear_frame();for(i=0;i<CELLS;i++)if(board[i])frame[i]=4;frame[(H-1)*W+car]=5;render(points);}
static int road_step(int car,int round){
 int i;for(i=CELLS-1;i>=W;i--)board[i]=board[i-W];
 for(i=0;i<W;i++)board[i]=0;
 if(round%2==0)board[randomn(W)]=1;
 if(board[(H-1)*W+car])return 0;
 if(points<65535)points++;
 return 1;
}
static void road(void){
 int i,k,car=W/2,round=0,delay;for(i=0;i<CELLS;i++)board[i]=0;points=0;
 draw_screen("ROAD DODGE - Steer || around falling XX traffic.",W,"Left/Right or A/D: steer   P: pause   Q: finish");road_render(car);last_time=ticks();
 for(;;){
  k=key();if(k=='Q')break;if(k=='P'){pause_key();continue;}if(paused)continue;
  if(k=='A'&&car>0){car--;if(board[(H-1)*W+car])break;road_render(car);}
  if(k=='D'&&car<W-1){car++;if(board[(H-1)*W+car])break;road_render(car);}
  delay=points>=100?3:points>=40?5:7;if((u32)(ticks()-last_time)<(u32)delay)continue;last_time=ticks();
  round++;if(!road_step(car,round))break;road_render(car);
 }
 record(&scores.race,points);
}
void app_main(void) {
 int k;serial_init();seed=(u16)ticks()^0xb53d;load_caller();load_scores();
 for(;;){cls();text("\033[?25h+---------------------------------------+\r\n|       RETROWEB ACTION ARCADE          |\r\n+---------------------------------------+\r\nWelcome, ");text(caller);
  text("!\r\n\r\n[1] Snake     [2] Blocks     [3] Road Dodge\r\n[S] High scores              [Q] Return to BBS\r\n\r\nANSI terminal required. Arrows or WASD.\r\nChoice: ");
  k=wait_key();if(k=='1')snake();else if(k=='2')blocks();else if(k=='3')road();else if(k=='S')score_board();else if(k=='Q'){text("Q\r\nReturning to RetroWeb BBS.\r\n");return;}
 }
}
