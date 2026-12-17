// Exercise the actual APE Win32 adapter against simulated DeviceIoControl.
// This is not a substitute for a real Windows/com0com test.
use std::{ffi::{c_char,c_void,CStr},io::{Read,Write},sync::atomic::{AtomicU32,Ordering}};
#[path="../../../src/modem_peer_speed.rs"] mod modem_peer_speed;
#[path="../../../src/modem_windows.rs"] mod modem_windows;
static SPEED:AtomicU32=AtomicU32::new(57600);static MODE:AtomicU32=AtomicU32::new(1);static CALLS:AtomicU32=AtomicU32::new(0);
unsafe extern "win64" fn create(_: *const u16,_:u32,_:u32,_:*mut c_void,_:u32,_:u32,_:*mut c_void)->*mut c_void{1usize as _}
unsafe extern "win64" fn one(_: *mut c_void)->i32{1}
unsafe extern "win64" fn getstate(_: *mut c_void,_:*mut c_void)->i32{1}
unsafe extern "win64" fn twoptr(_: *mut c_void,_:*const c_void)->i32{1}
unsafe extern "win64" fn setup(_: *mut c_void,_:u32,_:u32)->i32{1}
unsafe extern "win64" fn purge(_: *mut c_void,_:u32)->i32{1}
unsafe extern "win64" fn device(_: *mut c_void,code:u32,input:*const c_void,n:u32,output:*mut c_void,outn:u32,got:*mut u32,_:*mut c_void)->i32{
 assert_eq!(code,0x1b007c);assert_eq!(n,9);let data=std::slice::from_raw_parts(input as *const u8,9);assert_eq!(&data[..5],b"\0c0c\0");
 let options=u32::from_le_bytes(data[5..].try_into().unwrap());CALLS.fetch_add(1,Ordering::Relaxed);
 if MODE.load(Ordering::Relaxed)==0{return 0;}
 let resp=if options==u32::MAX {let mut v=b"c0c\0\0\0\0\0".to_vec();v[4..].copy_from_slice(&0x01000100u32.to_le_bytes());v}
 else {assert_eq!(options,0x01000100);let mut v=vec![0,16];v.extend(SPEED.load(Ordering::Relaxed).to_le_bytes());v};
 assert!(outn>=resp.len() as u32);std::ptr::copy_nonoverlapping(resp.as_ptr(),output as *mut u8,resp.len());*got=resp.len() as u32;1
}
unsafe extern "win64" fn read(_: *mut c_void,b:*mut c_void,n:u32,got:*mut u32,_:*mut c_void)->i32{let sample=[0,255,0x7e,0x11,0x13];let count=(n as usize).min(sample.len());std::ptr::copy_nonoverlapping(sample.as_ptr(),b as *mut u8,count);*got=count as u32;1}
unsafe extern "win64" fn write(_: *mut c_void,_:*const c_void,n:u32,got:*mut u32,_:*mut c_void)->i32{*got=n;1}
unsafe extern "win64" fn duplicate(_: *mut c_void,_:*mut c_void,_:*mut c_void,p:*mut *mut c_void,_:u32,_:i32,_:u32)->i32{*p=1usize as _;1}
unsafe extern "win64" fn process()->*mut c_void{1usize as _}
unsafe extern "win64" fn error()->u32{1}
unsafe extern "win64" fn query(_: *const u16,_:*mut u16,_:u32)->u32{0}
#[no_mangle] unsafe extern "C" fn LoadLibraryA(_:*const u8)->*mut c_void{1usize as _}
#[no_mangle] unsafe extern "C" fn GetProcAddress(_:*mut c_void,n:*const u8)->*mut c_void{
 let name=CStr::from_ptr(n as *const c_char).to_str().unwrap();(match name{
 "CreateFileW"=>create as usize,"GetCommState"|"GetCommModemStatus"=>getstate as usize,
 "SetCommState"|"SetCommTimeouts"=>twoptr as usize,"SetupComm"=>setup as usize,"PurgeComm"=>purge as usize,
 "DeviceIoControl"=>device as usize,"ReadFile"=>read as usize,"WriteFile"=>write as usize,
 "FlushFileBuffers"|"CloseHandle"=>one as usize,"DuplicateHandle"=>duplicate as usize,
 "GetCurrentProcess"=>process as usize,"GetLastError"=>error as usize,"QueryDosDeviceW"=>query as usize,_=>panic!("{name}")}) as *mut c_void
}
fn main(){
 let mut p=modem_windows::WindowsSerialPort::open("COM3",115200,40).unwrap();assert_eq!(p.client_baud(),Some(57600));
 SPEED.store(9600,Ordering::Relaxed);assert_eq!(p.client_baud(),Some(9600));let mut bytes=[0u8;5];assert_eq!(p.read(&mut bytes).unwrap(),5);assert_eq!(bytes,[0,255,0x7e,0x11,0x13]);p.write_all(&bytes).unwrap();drop(p);
 MODE.store(0,Ordering::Relaxed);let before=CALLS.load(Ordering::Relaxed);let p=modem_windows::WindowsSerialPort::open("COM3",115200,40).unwrap();assert_eq!(p.client_baud(),None);assert_eq!(CALLS.load(Ordering::Relaxed),before+1);
 println!("PASS: APE Win32 adapter capability detection, remote-speed query and binary transparency with simulated driver");
}
