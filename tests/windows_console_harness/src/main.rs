use std::{collections::VecDeque,io::{self,Read,Write},sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},thread,time::{Duration,Instant}};
mod modem_runtime {
 use std::io::{self,Read,Write};
 pub(crate) trait ModemPort:Read+Write+Send { fn try_clone_modem_port(&self)->io::Result<Box<dyn ModemPort>>; fn send_result(&mut self, code:u8)->io::Result<()> {assert_eq!(code,3);self.write_all(b"\r\nNO CARRIER\r\n")?;self.flush()} fn connect_reply(&mut self)->String {"\r\nCONNECT\r\n".into()} }
}
#[path="../../../src/modem_console_encoding.rs"] mod modem_console_encoding;
#[path="../../../src/modem_windows_console.rs"] mod modem_windows_console;
#[derive(Clone)] struct Port { input:Arc<Mutex<VecDeque<u8>>>, output:Arc<Mutex<Vec<u8>>> }
impl Read for Port { fn read(&mut self,b:&mut [u8])->io::Result<usize> { let mut q=self.input.lock().unwrap();let n=std::cmp::min(q.len(),b.len());for v in &mut b[..n]{*v=q.pop_front().unwrap();}drop(q);if n==0 {thread::sleep(Duration::from_millis(20));return Err(io::Error::new(io::ErrorKind::TimedOut,"idle"));}Ok(n) } }
impl Write for Port { fn write(&mut self,b:&[u8])->io::Result<usize>{self.output.lock().unwrap().extend_from_slice(b);Ok(b.len())}fn flush(&mut self)->io::Result<()>{Ok(())} }
impl modem_runtime::ModemPort for Port { fn try_clone_modem_port(&self)->io::Result<Box<dyn modem_runtime::ModemPort>> { Ok(Box::new(self.clone())) } }
fn port()->Port { Port{input:Arc::new(Mutex::new(VecDeque::new())),output:Arc::new(Mutex::new(vec![]))} }
fn wait(p:&Port,needle:&[u8]) { let until=Instant::now()+Duration::from_secs(20);loop { let out=p.output.lock().unwrap().clone();if out.windows(needle.len()).any(|x|x==needle){break;}if Instant::now()>until{panic!("missing {:?}, got {:?}",needle,String::from_utf8_lossy(&out));}thread::sleep(Duration::from_millis(20));} }
fn send(p:&Port,s:&[u8]) { p.input.lock().unwrap().extend(s); }
fn main() {
 if std::env::var_os("TEST_INVALID").is_some() { let mut p=port();let result=modem_windows_console::run(&mut p,"this-executable-cannot-exist.exe","555",57600,&AtomicBool::new(false)); assert!(result.is_err()); println!("PASS: invalid program returns"); return; }
 let command=std::env::var("TEST_CONSOLE_COMMAND").unwrap_or_else(|_|"cmd.exe".into());
 let mut p=port();let clone=p.clone();let stop=Arc::new(AtomicBool::new(false));let flag=stop.clone();let command2=command.clone();
 let runner=thread::spawn(move||modem_windows_console::run(&mut p,&command2,"55521",57600,&flag));
 wait(&clone,b"CONNECT\r\n");thread::sleep(Duration::from_millis(500));
 // This output cannot be satisfied by echoing the command itself: the expansion
 // proves that cmd actually read and executed it, and inherited the dial number.
 send(&clone,b"echo WINNUM=%RETROWEB_DIAL_NUMBER%\r");wait(&clone,b"WINNUM=55521");
 send(&clone,b"exit\r");wait(&clone,b"NO CARRIER");runner.join().unwrap().unwrap();
 let mut p=port();let clone=p.clone();let stop=Arc::new(AtomicBool::new(false));let flag=stop.clone();
 let runner=thread::spawn(move||modem_windows_console::run(&mut p,&command,"55522",57600,&flag));wait(&clone,b"CONNECT\r\n");stop.store(true,Ordering::Release);runner.join().unwrap().unwrap();
 println!("PASS: ConPTY interactive command, dial number, exit, and stop");
}
