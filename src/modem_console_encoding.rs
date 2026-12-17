//! Conversion between a vintage CP437 serial terminal and a UTF-8 console.
const HIGH: [char;128] = [
'\u{00c7}','\u{00fc}','\u{00e9}','\u{00e2}','\u{00e4}','\u{00e0}','\u{00e5}','\u{00e7}','\u{00ea}','\u{00eb}','\u{00e8}','\u{00ef}','\u{00ee}','\u{00ec}','\u{00c4}','\u{00c5}',
'\u{00c9}','\u{00e6}','\u{00c6}','\u{00f4}','\u{00f6}','\u{00f2}','\u{00fb}','\u{00f9}','\u{00ff}','\u{00d6}','\u{00dc}','\u{00a2}','\u{00a3}','\u{00a5}','\u{20a7}','\u{0192}',
'\u{00e1}','\u{00ed}','\u{00f3}','\u{00fa}','\u{00f1}','\u{00d1}','\u{00aa}','\u{00ba}','\u{00bf}','\u{2310}','\u{00ac}','\u{00bd}','\u{00bc}','\u{00a1}','\u{00ab}','\u{00bb}',
'\u{2591}','\u{2592}','\u{2593}','\u{2502}','\u{2524}','\u{2561}','\u{2562}','\u{2556}','\u{2555}','\u{2563}','\u{2551}','\u{2557}','\u{255d}','\u{255c}','\u{255b}','\u{2510}',
'\u{2514}','\u{2534}','\u{252c}','\u{251c}','\u{2500}','\u{253c}','\u{255e}','\u{255f}','\u{255a}','\u{2554}','\u{2569}','\u{2566}','\u{2560}','\u{2550}','\u{256c}','\u{2567}',
'\u{2568}','\u{2564}','\u{2565}','\u{2559}','\u{2558}','\u{2552}','\u{2553}','\u{256b}','\u{256a}','\u{2518}','\u{250c}','\u{2588}','\u{2584}','\u{258c}','\u{2590}','\u{2580}',
'\u{03b1}','\u{00df}','\u{0393}','\u{03c0}','\u{03a3}','\u{03c3}','\u{00b5}','\u{03c4}','\u{03a6}','\u{0398}','\u{03a9}','\u{03b4}','\u{221e}','\u{03c6}','\u{03b5}','\u{2229}',
'\u{2261}','\u{00b1}','\u{2265}','\u{2264}','\u{2320}','\u{2321}','\u{00f7}','\u{2248}','\u{00b0}','\u{2219}','\u{00b7}','\u{221a}','\u{207f}','\u{00b2}','\u{25a0}','\u{00a0}'];

pub(crate) fn serial_to_utf8(input: &[u8]) -> Vec<u8> {
    let mut out=String::with_capacity(input.len());
    for &b in input { out.push(if b<128 {char::from(b)} else {HIGH[(b-128) as usize]}); }
    out.into_bytes()
}

#[derive(Default)]
pub(crate) struct Utf8ToSerial { partial: Vec<u8> }
impl Utf8ToSerial {
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.partial.extend_from_slice(bytes);
        let mut out=Vec::with_capacity(self.partial.len());
        let mut consumed=0;
        while consumed<self.partial.len() {
            match std::str::from_utf8(&self.partial[consumed..]) {
                Ok(text) => { append_chars(text,&mut out); consumed=self.partial.len(); },
                Err(e) => {
                    let good=e.valid_up_to();
                    if good>0 { append_chars(std::str::from_utf8(&self.partial[consumed..consumed+good]).unwrap(),&mut out);consumed+=good; }
                    match e.error_len() { Some(n)=>{out.push(b'?');consumed+=n},None=>break }
                }
            }
        }
        self.partial.drain(..consumed); out
    }
}
fn append_chars(text: &str, out: &mut Vec<u8>) {
    for c in text.chars() {
        if c.is_ascii() {out.push(c as u8)}
        else if let Some(i)=HIGH.iter().position(|x|*x==c) {out.push(128+i as u8)}
        else {out.push(b'?')}
    }
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn streaming_cp437_and_vt() {
        assert_eq!(serial_to_utf8(b"\x1b[31m\x82\xb3"),"\x1b[31mé│".as_bytes());
        let mut d=Utf8ToSerial::default(); assert_eq!(d.feed(b"\x1b[31m\xc3"),b"\x1b[31m");
        assert_eq!(d.feed(b"\xa9\xe2\x94"),b"\x82");assert_eq!(d.feed(b"\x82!"),b"\xb3!");
        assert_eq!(d.feed("💾".as_bytes()),b"?");
    }
}
