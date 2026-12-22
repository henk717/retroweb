//! Shared online-mode Hayes escape and caller-disconnect handling.
//! Applied to every service before any bytes reach a BBS, door, PPP or program.
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::modem::{HayesCommandEngine, ModemAction};
use crate::modem_runtime::ModemPort;

const GUARD: Duration = Duration::from_secs(1);
const MAX_HELD: usize = 1024 * 1024;
#[derive(Default)] struct OutputState { command: bool, held: Vec<u8> }

// The lock serializes command replies against output from background threads.
fn write_data(port:&mut dyn ModemPort, state:&Arc<Mutex<OutputState>>, buf:&[u8])->io::Result<usize> {
    let mut st=state.lock().map_err(|_|io::Error::other("online output lock poisoned"))?;
    if st.command {
        if st.held.len()+buf.len()>MAX_HELD {return Err(io::Error::other("online output queue full"));}
        st.held.extend_from_slice(buf); Ok(buf.len())
    } else {port.write(buf)}
}
struct OutputClone { port:Box<dyn ModemPort>, state:Arc<Mutex<OutputState>> }
impl Read for OutputClone {fn read(&mut self,b:&mut[u8])->io::Result<usize>{self.port.read(b)}}
impl Write for OutputClone {
    fn write(&mut self,b:&[u8])->io::Result<usize>{write_data(&mut *self.port,&self.state,b)}
    fn flush(&mut self)->io::Result<()> {let st=self.state.lock().map_err(|_|io::Error::other("online output lock poisoned"))?; if st.command {Ok(())} else {self.port.flush()}}
}
impl ModemPort for OutputClone { fn try_clone_modem_port(&self)->io::Result<Box<dyn ModemPort>> {Ok(Box::new(Self{port:self.port.try_clone_modem_port()?,state:self.state.clone()}))} }

