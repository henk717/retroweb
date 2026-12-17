//! Non-streaming com0com paired-DTE speed query protocol.
//! Escape byte zero is essential: it disables stream insertion, so PPP bytes
//! and terminal data pass unchanged. Never request the RXCLEAR option.
pub(crate) const QUERY_CAPS: u32 = u32::MAX;
pub(crate) const QUERY_BAUD: u32 = 0x0100_0100; // GET | ENABLE_RBR
pub(crate) fn request(options:u32)->[u8;9] {
    let mut input=[0u8;9];input[1..5].copy_from_slice(b"c0c\0");
    input[5..].copy_from_slice(&options.to_le_bytes());input
}
pub(crate) fn supports(reply:&[u8])->bool {
    reply.len()==8 && &reply[..4]==b"c0c\0" &&
    (u32::from_le_bytes(reply[4..8].try_into().unwrap()) & QUERY_BAUD)==QUERY_BAUD
}
pub(crate) fn baud(reply:&[u8])->Option<u32> {
    if reply.len()!=6 || reply[0]!=0 || reply[1]!=16 {return None;}
    let n=u32::from_le_bytes(reply[2..6].try_into().unwrap());
    if n>0 {Some(n)} else {None}
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn protocol_disables_stream_insertion_and_never_clears_rx(){
        let req=request(QUERY_BAUD);assert_eq!(req[0],0);assert_eq!(&req[1..5],b"c0c\0");assert_eq!(u32::from_le_bytes(req[5..9].try_into().unwrap()) & 0x0200_0000,0);
        assert_eq!(request(QUERY_CAPS)[0],0);
    }
    #[test] fn validates_support_and_speed(){
        let mut caps=b"c0c\0\0\0\0\0".to_vec();caps[4..].copy_from_slice(&QUERY_BAUD.to_le_bytes());assert!(supports(&caps));
        caps[0]=b'x';assert!(!supports(&caps));assert!(!supports(b"c0c\0"));
        caps[0]=b'c';caps[4..].copy_from_slice(&0u32.to_le_bytes());assert!(!supports(&caps));
        let mut r=[0,16,0,0,0,0];assert_eq!(baud(&r),None);
        for n in [1200u32,9600,57600,115200,921600] {r[2..].copy_from_slice(&n.to_le_bytes());assert_eq!(baud(&r),Some(n));}
        r[1]=17;assert_eq!(baud(&r),None);assert_eq!(baud(&r[..5]),None);
    }
}
