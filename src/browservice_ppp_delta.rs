//! Routed PPP image updates. One dynamically sized region or one whole frame,
//! with an immutable pending update and an acknowledged display baseline.
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use image::{ImageFormat, RgbImage, codecs::jpeg::JpegEncoder};

const MAX_PIXELS:u64=1920*1200;
// If the bounding rectangle covers at least 40% of the screen, use the
// original full JPEG rather than creating a large regional JPEG.
const FULL_AREA_PERCENT:u64=40;
static NEXT_BATCH:AtomicU64=AtomicU64::new(1);

#[derive(Clone)]
pub struct Tile { pub x:u32, pub y:u32, pub w:u32, pub h:u32, pub full:bool, pub jpeg:Vec<u8> }
pub struct Batch { pub id:u64, pub tiles:Vec<Tile>, next_base:RgbImage }
pub struct Stream { base:RgbImage, pub batch:Option<Batch> }
#[derive(Default)]
pub struct Streams { map:HashMap<String,Stream> }

fn decode(bytes:&[u8])->Option<RgbImage> {
 let im=image::load_from_memory_with_format(bytes,ImageFormat::Jpeg).ok()?;
 if u64::from(im.width())*u64::from(im.height())>MAX_PIXELS { return None; }
 Some(im.to_rgb8())
}
// Only qualify blocks with several visibly different pixels. These blocks are
// used for noise rejection while measuring a single bounding rectangle; they
// are never sent as separate image requests.
fn changed_rect(base:&RgbImage,next:&RgbImage)->Option<(u32,u32,u32,u32)> {
 let (w,h)=base.dimensions();let (mut minx,mut miny,mut maxx,mut maxy)=(w,h,0,0);let mut total=0u32;
 for by in (0..h).step_by(8) {for bx in (0..w).step_by(8) {
  let mut n=0u32;let(mut lx,mut ly,mut rx,mut ry)=(w,h,0,0);
  for y in by..(by+8).min(h) {for x in bx..(bx+8).min(w) {
   let a=base.get_pixel(x,y).0;let b=next.get_pixel(x,y).0;
   let d=(i32::from(a[0])-i32::from(b[0])).abs()+(i32::from(a[1])-i32::from(b[1])).abs()+(i32::from(a[2])-i32::from(b[2])).abs();
   if d>=36 {n+=1;lx=lx.min(x);ly=ly.min(y);rx=rx.max(x);ry=ry.max(y);}
  }}
  if n>=3 {total+=n;minx=minx.min(lx);miny=miny.min(ly);maxx=maxx.max(rx);maxy=maxy.max(ry);}
 }}
 if total<6 {return None}
 // Include an eight-pixel margin and align to JPEG block boundaries.
 let x=(minx/8*8).saturating_sub(8);let y=(miny/8*8).saturating_sub(8);
 let right=((maxx.saturating_add(16)/8)*8).min(w);let bottom=((maxy.saturating_add(16)/8)*8).min(h);
 Some((x,y,right-x,bottom-y))
}
impl Streams {
 pub fn reset(&mut self,id:&str,jpeg:&[u8])->bool {
  let Some(base)=decode(jpeg) else{return false};
  if id.is_empty() || id.len()>128 {return false}
  if self.map.len()>=8 && !self.map.contains_key(id) {self.map.clear();}
  self.map.insert(id.to_owned(),Stream{base,batch:None});true
 }
 pub fn tile(&self,id:&str,batch:u64,index:usize)->Option<Vec<u8>> {
  let b=self.map.get(id)?.batch.as_ref()?;
  if b.id!=batch {return None} Some(b.tiles.get(index)?.jpeg.clone())
 }
 pub fn update(&mut self,id:&str,ack:u64,abort:u64,mask:u32,jpeg:&[u8],cover:Option<(u32,u32,u32,u32)>)->Option<(u64,Vec<Tile>)> {
  let stream=self.map.get_mut(id)?;
  if stream.batch.as_ref().is_some_and(|b| b.id==abort && abort!=0) {
   let b=stream.batch.take().unwrap();
   for (i,tile) in b.tiles.iter().enumerate() {
    if mask & (1u32<<i) != 0 {
     let patch=image::imageops::crop_imm(&b.next_base,tile.x,tile.y,tile.w,tile.h).to_image();
     image::imageops::replace(&mut stream.base,&patch,i64::from(tile.x),i64::from(tile.y));
    }
   }
  }
  if stream.batch.as_ref().is_some_and(|b| b.id==ack && ack!=0) {stream.base=stream.batch.take().unwrap().next_base;}
  if let Some(b)=stream.batch.as_ref() {return Some((b.id,b.tiles.clone()));}
  let next=decode(jpeg)?;if next.dimensions()!=stream.base.dimensions(){return None}
  let Some((mut x,mut y,mut w,mut h))=changed_rect(&stream.base,&next) else{return Some((0,Vec::new()))};
  let (screen_w,screen_h)=next.dimensions();
  // Replace the prior regional overlay with one rectangle that also covers it.
  // This keeps the old IE DOM bounded and prevents overlapping images from
  // exposing stale pixels, without requiring client-side image compositing.
  if let Some((cx,cy,cw,ch))=cover {
   if cw>0 && ch>0 && cx<screen_w && cy<screen_h && cx.saturating_add(cw)<=screen_w && cy.saturating_add(ch)<=screen_h {
    let right=(x+w).max(cx+cw);let bottom=(y+h).max(cy+ch);
    x=x.min(cx);y=y.min(cy);w=right-x;h=bottom-y;
   }
  }
  let large=u64::from(w)*u64::from(h)*100>=u64::from(screen_w)*u64::from(screen_h)*FULL_AREA_PERCENT;
  let mut full=large;let mut region=Vec::new();
  if !full {
   let patch=image::imageops::crop_imm(&next,x,y,w,h).to_image();
   JpegEncoder::new_with_quality(Cursor::new(&mut region),82).encode_image(&patch).ok()?;
   if region.len().saturating_mul(100)>=jpeg.len().saturating_mul(85) {full=true;}
  }
  let (tile,base)=if full {
   (Tile{x:0,y:0,w:screen_w,h:screen_h,full:true,jpeg:jpeg.to_vec()},next)
  } else {
   let patch=image::imageops::crop_imm(&next,x,y,w,h).to_image();let mut base=stream.base.clone();
   image::imageops::replace(&mut base,&patch,i64::from(x),i64::from(y));
   (Tile{x,y,w,h,full:false,jpeg:region},base)
  };
  let id=NEXT_BATCH.fetch_add(1,Ordering::Relaxed);let tiles=vec![tile];
  stream.batch=Some(Batch{id,tiles:tiles.clone(),next_base:base});Some((id,tiles))
 }
}

