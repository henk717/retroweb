//! Approximate 1999 dial-up link, not a measurement of any particular ISP.
//! Directional serialization, FIFO queuing, bounded queue, small jitter and
//! occasional corrected-error stalls. The remote Internet adds its own delay.
use std::collections::VecDeque;
use std::time::{Duration,Instant};
use crate::throttle::ModemProfile;

#[derive(Clone,Copy,Debug)]
pub(crate) struct LinkProfile { pub up_bps:u32, pub down_bps:u32, pub one_way_ms:u32, pub jitter_ms:u32, pub retry_per_10000:u32, pub retry_ms:u32 }
impl LinkProfile {
 pub fn for_modem(p:ModemProfile)->Option<Self> {
  // Rates are *effective payload* bits/s, allowing modest framing overhead;
  // V.90 upload uses V.34. Numbers are modeling assumptions, not measured NL percentiles.
  match p {
   ModemProfile::Unlimited=>None,
   ModemProfile::Isdn128k=>Some(Self{up_bps:128000,down_bps:128000,one_way_ms:12,jitter_ms:2,retry_per_10000:0,retry_ms:0}),
   ModemProfile::V90_56k=>Some(Self{up_bps:32000,down_bps:46400,one_way_ms:45,jitter_ms:6,retry_per_10000:50,retry_ms:90}),
   ModemProfile::V34_33k=>Some(Self{up_bps:32800,down_bps:32800,one_way_ms:48,jitter_ms:7,retry_per_10000:50,retry_ms:100}),
   ModemProfile::V34_28k=>Some(Self{up_bps:28000,down_bps:28000,one_way_ms:50,jitter_ms:8,retry_per_10000:50,retry_ms:110}),
   ModemProfile::V32_14k=>Some(Self{up_bps:14000,down_bps:14000,one_way_ms:55,jitter_ms:9,retry_per_10000:50,retry_ms:140}),
   ModemProfile::Bell9600=>Some(Self{up_bps:9200,down_bps:9200,one_way_ms:60,jitter_ms:10,retry_per_10000:50,retry_ms:170}),
  }
 }
}
const MAX_QUEUED_BYTES:usize=16*1024;
pub(crate) struct LinkQueue { queued:VecDeque<(Instant,Vec<u8>,bool)>, queued_data_bytes:usize, wire_free:Option<Instant>, last_data_due:Option<Instant>, rng:u64 }
impl LinkQueue {
 pub fn new(seed:u64)->Self {Self{queued:VecDeque::new(),queued_data_bytes:0,wire_free:None,last_data_due:None,rng:seed.max(1)}}
 fn random(&mut self)->u64 {let mut x=self.rng;x^=x<<13;x^=x>>7;x^=x<<17;self.rng=x;x}
 /// `data` is an IPv4 PPP frame. Control packets bypass impairment so LCP
 /// negotiation and hangup are not starved by a full simulated data queue.
 pub fn push(&mut self,frame:Vec<u8>,now:Instant,profile:Option<LinkProfile>,data:bool)->bool {
  if profile.is_none() {self.queued.push_back((now,frame,false));return true;}
  if !data {let at=self.queued.iter().position(|(_,_,is_data)|*is_data).unwrap_or(self.queued.len());self.queued.insert(at,(now,frame,false));return true;}
  let p=profile.unwrap();
  if self.queued_data_bytes.saturating_add(frame.len())>MAX_QUEUED_BYTES {return false;}
  let rate=p.up_bps; // Caller swaps up/down for the receiving direction.
  let ns=((frame.len() as u128)*8_000_000_000u128/u128::from(rate)).min(u128::from(u64::MAX)) as u64;
  let start=self.wire_free.unwrap_or(now).max(now);
  let mut end=start+Duration::from_nanos(ns);
  if p.retry_per_10000>0 && self.random()%10000 < u64::from(p.retry_per_10000) {
   // Model a corrected link error as a pause, not an IP packet drop.
   end+=Duration::from_millis(u64::from(p.retry_ms));
  }
  self.wire_free=Some(end);
  let fixed=p.one_way_ms;
  let jitter=if p.jitter_ms==0 {0i64} else {(self.random()%(u64::from(p.jitter_ms)*2+1)) as i64-i64::from(p.jitter_ms)};
  let delay=(i64::from(fixed)+jitter).max(0) as u64;
  let mut due=end+Duration::from_millis(delay);
  if let Some(previous)=self.last_data_due {due=due.max(previous);}
  self.last_data_due=Some(due);self.queued_data_bytes+=frame.len();self.queued.push_back((due,frame,true));true
 }
 pub fn take_ready(&mut self,now:Instant)->Vec<u8> {
  let mut out=Vec::new();
  while self.queued.front().is_some_and(|(due,_,_)|*due<=now) {
   let (_,mut frame,data)=self.queued.pop_front().unwrap();if data {self.queued_data_bytes-=frame.len();}out.extend_from_slice(&frame);if !data {crate::modem_secret::wipe(&mut frame);}
  }
  out
 }
}
impl Drop for LinkQueue {
 fn drop(&mut self) { for (_,frame,data) in &mut self.queued { if !*data {crate::modem_secret::wipe(frame);} } }
}
#[cfg(test)] mod tests {
 use super::*;
 #[test] fn profiles_are_asymmetric_and_distinct(){let v=LinkProfile::for_modem(ModemProfile::V90_56k).unwrap();assert_eq!((v.up_bps,v.down_bps),(32000,46400));assert!(LinkProfile::for_modem(ModemProfile::Unlimited).is_none());assert!(LinkProfile::for_modem(ModemProfile::V32_14k).unwrap().down_bps<v.down_bps);}
 #[test] fn serialization_order_and_queue_overflow(){
  let now=Instant::now();let mut q=LinkQueue::new(9);let p=LinkProfile{up_bps:8000,down_bps:8000,one_way_ms:50,jitter_ms:0,retry_per_10000:0,retry_ms:0};
  assert!(q.push(vec![1;100],now,Some(p),true));assert!(q.push(vec![2;100],now,Some(p),true));
  assert_eq!(q.take_ready(now+Duration::from_millis(149)).len(),0);assert_eq!(q.take_ready(now+Duration::from_millis(150)),vec![1;100]);assert_eq!(q.take_ready(now+Duration::from_millis(250)),vec![2;100]);
  for _ in 0..16 {assert!(q.push(vec![3;1024],now,Some(p),true));}assert!(!q.push(vec![4],now,Some(p),true));
  assert!(q.push(vec![7],now,Some(p),false));assert_eq!(q.take_ready(now),vec![7]);
 }
 #[test] fn jitter_and_corrected_errors_change_delay_without_losing_data(){
  let now=Instant::now();let mut p=LinkProfile::for_modem(ModemProfile::V90_56k).unwrap();p.retry_per_10000=10000;
  let mut q=LinkQueue::new(42);for i in 0..8 {assert!(q.push(vec![i;50],now,Some(p),true));}
  assert!(q.take_ready(now+Duration::from_millis(100)).is_empty());let v=q.take_ready(now+Duration::from_secs(3));assert_eq!(v.len(),400);for i in 0..8 {assert!(v[i*50..(i+1)*50].iter().all(|&x|x==i as u8));}
 }
 #[test] fn healthy_idle_has_nonconstant_jitter_and_no_random_loss(){
  let base=Instant::now();let p=LinkProfile::for_modem(ModemProfile::V90_56k).unwrap();let mut q=LinkQueue::new(2026);let mut delays=Vec::new();
  for i in 0..200u64 {let now=base+Duration::from_secs(i);assert!(q.push(vec![42;64],now,Some(p),true));let due=q.queued.back().unwrap().0;delays.push(due.duration_since(now).as_millis());assert_eq!(q.take_ready(due),vec![42;64]);}
  let min=*delays.iter().min().unwrap();let max=*delays.iter().max().unwrap();assert!(max>min,"no variation: {min}..{max}");
 }
 #[test] fn unshaped_frames_remain_in_order(){let now=Instant::now();let mut q=LinkQueue::new(4);q.push(vec![1],now,None,true);q.push(vec![2],now,None,true);q.push(vec![3],now,None,false);assert_eq!(q.take_ready(now),vec![1,2,3]);}
}
