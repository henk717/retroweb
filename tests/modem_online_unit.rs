//! Standalone regression tests for serial DSR and online guard handling.
use std::collections::VecDeque;
use std::io::{self,Read,Write};
use std::sync::{Arc,Mutex};
use std::sync::atomic::{AtomicBool,AtomicU32,Ordering};
use std::time::{Duration,Instant};
extern crate self as serialport;
pub struct PortInfo { pub port_name:String }
pub fn available_ports()->Result<Vec<PortInfo>,()> { Ok(Vec::new()) }
// This standalone harness imports full production modules but exercises only a subset.
#[allow(dead_code)]
#[path="../src/modem.rs"] mod modem;
#[allow(dead_code)]
mod modem_runtime {use std::io::{self,Read,Write}; pub(crate) trait ModemPort:Read+Write+Send {fn try_clone_modem_port(&self)->io::Result<Box<dyn ModemPort>>;fn write_sip_dial_data(&mut self,data:&[u8])->io::Result<()> {self.write_all(data)} fn set_terminal_mode(&mut self,_enabled:bool){} fn set_line_rate(&mut self,_rate:Option<u32>){}fn client_dsr(&mut self)->Option<bool>{None} fn client_baud(&mut self)->Option<u32>{None} fn set_carrier(&mut self,_active:bool){} fn send_result(&mut self, code:u8)->io::Result<()> {self.write_all(&crate::modem::HayesCommandEngine::default().incoming_result(code))?;self.flush()} fn connect_reply(&mut self)->String {match self.client_baud(){Some(n)=>format!("\r\nCONNECT {n}\r\n"),None=>"\r\nCONNECT\r\n".into()}}}}
// The implementation logs through tracing; replace only the macro for this standalone test.
extern crate self as tracing;
#[macro_export] macro_rules! debug {($($x:tt)*)=>{}}
#[macro_export] macro_rules! info {($($x:tt)*)=>{}}
#[path="../src/modem_secret.rs"] mod modem_secret;
#[allow(dead_code)]
#[path="../src/modem_online.rs"] mod modem_online;
use modem_runtime::ModemPort;
#[derive(Clone)] struct Fake {input:Arc<Mutex<VecDeque<u8>>>,output:Arc<Mutex<Vec<u8>>>,dsr:Arc<AtomicBool>,baud:Arc<AtomicU32>}
impl Fake {fn new(high:bool)->Self{Self{input:Arc::new(Mutex::new(VecDeque::new())),output:Arc::new(Mutex::new(vec![])),dsr:Arc::new(AtomicBool::new(high)),baud:Arc::new(AtomicU32::new(0))}}fn send(&self,b:&[u8]){self.input.lock().unwrap().extend(b);}}
impl Read for Fake {fn read(&mut self,b:&mut[u8])->io::Result<usize>{let mut q=self.input.lock().unwrap();if q.is_empty(){drop(q);std::thread::sleep(Duration::from_millis(20));return Err(io::Error::new(io::ErrorKind::TimedOut,"idle"))}let n=b.len().min(q.len());for x in &mut b[..n]{*x=q.pop_front().unwrap()}Ok(n)}}
impl Write for Fake {fn write(&mut self,b:&[u8])->io::Result<usize>{self.output.lock().unwrap().extend_from_slice(b);Ok(b.len())}fn flush(&mut self)->io::Result<()>{Ok(())}}
impl ModemPort for Fake {fn try_clone_modem_port(&self)->io::Result<Box<dyn ModemPort>>{Ok(Box::new(self.clone()))}fn client_dsr(&mut self)->Option<bool>{Some(self.dsr.load(Ordering::Acquire))} fn client_baud(&mut self)->Option<u32>{match self.baud.load(Ordering::Acquire){0=>None,n=>Some(n)}}}
#[test] fn falling_dsr_disconnects_but_low_initial_does_not(){
 let mut port=Fake::new(false);let dsr=port.dsr.clone();let mut engine=modem::HayesCommandEngine::default();let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,9600,true);let mut b=[0;10];
 for _ in 0..10 {assert_eq!(online.read(&mut b).unwrap_err().kind(),io::ErrorKind::TimedOut)}
 dsr.store(true,Ordering::Release);assert_eq!(online.read(&mut b).unwrap_err().kind(),io::ErrorKind::TimedOut);dsr.store(false,Ordering::Release);
 let start=Instant::now();loop {let e=online.read(&mut b).unwrap_err();if e.kind()==io::ErrorKind::ConnectionAborted{break}assert_eq!(e.kind(),io::ErrorKind::TimedOut);assert!(start.elapsed()<Duration::from_secs(2))}
}
#[test] fn unguarded_pluses_remain_data(){
 let mut port=Fake::new(false);port.send(b"x+++hello");let mut engine=modem::HayesCommandEngine::default();let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,9600,true);let mut b=[0;32];let n=online.read(&mut b).unwrap();assert_eq!(&b[..n],b"x+++hello");
}
#[test] fn output_pauses_during_command_mode_and_ato_resumes(){
 let mut port=Fake::new(false);let client=port.clone();let mut engine=modem::HayesCommandEngine::default();let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,9600,true);let mut b=[0;32];
 std::thread::sleep(Duration::from_millis(1050));client.send(b"+++");assert_eq!(online.read(&mut b).unwrap_err().kind(),io::ErrorKind::TimedOut);
 let end=Instant::now()+Duration::from_secs(3);while !client.output.lock().unwrap().ends_with(b"OK\r\n"){assert!(Instant::now()<end);let _=online.read(&mut b);}
 let before=client.output.lock().unwrap().len();let mut writer=online.try_clone_modem_port().unwrap();writer.write_all(b"DEFERRED").unwrap();assert_eq!(client.output.lock().unwrap().len(),before);
 client.send(b"ATO\r");let _=online.read(&mut b);let output=client.output.lock().unwrap().clone();assert!(output.windows(8).any(|x|x==b"DEFERRED"));assert!(output.windows(7).any(|x|x==b"CONNECT"));
}

