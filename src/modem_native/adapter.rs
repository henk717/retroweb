use super::NativeSession;
use crate::modem_dsp::{ModemDsp,ModemDspConfig,ModemRole,ModemLineState,DspAudio,DspStatus,DspEvent};
use std::io;
use std::sync::atomic::{AtomicU64,Ordering};
use std::time::{SystemTime,UNIX_EPOCH};
static COUNTER:AtomicU64=AtomicU64::new(1);
pub(crate) enum SipModem{Legacy(ModemDsp),Native(NativeSession,bool),Probe(NativeSession,ModemDspConfig,u32)}
impl SipModem{
    pub(crate) fn is_native(&self) -> bool { matches!(self, Self::Native(..)) }

 pub(crate) fn spawn(config:ModemDspConfig,mode:&str)->io::Result<Self>{
  let mode=mode.trim().to_ascii_lowercase();
  let override_mode=std::env::var("RETROWEB_NATIVE_EXPERIMENT").ok();
  let required=matches!(mode.as_str(),"retroweb"|"retroweb-passthrough") || override_mode.as_deref()==Some("1");
  let auto=matches!(mode.as_str(),""|"auto") && override_mode.as_deref()!=Some("0");
  if !required && !auto{return ModemDsp::spawn(config).map(Self::Legacy);}
  let nonce=(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64)^((std::process::id() as u64)<<32)^COUNTER.fetch_add(1,Ordering::Relaxed);
  let session=NativeSession::new(config.alaw,matches!(config.role,ModemRole::Originate),nonce.max(1));
  if required && matches!(config.role,ModemRole::Originate) || override_mode.as_deref()==Some("1"){Ok(Self::Native(session,false))}else{Ok(Self::Probe(session,config,0))}

 }
 pub(crate) fn line_state(&self)->ModemLineState{match self{Self::Probe(..)=>ModemLineState::Handshake,Self::Legacy(d)=>d.line_state(),Self::Native(n,ended)=>if *ended{ModemLineState::Hangup}else if n.connected(){ModemLineState::Connected}else{ModemLineState::Handshake}}}
 pub(crate) fn process_audio(&mut self,rx:&[u8])->io::Result<DspAudio>{match self{Self::Probe(n,c,t)=>{
  *t+=1;
  let (tx_samples,_)=n.process(rx);
  if n.peer_seen(){
    let connected=n.connected();
    let replacement=NativeSession::new(c.alaw,matches!(c.role,ModemRole::Originate),1);
    let session=std::mem::replace(n,replacement);
    *self=Self::Native(session,false);
    tracing::info!("Native audio peer detected");
    return Ok(DspAudio{tx_samples,rx_data:Vec::new(),events:if connected{vec![DspEvent::Connected,DspEvent::Rates]}else{Vec::new()}});
  }
  if *t>=100{
    tracing::info!("Native discovery expired; starting conventional modem");
    *self=Self::Legacy(ModemDsp::spawn(c.clone())?);
    return self.process_audio(rx);
  }
  let tx_samples=if matches!(c.role,ModemRole::Answer){vec![if c.alaw{0xd5}else{0xff};160]}else{tx_samples};
  Ok(DspAudio{tx_samples,rx_data:Vec::new(),events:Vec::new()})
 },Self::Legacy(d)=>d.process_audio(rx),Self::Native(n,ended)=>{if *ended{return Ok(DspAudio::default());}let before=n.connected();let(tx_samples,rx_data)=n.process(rx);if n.failed(){*ended=true;return Err(io::Error::new(io::ErrorKind::InvalidData,"invalid Native compression stream"));}let events=if !before&&n.connected(){vec![DspEvent::Connected,DspEvent::Rates]}else{Vec::new()};Ok(DspAudio{tx_samples,rx_data,events})}}}
 pub(crate) fn queue_data(&mut self,data:&[u8])->io::Result<usize>{match self{Self::Probe(..)=>Ok(0),Self::Legacy(d)=>d.queue_data(data),Self::Native(n,ended)=>Ok(if *ended{0}else{n.queue(data)})}}
 pub(crate) fn status(&mut self)->io::Result<DspStatus>{match self{Self::Probe(..)=>Ok(DspStatus::default()),Self::Legacy(d)=>d.status(),Self::Native(n,ended)=>{let connected=n.connected()&&!*ended;Ok(DspStatus{connected,moving:connected,tx_bps:if connected{56000}else{0},rx_bps:if connected{56000}else{0},ended:*ended,..DspStatus::default()})}}}
 /// Status for the outbound media loop: this must never send a pipe request.
 pub(crate) fn cached_status(&self)->Option<DspStatus>{match self{Self::Probe(..)=>None,Self::Legacy(d)=>d.cached_status(),Self::Native(n,ended)=>{let connected=n.connected()&&!*ended;Some(DspStatus{connected,moving:connected,tx_bps:if connected{56000}else{0},rx_bps:if connected{56000}else{0},ended:*ended,..DspStatus::default()})}}}
 pub(crate) fn cleardown(&mut self)->io::Result<()>{match self{Self::Probe(..)=>Ok(()),Self::Legacy(d)=>d.cleardown(),Self::Native(_,ended)=>{*ended=true;Ok(())}}}
 pub(crate) fn shutdown(&mut self)->io::Result<()>{match self{Self::Probe(..)=>Ok(()),Self::Legacy(d)=>d.shutdown(),Self::Native(_,ended)=>{*ended=true;Ok(())}}}
}
