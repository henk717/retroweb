pub(crate) mod adapter;
mod compression;
use std::collections::{BTreeMap,VecDeque};
const WINDOW:u32=32;
const BLOCK:usize=512;
const LIMIT:usize=65536;
fn crc(b:&[u8])->u32 { let mut c=!0u32; for &x in b { c^=x as u32; for _ in 0..8 { c=(c>>1)^(0xedb88320 & 0u32.wrapping_sub(c&1)); }} !c }
fn get(b:&[u8],i:usize)->u32{u32::from_le_bytes(b[i..i+4].try_into().unwrap())}
pub(crate) struct Link{session:u64,input:VecDeque<u8>,output:VecDeque<u8>,pending:BTreeMap<u32,(Vec<u8>,u64)>,received:BTreeMap<u32,Vec<u8>>,next:u32,base:u32,peer_base:u32,wire:VecDeque<u8>,#[cfg(test)] parser:Vec<u8>,#[cfg(test)] discard:bool,dirty:bool,retries:u64,bad:u64}
impl Link{
pub(crate) fn new()->Self{Self{session:0,input:VecDeque::new(),output:VecDeque::new(),pending:BTreeMap::new(),received:BTreeMap::new(),next:0,base:0,peer_base:0,wire:VecDeque::new(),#[cfg(test)] parser:Vec::new(),#[cfg(test)] discard:false,dirty:false,retries:0,bad:0}}
pub(crate) fn queue(&mut self,b:&[u8])->usize{let n=b.len().min(LIMIT-self.input.len());self.input.extend(&b[..n]);n}
pub(crate) fn drain(&mut self)->Vec<u8>{let o=self.output.drain(..).collect();self.deliver();o}
fn deliver(&mut self){while let Some(b)=self.received.get(&self.base){if self.output.len()+b.len()>LIMIT{break;}self.output.extend(self.received.remove(&self.base).unwrap());self.base+=1;self.dirty=true;}}
fn frame(&self,seq:u32,data:&[u8])->Vec<u8>{let mut b=vec![1];b.extend(seq.to_le_bytes());b.extend(self.base.to_le_bytes());let mut mask=0u32;for &s in self.received.keys(){if s>=self.base&&s-self.base<WINDOW{mask|=1<<(s-self.base);}}b.extend(mask.to_le_bytes());b.extend(self.session.to_le_bytes());b.extend(data);b.extend(crc(&b).to_le_bytes());pack(&b)}
pub(crate) fn send(&mut self,t:u64)->Vec<u8>{while self.wire.len()<160{let due=self.pending.iter().find(|(_,(_,last))|t.saturating_sub(*last)>=50).map(|(&s,_)|s);let packet=if let Some(s)=due{self.retries+=1;let p=self.frame(s,&self.pending[&s].0);self.pending.get_mut(&s).unwrap().1=t;p}else if self.next-self.peer_base<WINDOW&&!self.input.is_empty(){let s=self.next;self.next+=1;let n=BLOCK.min(self.input.len());let b:Vec<u8>=self.input.drain(..n).collect();let p=self.frame(s,&b);self.pending.insert(s,(b,t));p}else if self.dirty||(t%10==0&&self.wire.is_empty()){self.dirty=false;self.frame(u32::MAX,&[])}else{break;};self.dirty=false;self.wire.extend(packet);if self.wire.len()<160&&self.input.is_empty()&&due.is_none(){break;}}let mut o=Vec::with_capacity(160);for _ in 0..160{o.push(self.wire.pop_front().unwrap_or(129));}o}
fn accept(&mut self,b:&[u8]){if b.len()<25||b.len()>25+BLOCK||b[0]!=1||crc(&b[..b.len()-4])!=get(b,b.len()-4){self.bad+=1;return;}if b[13..21]!=self.session.to_le_bytes(){return;}let s=get(b,1);let ack=get(b,5);let mask=get(b,9);if ack>=self.peer_base&&ack<=self.next{self.peer_base=ack;self.pending.retain(|&k,_|k>=ack&&!(k-ack<WINDOW&&(mask&(1<<(k-ack)))!=0));}if s!=u32::MAX{self.dirty=true;if s>=self.base&&s-self.base<WINDOW&&b.len()>25{self.received.entry(s).or_insert_with(||b[21..b.len()-4].to_vec());self.deliver();}}}
#[cfg(test)]
pub(crate) fn recv(&mut self,b:&[u8]){for &x in b{if x==129{self.parser.clear();self.discard=false;continue;}if x==128{if !self.discard&&!self.parser.is_empty(){let p=std::mem::take(&mut self.parser);if let Some(d)=unpack(&p){self.accept(&d);}else{self.bad+=1;}}self.parser.clear();self.discard=false;}else if !self.discard{if self.parser.len()>=672{self.parser.clear();self.discard=true;self.bad+=1;}else{self.parser.push(x);}}}}
}
#[cfg(test)]
fn rng(s:&mut u32)->u32{*s^=*s<<13;*s^=*s>>17;*s^=*s<<5;*s}
#[cfg(test)]
fn disturb(mut b:Vec<u8>,t:u64,mode:u32,r:&mut u32)->Vec<u8>{if mode==0{return b;}if mode==4&&(200..450).contains(&t){return vec![129;160];}if mode>=2&&rng(r)%20==0{return Vec::new();}if t%97==30{let n=if mode==1{40}else{80};if t%2==0{b.drain(20..20+n);}else{b.splice(20..20,std::iter::repeat(255).take(n));}}if mode>=3&&rng(r)%25==0{b[30]^=127;}if mode>=3&&rng(r)%40==0{b.extend(b.clone());}b}
#[test]
fn bidirectional_disturbance_suite(){for mode in 0..5{let mut a=Link::new();let mut b=Link::new();let mut r=12345;let x:Vec<u8>=(0..262144).map(|_|rng(&mut r) as u8).collect();let y:Vec<u8>=(0..262144).map(|_|rng(&mut r) as u8).collect();let(mut i,mut j)=(0,0);let(mut rx,mut ry)=(Vec::new(),Vec::new());let mut done=false;let delay:usize=std::env::var("DELAY").unwrap_or_else(|_|"0".into()).parse().unwrap();let mut qa=VecDeque::new();let mut qb=VecDeque::new();for t in 0..20000{ i+=a.queue(&x[i..]);j+=b.queue(&y[j..]);let ab=a.send(t);let ba=b.send(t);qa.push_back(channel(disturb(ab,t,mode,&mut r),false));qb.push_back(channel(disturb(ba,t+11,mode,&mut r),true));if qa.len()>delay{b.recv(&qa.pop_front().unwrap());a.recv(&qb.pop_front().unwrap());}rx.extend(a.drain());ry.extend(b.drain());assert!(y.starts_with(&rx)&&x.starts_with(&ry));if rx==y&&ry==x{println!("mode={} PASS seconds={:.2} kbps/dir={:.2} retries={} bad={}",mode,(t+1) as f64/50.0,262144.0*8.0/((t+1) as f64*20.0),a.retries+b.retries,a.bad+b.bad);done=true;break;}}assert!(done,"mode {} timed out",mode);}}

fn pack(b:&[u8])->Vec<u8>{let mut o=Vec::new();let(mut v,mut n)=(0u32,0);for &x in b{v=(v<<8)|x as u32;n+=8;while n>=7{n-=7;o.push(((v>>n)&127) as u8);}}if n>0{o.push(((v<<(7-n))&127) as u8);}o.push(128);o}
fn unpack(b:&[u8])->Option<Vec<u8>>{let mut o=Vec::new();let(mut v,mut n)=(0u32,0);for &x in b{if x>=128{return None;}v=(v<<7)|x as u32;n+=7;if n>=8{n-=8;o.push((v>>n) as u8);}}if pack(&o).len()!=b.len()+1||v&((1<<n)-1)!=0{return None;}Some(o)}
#[cfg(test)]
fn channel(b:Vec<u8>,reverse:bool)->Vec<u8>{let u=include_bytes!("phy-u.bin");let a=include_bytes!("phy-a.bin");let(tx,rx)=if reverse{(a,u)}else{(u,a)};b.into_iter().map(|x|{if x>=130{return 255;}let wire=tx[x as usize];let index=tx.iter().position(|&y|y==wire).unwrap();let converted=rx[index];rx.iter().position(|&y|y==converted).unwrap() as u8}).collect()}

pub(crate) struct NativeSession {
    link: Link,
    compression: compression::Stream,
    last_hello: u64,
    alaw: bool,
    caller: bool,
    nonce: u64,
    peer: Option<u64>,
    connected: bool,
    tick: u64,
    parser: Vec<u8>,
    overflow: bool,
    inverse: [u8;256],
}
impl NativeSession {
    pub(crate) fn new(alaw:bool,caller:bool,nonce:u64)->Self {
        let mut inverse=[255;256];
        let table=if alaw{include_bytes!("phy-a.bin")}else{include_bytes!("phy-u.bin")};
        for (i,&v) in table.iter().enumerate(){inverse[v as usize]=i as u8;}
        Self{link:Link::new(),compression:compression::Stream::new(),last_hello:0,alaw,caller,nonce,peer:None,connected:false,tick:0,parser:Vec::new(),overflow:false,inverse}
    }
    pub(crate) fn connected(&self)->bool{self.connected}
    pub(crate) fn peer_seen(&self)->bool{self.peer.is_some()}
    pub(crate) fn failed(&self)->bool{self.compression.failed()}
    pub(crate) fn queue(&mut self,b:&[u8])->usize{if self.connected{self.compression.queue(b)}else{0}}
    fn hello(&self)->Vec<u8>{let mut b=b"RWN2".to_vec();b.push(self.caller as u8);b.extend(self.nonce.to_le_bytes());b.extend(self.peer.unwrap_or(0).to_le_bytes());b.extend(crc(&b).to_le_bytes());pack(&b)}
    fn receive(&mut self,x:u8){
        if x==129{self.parser.clear();self.overflow=false;return;}
        if x==128{
            if !self.overflow {if let Some(b)=unpack(&self.parser){
                if b.len()==25 && &b[..4]==b"RWN2" && b[4]==(!self.caller) as u8 && crc(&b[..21])==get(&b,21){
                    let peer=u64::from_le_bytes(b[5..13].try_into().unwrap());let echo=u64::from_le_bytes(b[13..21].try_into().unwrap());
                    if peer!=0 && peer!=self.nonce && self.peer.map_or(true,|p|p==peer){self.peer=Some(peer);if echo==self.nonce{self.link.session=self.nonce^peer;self.connected=true;}}
                }else if self.connected{self.link.accept(&b);}
            }}
            self.parser.clear();self.overflow=false;
        }else if !self.overflow{if self.parser.len()>=672{self.parser.clear();self.overflow=true;}else{self.parser.push(x);}}
    }
    pub(crate) fn process(&mut self,rx:&[u8])->(Vec<u8>,Vec<u8>){
        for &v in rx{self.receive(self.inverse[v as usize]);}
        self.tick+=1;
        self.compression.feed(&mut self.link);
        let symbols=if !self.connected || (self.tick.saturating_sub(self.last_hello)>=25 && self.link.wire.is_empty()){self.last_hello=self.tick;let mut h=self.hello();h.resize(160,129);h}else{self.link.send(self.tick)};
        let table=if self.alaw{include_bytes!("phy-a.bin")}else{include_bytes!("phy-u.bin")};
        let data=self.link.drain();
        let decoded=self.compression.receive(&data);
        (symbols.iter().map(|&x|table[x as usize]).collect(),decoded)
    }
}
#[test]
fn native_negotiation_and_transfer(){
    for alaw in [false,true]{let mut a=NativeSession::new(alaw,true,12345);let mut b=NativeSession::new(alaw,false,98765);let mut ab=vec![255;160];let mut ba=ab.clone();
    for _ in 0..100{(ab,_)=a.process(&ba);(ba,_)=b.process(&ab);}assert!(a.connected()&&b.connected());
    let x=vec![42;16384];assert_eq!(a.queue(&x),x.len());let mut out=Vec::new();for t in 0..1000{(ab,_)=a.process(&ba);if t%17==0{ab.fill(255);}let (tx,data)=b.process(&ab);ba=tx;out.extend(data);if out==x{break;}}assert_eq!(out,x);
    }
}
#[test]
fn silence_and_reflection_do_not_connect(){let mut a=NativeSession::new(false,true,12345);let mut rx=vec![255;160];for _ in 0..100{(rx,_)=a.process(&rx);assert!(!a.connected());}assert_eq!(a.queue(b"test"),0);}

#[test]
fn compressed_session_benchmark(){
 for mode in 0..3{for loss in [false,true]{
  let mut a=NativeSession::new(false,true,12345);let mut b=NativeSession::new(false,false,98765);let mut r=1234567;let text=b"Welcome to RetroWeb. Download files, read messages, chat with friends.\r\n";
  let x:Vec<u8>=(0..262144).map(|i|if mode==0||(mode==1&&i%1024<512){rng(&mut r) as u8}else{text[i%text.len()]}).collect();let y:Vec<u8>=x.iter().rev().copied().collect();
  let(mut i,mut j)=(0,0);let(mut rx,mut ry)=(Vec::new(),Vec::new());let mut ab=vec![255;160];let mut ba=ab.clone();let mut done=false;
  for t in 0..20000{ i+=a.queue(&x[i..]);j+=b.queue(&y[j..]);let (tx,data)=a.process(&ba);ab=tx;rx.extend(data);if loss&&rng(&mut r)%20==0{ab.fill(255);}let (tx,data)=b.process(&ab);ba=tx;ry.extend(data);if loss&&rng(&mut r)%20==0{ba.fill(255);}assert!(!a.failed()&&!b.failed());assert!(y.starts_with(&rx)&&x.starts_with(&ry));if rx==y&&ry==x{println!("COMPRESSED mode={} loss={} PASS kbps/dir={:.2} seconds={:.2}",mode,loss,262144.0*8.0/((t+1) as f64*20.0),(t+1) as f64/50.0);done=true;break;}}
  assert!(done,"compressed session timed out");
 }}
}

#[test]
fn native_receive_clock_batches() {
    let mut a=NativeSession::new(false,true,12345);
    let mut b=NativeSession::new(false,false,98765);
    let mut ab=Vec::new();let mut ba=Vec::new();
    let mut r=12345;let x:Vec<u8>=(0..262144).map(|_|rng(&mut r) as u8).collect();
    let mut i=0;let mut j=0;let mut rx=Vec::new();let mut ry=Vec::new();
    for t in 0..15000 {
        i+=a.queue(&x[i..]);j+=b.queue(&x[j..]);
        let incoming=if t%7==0 {Vec::new()}else{std::mem::take(&mut ba)};
        let (tx,data)=a.process(&incoming);assert_eq!(tx.len(),160);ab.extend(tx);rx.extend(data);
        let incoming=if t%11==0 {Vec::new()}else{std::mem::take(&mut ab)};
        let (tx,data)=b.process(&incoming);assert_eq!(tx.len(),160);ba.extend(tx);ry.extend(data);
        assert!(x.starts_with(&rx)&&x.starts_with(&ry));
        if rx==x&&ry==x {println!("CLOCK BATCH PASS ticks={}",t);return;}
    }
    panic!("clock batch transfer timed out");
}