#[test] fn ppp_ignores_falling_dsr_and_keeps_binary_input() {
 let mut port=Fake::new(true);let client=port.clone();let mut engine=modem::HayesCommandEngine::default();let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,9600,false);let mut b=[0;32];
 client.dsr.store(false,Ordering::Release);let start=Instant::now();
 while start.elapsed()<Duration::from_millis(400) {assert_eq!(online.read(&mut b).unwrap_err().kind(),io::ErrorKind::TimedOut);}
 client.send(b"\x7e\xff\x03\xc0\x21\x01\x01\x00\x04\x7e");let n=online.read(&mut b).unwrap();assert_eq!(&b[..n],b"\x7e\xff\x03\xc0\x21\x01\x01\x00\x04\x7e");
}

#[test] fn connect_uses_peer_speed_and_ato_keeps_session_speed(){
 let mut port=Fake::new(false);port.baud.store(57600,Ordering::Release);let client=port.clone();let mut engine=modem::HayesCommandEngine::default();
 let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,115200,false);
 assert_eq!(online.connect_reply(),"\r\nCONNECT 57600\r\n");client.baud.store(9600,Ordering::Release);
 std::thread::sleep(Duration::from_millis(1050));client.send(b"+++");let mut buf=[0;32];let _=online.read(&mut buf);
 let end=Instant::now()+Duration::from_secs(3);while !client.output.lock().unwrap().ends_with(b"OK\r\n"){assert!(Instant::now()<end);let _=online.read(&mut buf);}
 client.send(b"ATO\r");let _=online.read(&mut buf);assert!(client.output.lock().unwrap().windows(15).any(|x|x==b"CONNECT 57600\r\n"));
 drop(online);let mut engine=modem::HayesCommandEngine::default();let mut next=modem_online::OnlinePort::new(&mut port,&mut engine,115200,false);assert_eq!(next.connect_reply(),"\r\nCONNECT 9600\r\n");
}
#[test] fn unknown_peer_speed_is_not_claimed(){let mut port=Fake::new(false);let mut engine=modem::HayesCommandEngine::default();let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,115200,false);assert_eq!(online.connect_reply(),"\r\nCONNECT\r\n");}

#[test]
fn engine_parses_dial_and_answer_like_the_real_one() {
 let mut e=modem::HayesCommandEngine::default();
 let r=b"ATDT555-1234;\r".iter().filter_map(|&x|e.feed_byte(x)).find(|reply| reply.command.is_some()).expect("ATD must complete on CR");
 assert!(matches!(&r.action,Some(modem::ModemAction::Dial{number,tone:true,return_to_command:true}) if number=="555-1234"),"ATDT555-1234; parsed as {:?}",r.action);
 let mut e2=modem::HayesCommandEngine::default();
 let r2=b"ATDP1212\r".iter().map(|&x|e2.feed_byte(x)).last().unwrap().unwrap();
 assert!(matches!(&r2.action,Some(modem::ModemAction::Dial{number,tone:false,..}) if number=="1212"),"ATDP must dial pulse: {:?}",r2.action);
 let mut e3=modem::HayesCommandEngine::default();
 let r3=b"ATA\r".iter().map(|&x|e3.feed_byte(x)).last().unwrap().unwrap();
 assert!(matches!(r3.action,Some(modem::ModemAction::Answer)),"ATA parsed as {:?}",r3.action);
}