#[cfg(test)] mod tests {
 use super::*;
 fn jpg(im:&RgbImage)->Vec<u8>{let mut out=vec![];JpegEncoder::new_with_quality(&mut out,82).encode_image(im).unwrap();out}
 fn image()->RgbImage {let mut a=RgbImage::new(640,480);for (x,y,p) in a.enumerate_pixels_mut(){*p=image::Rgb([((x*37+y*17)%256) as u8,((x*13+y*29)%256) as u8,((x*7+y*41)%256) as u8]);}a}
 #[test] fn small_change_one_region_and_ack() {
  let mut s=Streams::default();let a=image();assert!(s.reset("s",&jpg(&a)));
  assert_eq!(s.update("s",0,0,0,&jpg(&a),None).unwrap().1.len(),0);
  let mut b=a.clone();for y in 121..143 {for x in 171..193 {b.put_pixel(x,y,image::Rgb([255,255,255]));}}
  let(id,r)=s.update("s",0,0,0,&jpg(&b),None).unwrap();assert_eq!(r.len(),1);assert!(!r[0].full);assert!(r[0].x<=171&&r[0].y<=121&&r[0].x+r[0].w>=193&&r[0].y+r[0].h>=143);
  assert!(s.tile("s",id,0).is_some());assert!(s.tile("s",id,1).is_none());assert_eq!(s.update("s",0,0,0,&jpg(&a),None).unwrap().0,id);
  assert!(s.update("s",id,0,0,&jpg(&b),None).unwrap().1.is_empty());
 }
 #[test] fn large_change_full_original_and_forced_refresh() {
  let mut s=Streams::default();let a=image();assert!(s.reset("s",&jpg(&a)));let mut b=a.clone();
  for y in 40..430 {for x in 80..560 {b.put_pixel(x,y,image::Rgb([200,50,70]));}}
  let bytes=jpg(&b);let(id,r)=s.update("s",0,0,0,&bytes,None).unwrap();assert_eq!(r.len(),1);assert!(r[0].full);assert_eq!(r[0].jpeg,bytes);assert_eq!((r[0].x,r[0].y,r[0].w,r[0].h),(0,0,640,480));
  let mut c=b.clone();for y in 15..40 {for x in 15..40 {c.put_pixel(x,y,image::Rgb([1,2,3]));}}
  let(_,r)=s.update("s",id,0,0,&jpg(&c),Some((0,0,640,480))).unwrap();assert_eq!(r.len(),1);assert!(r[0].full);
 }
 #[test] fn later_region_covers_previous_region_without_tiles() {
  let mut s=Streams::default();let a=image();assert!(s.reset("s",&jpg(&a)));let mut b=a.clone();
  for y in 100..120 {for x in 100..120 {b.put_pixel(x,y,image::Rgb([255,255,255]));}}
  let(id,r)=s.update("s",0,0,0,&jpg(&b),None).unwrap();assert!(!r[0].full);let prev=(r[0].x,r[0].y,r[0].w,r[0].h);
  let mut c=b.clone();for y in 140..155 {for x in 145..160 {c.put_pixel(x,y,image::Rgb([255,255,255]));}}
  let(_,r)=s.update("s",id,0,0,&jpg(&c),Some(prev)).unwrap();assert_eq!(r.len(),1);assert!(!r[0].full);
  assert!(r[0].x<=prev.0&&r[0].y<=prev.1&&r[0].x+r[0].w>=prev.0+prev.2&&r[0].y+r[0].h>=prev.1+prev.3);
 }
 #[test] fn aborted_region_and_reversion_remain_correct() {
  let mut s=Streams::default();let a=image();assert!(s.reset("s",&jpg(&a)));let mut b=a.clone();for y in 100..130 {for x in 100..130 {b.put_pixel(x,y,image::Rgb([0,0,0]));}}
  let(id,_)=s.update("s",0,0,0,&jpg(&b),None).unwrap();assert!(s.update("s",0,id,0,&jpg(&a),None).unwrap().1.is_empty());
  let(id,_)=s.update("s",0,0,0,&jpg(&b),None).unwrap();let(_,revert)=s.update("s",0,id,1,&jpg(&a),None).unwrap();assert_eq!(revert.len(),1);
 }
}
