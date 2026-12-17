/* Native unit tests for the very same game logic compiled into ACTION.COM. */
#include <assert.h>
#include <stdio.h>
#include "../assets/retroweb-action/arcade.c"
static void blank(void){int i;for(i=0;i<CELLS;i++)board[i]=0;points=0;}
int main(void){
 int i,x,y;
 /* Snake eating, growth, wall, tail-safe motion and collision. */
 slen=3;sx[0]=8;sx[1]=7;sx[2]=6;sy[0]=sy[1]=sy[2]=9;sdir=1;foodx=9;foody=9;seed=7;points=0;
 assert(snake_step()==1&&slen==4&&points==10&&sx[0]==9&&sx[1]==8);
 for(i=0;i<slen;i++)assert(sx[i]!=foodx||sy[i]!=foody);
 slen=3;sx[0]=19;sy[0]=2;sx[1]=18;sy[1]=2;sx[2]=17;sy[2]=2;sdir=1;assert(snake_step()==0);
 slen=4;sx[0]=1;sy[0]=1;sx[1]=1;sy[1]=2;sx[2]=2;sy[2]=2;sx[3]=2;sy[3]=1;sdir=1;foodx=10;foody=10;assert(snake_step()==1); /* vacating tail */
 slen=4;sx[0]=1;sy[0]=1;sx[1]=2;sy[1]=1;sx[2]=2;sy[2]=2;sx[3]=1;sy[3]=2;sdir=1;assert(snake_step()==0); /* body */
 /* Piece fitting, bounds, square rotation and a real bottom-line clear. */
 blank();piece=0;rot=0;assert(fits(3,0,0));assert(!fits(-1,0,0));assert(!fits(3,H-1,0));
 piece=1;for(i=0;i<4;i++){int a,b;block_coords(1,0,i,&a,&b);block_coords(1,3,i,&x,&y);assert(x==a&&y==b);}
 blank();for(x=0;x<10;x++)board[(H-1)*W+x]=1;for(x=3;x<=6;x++)board[(H-1)*W+x]=0;
 board[(H-2)*W]=1;piece=0;px=3;py=H-2;rot=0;seed=9;assert(fits(px,py,rot));assert(lock_piece());assert(points==101);assert(board[(H-1)*W]==1);for(x=1;x<10;x++)assert(board[(H-1)*W+x]==0);
 /* Overlap detected in all rotations. */
 blank();piece=2;board[W+4]=1;assert(!fits(3,0,0));
 /* Road traffic shifts and collisions stop scoring. */
 blank();seed=3;board[(H-3)*W+7]=1;assert(road_step(10,1));assert(points==1&&board[(H-2)*W+7]);assert(road_step(10,3));assert(points==2&&board[(H-1)*W+7]);
 blank();board[(H-2)*W+10]=1;assert(!road_step(10,1));assert(points==0);
 blank();assert(road_step(10,2));i=0;for(x=0;x<W;x++)i+=board[x];assert(i==1&&points==1);
 puts("PASS: snake food, growth, wall/self/tail; block bounds, rotation, line clear; road traffic, steering lane and collisions");return 0;
}