pub(crate) struct OnlinePort<'a> {
    port:&'a mut dyn ModemPort, engine:&'a mut HayesCommandEngine, client_baud:Option<u32>,
    output:Arc<Mutex<OutputState>>, ready:VecDeque<u8>, last_input:Instant,
    plus_at:Instant, pluses:u8, monitor_dsr:bool, dsr_seen_high:bool, low_since:Option<Instant>, manage_carrier:bool,
}
impl<'a> OnlinePort<'a> {
    pub(crate) fn new(port:&'a mut dyn ModemPort,engine:&'a mut HayesCommandEngine,_baud:u32,monitor_dsr:bool)->Self {
        let now=Instant::now();let high=monitor_dsr && matches!(port.client_dsr(),Some(true));
        let client_baud=port.client_baud().filter(|n|*n>0);
        tracing::debug!(dsr=high,"online serial caller status at connect");
        Self{port,engine,client_baud,output:Arc::new(Mutex::new(OutputState::default())),ready:VecDeque::with_capacity(1024),last_input:now,plus_at:now,pluses:0,monitor_dsr,dsr_seen_high:high,low_since:None,manage_carrier:false}
    }
    pub(crate) fn manage_carrier(&mut self) { self.manage_carrier = true; }
    /// Incoming serial sessions report their final result through the Hayes
    /// engine after releasing this adapter, even when escaped to command mode.
    pub(crate) fn finish_inbound(&mut self) {
        if let Ok(mut st) = self.output.lock() {
            st.command = false;
            st.held.clear();
        }
    }
    fn carrier(&mut self)->io::Result<()> {
        // PPP dialers may toggle or leave DTR low while establishing a link.
        // Let PPP LCP termination and echo timeouts determine its liveness.
        if !self.monitor_dsr {return Ok(());}
        match self.port.client_dsr() {
            Some(true)=>{self.dsr_seen_high=true;self.low_since=None;}
            Some(false) if self.dsr_seen_high=>{
                let started=self.low_since.get_or_insert_with(Instant::now);
                if started.elapsed()>=Duration::from_millis(150){tracing::info!("caller DTR/DSR dropped; ending modem connection");return Err(io::Error::new(io::ErrorKind::ConnectionAborted,"caller disconnected (DSR dropped)"));}
            }
            _=>{}
        }
        Ok(())
    }
    fn reply(&mut self,bytes:&[u8])->io::Result<()> {
        let _st=self.output.lock().map_err(|_|io::Error::other("online output lock poisoned"))?;
        self.port.write_all(bytes)?;self.port.flush()
    }
    fn enter_command(&mut self)->io::Result<()> {
        {let mut st=self.output.lock().map_err(|_|io::Error::other("online output lock poisoned"))?;st.command=true;}
        self.reply(b"\r\nOK\r\n")
    }
    fn command_input(&mut self,b:u8)->io::Result<()> {
        if let Some(r)=self.engine.feed_byte(b) {
            if !r.bytes.is_empty(){self.reply(&r.bytes)?;}
            match r.action {
                Some(ModemAction::HangUp)=>return Err(io::Error::new(io::ErrorKind::ConnectionAborted,"modem hangup")),
                Some(ModemAction::ReturnOnline)=>{
                    let mut st=self.output.lock().map_err(|_|io::Error::other("online output lock poisoned"))?;
                    let reply=match self.client_baud {Some(b)=>format!("\r\nCONNECT {b}\r\n"),None=>"\r\nCONNECT\r\n".to_string()};
                    self.port.write_all(reply.as_bytes())?;
                    self.port.write_all(&st.held)?;st.held.clear();st.command=false;self.port.flush()?;
                    self.last_input=Instant::now();
                }
                Some(ModemAction::Dial{..}|ModemAction::Answer)=>self.reply(b"\r\nERROR\r\n")?,
                None=>{},
            }
        }
        Ok(())
    }
    fn is_command(&self)->io::Result<bool> {Ok(self.output.lock().map_err(|_|io::Error::other("online output lock poisoned"))?.command)}
    fn timeout(&mut self)->io::Result<()> {
        if !self.is_command()? && self.pluses>0 && self.plus_at.elapsed()>=GUARD {
            let count=self.pluses;self.pluses=0;
            if count==3 {self.enter_command()?;} else {self.ready.extend(std::iter::repeat(b'+').take(count as usize));}
        }
        Ok(())
    }
}
impl Read for OnlinePort<'_> {
    fn read(&mut self,buf:&mut[u8])->io::Result<usize> {
        if buf.is_empty(){return Ok(0)}
        self.carrier()?;self.timeout()?;
        if !self.ready.is_empty(){let n=buf.len().min(self.ready.len());for x in &mut buf[..n]{let b=self.ready.front_mut().unwrap();*x=*b;crate::modem_secret::wipe(std::slice::from_mut(b));self.ready.pop_front();}return Ok(n);}
        let mut incoming=[0u8;1024];
        let n=match self.port.read(&mut incoming) {
            Ok(n)=>n,
            Err(e) if matches!(e.kind(),io::ErrorKind::TimedOut|io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{self.carrier()?;self.timeout()?;0},
            Err(e)=>return Err(e),
        };
        self.carrier()?;self.timeout()?;
        for &b in &incoming[..n] {
            if self.is_command()? {self.command_input(b)?;continue;}
            let now=Instant::now();let idle=now.duration_since(self.last_input);self.last_input=now;
            if self.pluses>0 {
                if b==b'+' && self.pluses<3 {self.pluses+=1;self.plus_at=now;}
                else {self.ready.extend(std::iter::repeat(b'+').take(self.pluses as usize));self.pluses=0;self.ready.push_back(b);}
            } else if b==b'+' && idle>=GUARD {self.pluses=1;self.plus_at=now;} else {self.ready.push_back(b);}
        }
        crate::modem_secret::wipe(&mut incoming);
        if self.ready.is_empty() {return Err(io::Error::new(io::ErrorKind::TimedOut,"no online input"));}
        let n=buf.len().min(self.ready.len());for x in &mut buf[..n]{let b=self.ready.front_mut().unwrap();*x=*b;crate::modem_secret::wipe(std::slice::from_mut(b));self.ready.pop_front();}Ok(n)
    }
}
impl Write for OnlinePort<'_> {
    fn write(&mut self,b:&[u8])->io::Result<usize>{write_data(self.port,&self.output,b)}
    fn flush(&mut self)->io::Result<()> {let st=self.output.lock().map_err(|_|io::Error::other("online output lock poisoned"))?;if st.command {Ok(())}else{self.port.flush()}}
}
impl ModemPort for OnlinePort<'_> {
    fn connect_reply(&mut self) -> String {
        if self.manage_carrier { self.port.set_carrier(true); }
        match self.client_baud {
            Some(speed) => format!("\r\nCONNECT {speed}\r\n"),
            None => "\r\nCONNECT\r\n".to_string(),
        }
    }
    fn client_baud(&mut self)->Option<u32>{self.client_baud}
    fn try_clone_modem_port(&self)->io::Result<Box<dyn ModemPort>> {Ok(Box::new(OutputClone{port:self.port.try_clone_modem_port()?,state:self.output.clone()}))}
}
impl Drop for OnlinePort<'_> {
    fn drop(&mut self) {
        let (a,b)=self.ready.as_mut_slices();
        crate::modem_secret::wipe(a);
        crate::modem_secret::wipe(b);
        if self.manage_carrier { self.port.set_carrier(false); }
        // A peer may exit while the caller is in escaped command mode. Discard
        // buffered online data, but never hide the disconnect result in it.
        if let Ok(mut st)=self.output.lock() {
            if st.command {
                st.command=false;st.held.clear();
                let _=self.port.write_all(b"\r\nNO CARRIER\r\n");let _=self.port.flush();
            }
        }
    }
}
