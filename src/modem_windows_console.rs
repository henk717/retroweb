//! Windows 10 1809+ ConPTY bridge for console-mode phone-number destinations.
//! Native Win32 handles are used because the APE binary has a Unix Rust target.
#![cfg(any(all(feature = "ape", target_os = "linux"), target_os = "windows"))]
use std::ffi::{c_void, CString};
use std::io::{self, Write};
use std::sync::{Arc, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use anyhow::{anyhow, bail, Result};
use crate::modem_runtime::ModemPort;
use crate::modem_console_encoding::{serial_to_utf8, Utf8ToSerial};

type Handle=*mut c_void;
#[cfg_attr(target_os = "windows", link(name = "kernel32"))]
unsafe extern "C" { fn LoadLibraryA(name:*const u8)->Handle; fn GetProcAddress(module:Handle,name:*const u8)->Handle; }
macro_rules! fntype { ($name:ident, ($($arg:ty),*) -> $ret:ty) => {
    #[cfg(target_arch="x86_64")] type $name=unsafe extern "win64" fn($($arg),*)->$ret;
    #[cfg(not(target_arch="x86_64"))] type $name=unsafe extern "C" fn($($arg),*)->$ret;
}; }
fntype!(CreatePipe,(*mut Handle,*mut Handle,Handle,u32)->i32);
// COORD is a four-byte struct passed by value (x in low 16 bits, y in high 16).
fntype!(CreatePseudoConsole,(u32,Handle,Handle,u32,*mut Handle)->i32);
fntype!(ClosePseudoConsole,(Handle)->());
fntype!(InitAttrs,(Handle,u32,u32,*mut usize)->i32);
fntype!(UpdateAttrs,(Handle,u32,usize,Handle,usize,Handle,Handle)->i32);
fntype!(DeleteAttrs,(Handle)->());
fntype!(CreateProcessW,(*const u16,*mut u16,Handle,Handle,i32,u32,Handle,*const u16,*mut StartupInfo,*mut ProcessInfo)->i32);
fntype!(CloseHandle,(Handle)->i32);
fntype!(ReadFile,(Handle,*mut u8,u32,*mut u32,Handle)->i32);
fntype!(WriteFile,(Handle,*const u8,u32,*mut u32,Handle)->i32);
fntype!(WaitForSingleObject,(Handle,u32)->u32);
fntype!(TerminateProcess,(Handle,u32)->i32);
fntype!(CreateJobObjectW,(Handle,*const u16)->Handle);
fntype!(AssignProcessToJobObject,(Handle,Handle)->i32);
fntype!(TerminateJobObject,(Handle,u32)->i32);
fntype!(ResumeThread,(Handle)->u32);
fntype!(GetLastError,()->u32);

#[repr(C)] struct StartupInfo { cb:u32, reserved:*mut u16, desktop:*mut u16, title:*mut u16, x:u32, y:u32, x_size:u32, y_size:u32, x_count:u32, y_count:u32, fill:u32, flags:u32, show:u16, reserved2_size:u16, reserved2:*mut u8, stdin:Handle, stdout:Handle, stderr:Handle }
#[repr(C)] struct StartupInfoEx { startup:StartupInfo, attrs:Handle }
#[repr(C)] struct ProcessInfo { process:Handle, thread:Handle, process_id:u32, thread_id:u32 }
struct Api { _dll:Handle, pipe:CreatePipe, create_pty:CreatePseudoConsole, close_pty:ClosePseudoConsole, init:InitAttrs, update:UpdateAttrs, delete:DeleteAttrs, create_process:CreateProcessW, close:CloseHandle, read:ReadFile, write:WriteFile, wait:WaitForSingleObject, terminate:TerminateProcess, job_create:CreateJobObjectW, job_assign:AssignProcessToJobObject, job_terminate:TerminateJobObject, resume:ResumeThread, error:GetLastError }
unsafe impl Send for Api {} unsafe impl Sync for Api {}
impl Api {
 fn load()->Result<Arc<Self>> {
  let dll=unsafe{LoadLibraryA(b"kernel32.dll\0".as_ptr())}; if dll.is_null(){bail!("Cannot load Windows kernel32.dll");}
  macro_rules! sym {($name:literal,$ty:ty)=>{{ let n=CString::new($name).unwrap();let p=unsafe{GetProcAddress(dll,n.as_ptr().cast())}; if p.is_null(){bail!("{} unavailable: Windows 10 version 1809 or later is required",$name);} unsafe{std::mem::transmute::<Handle,$ty>(p)} }};}
  Ok(Arc::new(Self{_dll:dll,pipe:sym!("CreatePipe",CreatePipe),create_pty:sym!("CreatePseudoConsole",CreatePseudoConsole),close_pty:sym!("ClosePseudoConsole",ClosePseudoConsole),init:sym!("InitializeProcThreadAttributeList",InitAttrs),update:sym!("UpdateProcThreadAttribute",UpdateAttrs),delete:sym!("DeleteProcThreadAttributeList",DeleteAttrs),create_process:sym!("CreateProcessW",CreateProcessW),close:sym!("CloseHandle",CloseHandle),read:sym!("ReadFile",ReadFile),write:sym!("WriteFile",WriteFile),wait:sym!("WaitForSingleObject",WaitForSingleObject),terminate:sym!("TerminateProcess",TerminateProcess),job_create:sym!("CreateJobObjectW",CreateJobObjectW),job_assign:sym!("AssignProcessToJobObject",AssignProcessToJobObject),job_terminate:sym!("TerminateJobObject",TerminateJobObject),resume:sym!("ResumeThread",ResumeThread),error:sym!("GetLastError",GetLastError)}))
 }
 fn error(&self,op:&str)->anyhow::Error {anyhow!("{op} failed (Windows error {})",unsafe{(self.error)()})}
}
struct Owned { raw:Handle, api:Arc<Api> }
unsafe impl Send for Owned {}
impl Drop for Owned { fn drop(&mut self){if !self.raw.is_null(){unsafe{(self.api.close)(self.raw)}; self.raw=std::ptr::null_mut();}} }
impl Owned { fn new(raw:Handle,api:&Arc<Api>)->Self{Self{raw,api:api.clone()}} }
struct Pty { raw:Handle, api:Arc<Api> }
impl Drop for Pty {fn drop(&mut self){if !self.raw.is_null(){unsafe{(self.api.close_pty)(self.raw)}; self.raw=std::ptr::null_mut();}}}
struct Attributes {buf:Vec<usize>,api:Arc<Api>,initialized:bool}
impl Attributes {fn raw(&mut self)->Handle{self.buf.as_mut_ptr().cast()}}
impl Drop for Attributes {fn drop(&mut self){if self.initialized{let p=self.raw();unsafe{(self.api.delete)(p)};}}}

#[repr(C)] struct SecurityAttributes { len:u32, descriptor:Handle, inherit:i32 }
fn pipe_pair(api:&Arc<Api>)->Result<(Owned,Owned)> {
 let(mut r,mut w)=(std::ptr::null_mut(),std::ptr::null_mut());
 let mut sa=SecurityAttributes{len:std::mem::size_of::<SecurityAttributes>() as u32, descriptor:std::ptr::null_mut(),inherit:1};
 if unsafe{(api.pipe)(&mut r,&mut w,(&mut sa as *mut SecurityAttributes).cast(),0)}==0 {return Err(api.error("CreatePipe"));}
 Ok((Owned::new(r,api),Owned::new(w,api)))
}
// In a failed startup close both pipe ends before ClosePseudoConsole, which may
// otherwise wait forever for the console host while nobody drains its output.
struct Boot { in_read:Option<Owned>, in_write:Option<Owned>, out_read:Option<Owned>, out_write:Option<Owned>, pty:Option<Pty> }
struct Session { pty:Option<Pty>, process:Owned, job:Option<Owned>, input:Option<Owned>, output:Option<Owned> }
impl Drop for Session {
 fn drop(&mut self) {
  if self.pty.is_some() {
   if let Some(job)=&self.job { unsafe{(self.process.api.job_terminate)(job.raw,1)}; }
   unsafe{(self.process.api.terminate)(self.process.raw,1)};
   drop(self.input.take()); drop(self.output.take()); drop(self.pty.take());
  }
 }
}
fn start(command:&str, number:&str)->Result<Session> {
 let api=Api::load()?;
 let (in_read,in_write)=pipe_pair(&api)?; let (out_read,out_write)=pipe_pair(&api)?;
 let mut raw=std::ptr::null_mut();
 let hr=unsafe{(api.create_pty)(80 | (25<<16),in_read.raw,out_write.raw,0,&mut raw)};
 if hr<0 || raw.is_null(){bail!("CreatePseudoConsole failed (HRESULT 0x{:08x})",hr as u32);}
 let mut boot=Boot{in_read:Some(in_read),in_write:Some(in_write),out_read:Some(out_read),out_write:Some(out_write),pty:Some(Pty{raw,api:api.clone()})};
 let mut size=0usize;unsafe{(api.init)(std::ptr::null_mut(),1,0,&mut size)};
 if size==0 || size>1024*1024 {return Err(api.error("InitializeProcThreadAttributeList size"));}
 let mut attrs=Attributes{buf:vec![0usize;(size+std::mem::size_of::<usize>()-1)/std::mem::size_of::<usize>()],api:api.clone(),initialized:false};
 let ptr=attrs.raw();
 if unsafe{(api.init)(ptr,1,0,&mut size)}==0 {return Err(api.error("InitializeProcThreadAttributeList"));} attrs.initialized=true;
 const PSEUDOCONSOLE:usize=0x0002_0016;
 if unsafe{(api.update)(ptr,0,PSEUDOCONSOLE,boot.pty.as_ref().unwrap().raw,std::mem::size_of::<Handle>(),std::ptr::null_mut(),std::ptr::null_mut())}==0{return Err(api.error("UpdateProcThreadAttribute"));}
 // Run the executable directly; quoted paths and arguments use Windows command-line syntax.
 let line=command.to_string();
 let mut wide:Vec<u16>=line.encode_utf16().chain(std::iter::once(0)).collect();
 let mut startup:StartupInfoEx=unsafe{std::mem::zeroed()};startup.startup.cb=std::mem::size_of::<StartupInfoEx>() as u32;startup.startup.flags=0x100;
 let invalid=std::ptr::null_mut(); startup.startup.stdin=invalid;startup.startup.stdout=invalid;startup.startup.stderr=invalid; startup.attrs=ptr;
 let mut vars:Vec<(String,String)>=std::env::vars_os().map(|(k,v)|(k.to_string_lossy().into_owned(),v.to_string_lossy().into_owned())).filter(|(k,_)| !k.eq_ignore_ascii_case("RETROWEB_DIAL_NUMBER")).collect();
 vars.push(("RETROWEB_DIAL_NUMBER".into(),number.into())); vars.sort_by_key(|(k,_)|k.to_ascii_uppercase());
 let mut env:Vec<u16>=Vec::new(); for (key,value) in vars { env.extend(format!("{key}={value}").encode_utf16());env.push(0); } env.push(0);
 let mut pi:ProcessInfo=unsafe{std::mem::zeroed()};
 const EXTENDED_STARTUPINFO_PRESENT:u32=0x0008_0000 | 0x400 | 4;
 if unsafe{(api.create_process)(std::ptr::null(),wide.as_mut_ptr(),std::ptr::null_mut(),std::ptr::null_mut(),0,EXTENDED_STARTUPINFO_PRESENT,env.as_mut_ptr().cast(),std::ptr::null(),&mut startup.startup,&mut pi)}==0{return Err(api.error("CreateProcessW"));}
 let process=Owned::new(pi.process,&api); let thread=Owned::new(pi.thread,&api);
 let j=unsafe{(api.job_create)(std::ptr::null_mut(),std::ptr::null())};
 let job=if j.is_null(){None}else{let owned=Owned::new(j,&api);if unsafe{(api.job_assign)(owned.raw,process.raw)}!=0{Some(owned)}else{None}};
 if unsafe{(api.resume)(thread.raw)}==u32::MAX { unsafe{(api.terminate)(process.raw,1)}; return Err(api.error("ResumeThread")); }
 drop(thread);
 // The terminal side of each pipe can be closed after the child has started.
 drop(boot.in_read.take());drop(boot.out_write.take());
 Ok(Session{pty:boot.pty.take(),process,job,input:boot.in_write.take(),output:boot.out_read.take()})
}

pub(crate) fn run(port:&mut dyn ModemPort, command:&str, number:&str, _baud:u32, stop:&AtomicBool)->Result<()> {
 let mut serial_out=port.try_clone_modem_port()?;
 let mut session=start(command,number)?;
 let input=session.input.take().unwrap(); let output=session.output.take().unwrap();
 let connect = port.connect_reply(); port.write_all(connect.as_bytes())?; port.flush()?;
 let (tx,rx)=mpsc::sync_channel::<Vec<u8>>(64);
 let output_failed=Arc::new(AtomicBool::new(false)); let output_failed_thread=output_failed.clone();
 let output_thread=std::thread::Builder::new().name("retroweb-conpty-output".into()).spawn(move || {
  let mut decoder=Utf8ToSerial::default();let mut b=[0u8;4096];let mut write_ok=true;
  loop {let mut n=0; let ok=unsafe{(output.api.read)(output.raw,b.as_mut_ptr(),b.len() as u32,&mut n,std::ptr::null_mut())};if ok==0||n==0{break;}
   let converted=decoder.feed(&b[..n as usize]);
   if write_ok && (!converted.is_empty()) { if serial_out.write_all(&converted).and_then(|()|serial_out.flush()).is_err(){write_ok=false; output_failed_thread.store(true,Ordering::Release);} }
  }
 })?;
 let input_thread=std::thread::Builder::new().name("retroweb-conpty-input".into()).spawn(move || {
  while let Ok(bytes)=rx.recv(){let mut offset=0;while offset<bytes.len(){let mut n=0;let ok=unsafe{(input.api.write)(input.raw,bytes[offset..].as_ptr(),(bytes.len()-offset) as u32,&mut n,std::ptr::null_mut())};if ok==0||n==0{return;}offset+=n as usize;}}
 })?;
 let result=(|| -> Result<()> {
  let mut b=[0u8;1024];
  loop {
   if stop.load(Ordering::Acquire){break;}
   if output_failed.load(Ordering::Acquire){bail!("Serial output failed");}
   let state=unsafe{(session.process.api.wait)(session.process.raw,0)};
   if state==0 {break;} if state!=258 {return Err(session.process.api.error("WaitForSingleObject"));}
   match port.read(&mut b){
    Ok(n) if n>0 => {
     let mut bytes=serial_to_utf8(&b[..n]);
     loop { match tx.try_send(bytes) {
      Ok(())=>break,
      Err(mpsc::TrySendError::Disconnected(_))=>bail!("Console input closed"),
      Err(mpsc::TrySendError::Full(b))=>{
       bytes=b;
       if stop.load(Ordering::Acquire) {return Ok(());}
       if output_failed.load(Ordering::Acquire) {bail!("Serial output failed");}
       if unsafe{(session.process.api.wait)(session.process.raw,0)}==0 {return Ok(());}
       std::thread::park_timeout(Duration::from_millis(10));
      }
     }}
    },
    Ok(_) => std::thread::park_timeout(Duration::from_millis(5)),
    Err(e) if matches!(e.kind(),io::ErrorKind::TimedOut|io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},
    Err(e)=>return Err(e.into()),
   }
  }
  Ok(())
 })();
 drop(tx);
 if !stop.load(Ordering::Acquire) && result.is_ok() { std::thread::park_timeout(Duration::from_millis(200)); }
 // End descendants before waiting on the console or its I/O threads.
 if let Some(job)=&session.job { unsafe{(session.process.api.job_terminate)(job.raw,1)}; }
 if stop.load(Ordering::Acquire) || result.is_err() {unsafe{(session.process.api.terminate)(session.process.raw,1)};}
 // Keep reading the output on its own thread while ClosePseudoConsole drains.
 drop(session.pty.take());
 let _=input_thread.join(); let _=output_thread.join();
 result?;
 if !stop.load(Ordering::Acquire){port.write_all(b"\r\nNO CARRIER\r\n")?;port.flush()?;}
 Ok(())
}
