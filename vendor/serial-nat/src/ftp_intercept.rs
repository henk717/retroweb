//! Private PPP FTP data-channel coordination; never used on raw-network links.
use std::{collections::VecDeque, net::{Ipv4Addr,SocketAddrV4}, sync::{Mutex,OnceLock,atomic::{AtomicU64,Ordering}}, time::{Instant,Duration}};
static NEXT: AtomicU64 = AtomicU64::new(1);
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
#[derive(Default)] struct State { passive: Vec<(u64,Ipv4Addr,u16,Instant)>, active: VecDeque<(u64,Ipv4Addr,u16,SocketAddrV4,Instant)> }
fn state()->&'static Mutex<State>{STATE.get_or_init(||Mutex::new(State::default()))}
pub(crate) fn new_bridge_id()->u64 {NEXT.fetch_add(1,Ordering::Relaxed)}
/// Register an ephemeral loopback listener for one intercepted FTP data channel.
pub fn register_passive(bridge:u64,server:Ipv4Addr,port:u16) {let mut s=state().lock().unwrap();s.passive.retain(|x|x.3>Instant::now());s.passive.push((bridge,server,port,Instant::now()+Duration::from_secs(60)));}
pub fn unregister_passive(bridge:u64,server:Ipv4Addr,port:u16) {state().lock().unwrap().passive.retain(|x|!(x.0==bridge&&x.1==server&&x.2==port));}
pub(crate) fn is_passive(bridge:u64,server:Ipv4Addr,port:u16,gateway:Ipv4Addr)->bool {let mut s=state().lock().unwrap();s.passive.retain(|x|x.3>Instant::now());s.passive.iter().any(|x|x.0==bridge && (x.1==server||server==gateway) && x.2==port)}
/// Queue a server-to-guest connection for FTP PORT mode. The endpoint is
/// loopback-only and the caller has already validated the guest PORT address.
pub fn request_active(bridge:u64,server:Ipv4Addr,guest_port:u16,listener:SocketAddrV4) {let mut s=state().lock().unwrap();s.active.retain(|x|x.4>Instant::now());s.active.push_back((bridge,server,guest_port,listener,Instant::now()+Duration::from_secs(30)));}
pub(crate) fn take_active(bridge:u64)->Vec<(Ipv4Addr,u16,SocketAddrV4)> {let mut s=state().lock().unwrap();let now=Instant::now();let mut out=Vec::new();s.active.retain(|x|{if x.4<=now {false} else if x.0==bridge {out.push((x.1,x.2,x.3));false} else {true}});out}
pub(crate) fn clear(bridge:u64) {let mut s=state().lock().unwrap();s.active.retain(|x|x.0!=bridge);s.passive.retain(|x|x.0!=bridge);}