#[test]
fn dial_or_answer_while_online_is_refused_without_dropping_carrier() {
 // modem_online.rs answers Dial/Answer with ERROR because the port is already
 // carrying a session; the guard has to refuse them and stay usable afterwards.
 let mut port=Fake::new(false);let client=port.clone();let mut engine=modem::HayesCommandEngine::default();
 let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,9600,true);let mut b=[0;64];
 std::thread::sleep(Duration::from_millis(1050));client.send(b"+++");let _=online.read(&mut b);
 let end=Instant::now()+Duration::from_secs(3);while !client.output.lock().unwrap().ends_with(b"OK\r\n"){assert!(Instant::now()<end,"never entered command mode");let _=online.read(&mut b);}
 client.send(b"ATD5551234\r");let _=online.read(&mut b);
 client.send(b"ATA\r");let _=online.read(&mut b);
 let out=client.output.lock().unwrap().clone();
 assert_eq!(out.windows(9).filter(|w|*w==b"\r\nERROR\r\n").count(),2,"both refused commands must answer ERROR: {out:?}");
 client.send(b"ATO\r");let _=online.read(&mut b);
 assert!(client.output.lock().unwrap().windows(7).any(|w|w==b"CONNECT"),"the session must survive a refused dial");
}

#[test] fn numeric_win95_connect_and_status_follow_the_at_engine(){
 let mut port=Fake::new(false);port.baud.store(115200,Ordering::Release);
 let client=port.clone();let mut engine=modem::HayesCommandEngine::default();
 assert_eq!(engine.execute_line(b"AT&FE0V0W1&C1&D2S95=47").bytes,b"0\r");
 let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,115200,false);
 assert_eq!(online.connect_reply(),"31\r");online.send_result(7).unwrap();
 assert_eq!(&*client.output.lock().unwrap(),b"7\r");
 let mut buf=[0;32];std::thread::sleep(Duration::from_millis(1050));
 client.send(b"+++");let _=online.read(&mut buf);
 let end=Instant::now()+Duration::from_secs(3);
 while !client.output.lock().unwrap().ends_with(b"0\r"){assert!(Instant::now()<end);let _=online.read(&mut buf);}
 client.send(b"ATO\r");let _=online.read(&mut buf);
 assert!(client.output.lock().unwrap().ends_with(b"31\r"));
 online.send_result(3).unwrap();drop(online);
 assert_eq!(&*client.output.lock().unwrap(),b"7\r0\r31\r3\r");
}

#[test] fn numeric_connect_without_peer_speed_uses_configured_serial_rate(){
 let mut port=Fake::new(false);let mut engine=modem::HayesCommandEngine::default();
 engine.execute_line(b"ATV0");let mut online=modem_online::OnlinePort::new(&mut port,&mut engine,57600,false);
 assert_eq!(online.connect_reply(),"18\r");
}

#[test]
fn outbound_sip_serial_writes_are_chunked_without_affecting_other_writes() {
    #[derive(Default)]
    struct RecordingPort(Vec<Vec<u8>>);
    impl Read for RecordingPort {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Ok(0) }
    }
    impl Write for RecordingPort {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.push(data.to_vec());
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    impl ModemPort for RecordingPort {
        fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    let data: Vec<u8> = (0..769).map(|i| (i % 251) as u8).collect();
    let mut port = RecordingPort::default();
    let mut engine = modem::HayesCommandEngine::default();
    {
        let mut online = modem_online::OnlinePort::new(&mut port, &mut engine, 57600, false);
        online.write_sip_dial_data(&data).unwrap();
        online.write_sip_dial_data(&[]).unwrap();
        online.write_sip_dial_data(b"short").unwrap();
        online.write_all(&data).unwrap();
    }
    assert_eq!(port.0.iter().map(Vec::len).collect::<Vec<_>>(), [256, 256, 256, 1, 5, 769]);
    assert_eq!(port.0[..4].concat(), data);
    assert_eq!(port.0[4], b"short");
    assert_eq!(port.0[5], data);

    // Non-serial transports (e.g. each internal multilink pipe) stay raw.
    let mut wire = RecordingPort::default();
    wire.write_sip_dial_data(&data).unwrap();
    assert_eq!(wire.0, vec![data]);
}
