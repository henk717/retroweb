use super::Link;
use flate2::{write::DeflateEncoder,read::DeflateDecoder,Compression};
use std::{collections::VecDeque,io::{Read,Write}};
const BLOCK:usize=4096;
const LIMIT:usize=65536;
pub(super) struct Stream{input:VecDeque<u8>,wire:VecDeque<u8>,rx:Vec<u8>,failed:bool}
impl Stream{
 pub(super) fn new()->Self{Self{input:VecDeque::new(),wire:VecDeque::new(),rx:Vec::new(),failed:false}}
 pub(super) fn queue(&mut self,b:&[u8])->usize{if self.failed{return 0;}let n=b.len().min(LIMIT-self.input.len());self.input.extend(&b[..n]);n}
 pub(super) fn feed(&mut self,link:&mut Link){
  while !self.failed{
   if self.wire.is_empty(){if self.input.is_empty(){break;}let n=BLOCK.min(self.input.len());let raw:Vec<u8>=self.input.drain(..n).collect();let mut e=DeflateEncoder::new(Vec::new(),Compression::fast());let compressed=e.write_all(&raw).and_then(|_|e.finish()).ok();let (kind,payload)=match compressed{Some(c) if c.len()<raw.len()=>(1,c),_=>(0,raw)};self.wire.push_back(kind);self.wire.extend((payload.len() as u16).to_le_bytes());self.wire.extend((n as u16).to_le_bytes());self.wire.extend(payload);}
   let n=link.queue(self.wire.make_contiguous());self.wire.drain(..n);if !self.wire.is_empty(){break;}
  }
 }
 pub(super) fn receive(&mut self,b:&[u8])->Vec<u8>{
  if self.failed{return Vec::new();}self.rx.extend(b);let mut out=Vec::new();let mut pos=0;
  while self.rx.len()-pos>=5{let h=&self.rx[pos..];let kind=h[0];let n=u16::from_le_bytes([h[1],h[2]]) as usize;let raw=u16::from_le_bytes([h[3],h[4]]) as usize;if n==0||n>BLOCK||raw==0||raw>BLOCK||kind>1||(kind==0&&n!=raw){self.failed=true;break;}if h.len()<5+n{break;}let payload=&h[5..5+n];if kind==0{out.extend(payload);}else{let mut decoded=Vec::new();if DeflateDecoder::new(payload).take((raw+1) as u64).read_to_end(&mut decoded).is_err()||decoded.len()!=raw{self.failed=true;break;}out.extend(decoded);}pos+=5+n;}
  self.rx.drain(..pos);if self.failed{self.rx.clear();}out
 }
 pub(super) fn failed(&self)->bool{self.failed}
}
