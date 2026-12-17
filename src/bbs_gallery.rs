//! Read-only, operator-installed ANSI/ASCII/XBin gallery.
use std::{fs,io::{self,Read},path::{Path,PathBuf}};
use super::{Display,Session};
const LIMIT:u64=1024*1024;
const MAX_ENTRIES:usize=1000;
#[derive(Clone)]
enum Source { File(PathBuf), Zip(PathBuf,usize) }
#[derive(Clone)]
struct Item {label:String,ext:String,source:Source}
fn ext(name:&str)->Option<String>{let e=Path::new(name).extension()?.to_str()?.to_ascii_lowercase();if matches!(e.as_str(),"ans"|"asc"|"nfo"|"diz"|"xb"|"xbin") {Some(e)} else {None}}
fn safe_label(s:&str)->String{s.chars().filter(|c|(' '..='~').contains(c)).take(62).collect()}
fn scan_dir(path:&Path,prefix:&str,depth:usize,out:&mut Vec<Item>)->io::Result<()> {
    if depth>4 || out.len()>=MAX_ENTRIES{return Ok(())}
    let mut entries:Vec<_>=fs::read_dir(path)?.filter_map(Result::ok).collect();entries.sort_by_key(|e|e.file_name().to_ascii_lowercase());
    for entry in entries {
        if out.len()>=MAX_ENTRIES{break}
        let kind=entry.file_type()?;if kind.is_symlink(){continue}
        let Some(n)=entry.file_name().to_str().map(str::to_owned) else{continue};let label=if prefix.is_empty(){n.clone()}else{format!("{prefix}/{n}")};
        if kind.is_dir() {scan_dir(&entry.path(),&label,depth+1,out)?;continue}
        if !kind.is_file(){continue}
        if let Some(e)=ext(&n) {if entry.metadata()?.len()<=LIMIT {out.push(Item{label:safe_label(&label),ext:e,source:Source::File(entry.path())});}continue;}
        if n.to_ascii_lowercase().ends_with(".zip") {
            let Ok(f)=fs::File::open(entry.path()) else{continue};let Ok(mut z)=zip::ZipArchive::new(f) else{continue};
            for i in 0..z.len().min(MAX_ENTRIES) {
                if out.len()>=MAX_ENTRIES{break}
                let Ok(file)=z.by_index(i) else{continue};if file.is_dir()||file.size()>LIMIT||file.unix_mode().is_some_and(|m|m&0o170000==0o120000){continue}
                let name=file.name();let Some(e)=ext(name) else{continue};
                let sl=safe_label(&format!("{label}/{name}"));if !sl.is_empty(){out.push(Item{label:sl,ext:e,source:Source::Zip(entry.path(),i)});}
            }
        }
    }
    Ok(())
}
fn read(item:&Item)->io::Result<Vec<u8>> {
    let mut out=Vec::new();match &item.source {
        Source::File(p)=>{let m=fs::symlink_metadata(p)?;if !m.file_type().is_file()||m.len()>LIMIT{return Err(io::ErrorKind::InvalidData.into())} fs::File::open(p)?.take(LIMIT+1).read_to_end(&mut out)?;},
        Source::Zip(p,i)=>{let f=fs::File::open(p)?;let mut z=zip::ZipArchive::new(f).map_err(io::Error::other)?;let f=z.by_index(*i).map_err(io::Error::other)?;if f.size()>LIMIT{return Err(io::ErrorKind::InvalidData.into())}f.take(LIMIT+1).read_to_end(&mut out)?;},
    } if out.len() as u64>LIMIT{return Err(io::ErrorKind::InvalidData.into())}Ok(out)
}
fn sauce_cut(data:&[u8])->usize {
    if data.len()>=128 && &data[data.len()-128..data.len()-123]==b"SAUCE" {
        let sauce=data.len()-128;let count=data[sauce+104] as usize;let comments=5+count*64;
        let end=if count>0 && sauce>=comments && &data[sauce-comments..sauce-comments+5]==b"COMNT" {sauce-comments}else{sauce};
        if end>0 && data[end-1]==0x1a {end-1}else{end}
    }else{data.len()}
}
// Allow only bounded standard cursor/color CSI; strip OSC, RIP and device queries.
fn sanitize(data:&[u8])->Vec<u8> {
    let mut out=Vec::new();let mut i=0;
    while i<data.len() {
        let b=data[i];i+=1;
        if b==27 {
            if i<data.len() && data[i]==b'[' {
                let start=i-1;i+=1;let n=i;while i<data.len() && i-n<32 && (data[i].is_ascii_digit()||data[i]==b';'){i+=1}
                if i<data.len() && matches!(data[i],b'm'|b'H'|b'f'|b'A'|b'B'|b'C'|b'D'|b'J'|b'K'|b's'|b'u') {i+=1;out.extend_from_slice(&data[start..i]);}
            }else{while i<data.len() && data[i]!=7 && data[i]!=b'\n' && i<4096{i+=1;}if i<data.len() && data[i]==7{i+=1;}}
        }else if b>=32 || matches!(b,b'\r'|b'\n'|b'\t'|8) {out.push(b);}
    } out
}
fn xbin(data:&[u8])->io::Result<(Vec<u8>,String)> {
    if data.len()<11 || &data[..5]!=b"XBIN\x1a" {return Err(io::ErrorKind::InvalidData.into())}
    let w=u16::from_le_bytes([data[5],data[6]]) as usize;let h=u16::from_le_bytes([data[7],data[8]]) as usize;
    let fh=data[9] as usize;let flags=data[10];if w==0||w>160||h==0||h>2048||fh==0||fh>32||flags&0xe0!=0{return Err(io::ErrorKind::InvalidData.into())}
    let mut pos=11usize;let mut warnings=Vec::new();
    if flags&1!=0 {pos+=48;warnings.push("custom palette approximated by standard ANSI colors");}
    if flags&2!=0 {pos+=fh*if flags&16!=0 {512}else{256};warnings.push("custom font approximated using terminal CP437");}
    if flags&8!=0 {warnings.push("bright backgrounds may display as blink on some terminals");}
    if w>80 {warnings.push("wide artwork is shown in successive 80-column vertical panels");}
    if pos>data.len(){return Err(io::ErrorKind::UnexpectedEof.into())}
    let cells=w.checked_mul(h).ok_or(io::ErrorKind::InvalidData)?;let mut raw=Vec::with_capacity(cells*2);
    if flags&4==0 {let n=cells*2;if pos+n>data.len(){return Err(io::ErrorKind::UnexpectedEof.into())}raw.extend_from_slice(&data[pos..pos+n]);}
    else {while raw.len()<cells*2 {
        if pos>=data.len(){return Err(io::ErrorKind::UnexpectedEof.into())}let t=data[pos];pos+=1;let count=(t as usize&63)+1;
        if raw.len()+count*2>cells*2{return Err(io::ErrorKind::InvalidData.into())}
        let need=match t>>6{0=>count*2,1|2=>count+1,_=>2};if pos+need>data.len(){return Err(io::ErrorKind::UnexpectedEof.into())}
        match t>>6 {
            0=>{raw.extend_from_slice(&data[pos..pos+need]);},
            1=>{let ch=data[pos];for a in &data[pos+1..pos+need]{raw.extend_from_slice(&[ch,*a]);}},
            2=>{let a=data[pos];for ch in &data[pos+1..pos+need]{raw.extend_from_slice(&[*ch,a]);}},
            _=>for _ in 0..count {raw.extend_from_slice(&data[pos..pos+2]);},
        }pos+=need;
    }}
    // XBin color order is VGA (blue before red); ANSI order is red before blue.
    let map=[30,34,32,36,31,35,33,37];let mut out=Vec::new();let mut last=256u16;
    for panel in 0..w.div_ceil(80) {for row in 0..h {for col in panel*80..((panel+1)*80).min(w) {
        let i=2*(row*w+col);let ch=raw[i];let attr=raw[i+1];if u16::from(attr)!=last {
            let fg=map[(attr&7)as usize];let bg=map[((attr>>4)&7)as usize]+10;
            let bold=if attr&8!=0 {1}else{22};let blink=if attr&128!=0 {5}else{25};
            out.extend_from_slice(format!("\x1b[0;{bold};{blink};{fg};{bg}m").as_bytes());last=u16::from(attr);
        }out.push(if ch<32 || ch==127 {b' '}else{ch});
    }out.extend_from_slice(b"\x1b[0m\r\n");last=256;}}
    Ok((out,warnings.join("; ")))
}
fn show(s:&mut Session<'_>,item:&Item,display:Display)->io::Result<bool> {
    let bytes=match read(item){Ok(b)=>b,Err(_)=>{s.output("Unable to read artwork.\r\n")?;return Ok(true)}};
    let (data,warn)=if item.ext=="xb"||item.ext=="xbin" {match xbin(&bytes){Ok(x)=>x,Err(_)=>{s.output("Unsupported or damaged XBin artwork.\r\n")?;return Ok(true)}}}else{(sanitize(&bytes[..sauce_cut(&bytes)]),String::new())};
    if display==Display::Rip {super::rip_text_mode(s)?;s.output("!|E\r\n\x1b[1!")?;}
    s.output(&format!("\r\nViewing {}\r\n",item.label))?;if !warn.is_empty(){s.output(&format!("Display note: {warn}.\r\n"))?;}
    s.output("Press Enter to view, then Enter for more or Q to stop: ")?;let Some(v)=s.line(1)? else{return Ok(false)};if v.eq_ignore_ascii_case("q"){if display==Display::Rip{s.output("\x1b[2!")?;}return Ok(true)}
    s.output("\x1b[0m\x1b[2J\x1b[H")?;
    let mut pos=0;while pos<data.len(){let mut end=pos;let mut lines=0;while end<data.len() && lines<20 {if data[end]==b'\n'{lines+=1}end+=1;}
        s.port.write_all(&data[pos..end])?;s.port.flush()?;pos=end;if pos<data.len(){s.output("\x1b[0m\r\n[Enter] More / [Q] Stop: ")?;let Some(v)=s.line(1)? else{return Ok(false)};if v.eq_ignore_ascii_case("q"){break}}
    }
    s.output("\x1b[0m\r\n[Enter] Return to gallery: ")?;let ok=s.line(1)?.is_some();if display==Display::Rip{s.output("\x1b[2!")?;}Ok(ok)
}
pub(super) fn menu(s:&mut Session<'_>,board:&Path,display:Display)->io::Result<bool> {
    let root=board.join("gallery");fs::create_dir_all(&root)?;let mut items=Vec::new();scan_dir(&root,"",0,&mut items)?;
    let desktop=display==Display::Rip && s.rip_theme==super::RipTheme::Desktop;
    let page_size=if desktop {5} else {7};
    let mut page=0usize;loop {
        let start=page*page_size;
        if desktop {
            let total=items.len().max(1).div_ceil(page_size);
            let title=format!("ART GALLERY - PAGE {}/{}",page+1,total);
            let rows:Vec<(String,String)>=items.iter().skip(start).take(page_size).enumerate().map(|(i,item)|(format!("[{}] {}",i+1,item.label),(i+1).to_string())).collect();
            super::desktop_list(s,&title,&[("[P] PREV","P"),("[N] NEXT","N"),("[0] CLOSE","0")],&rows,"No artwork. Ask the sysop to add a folder or ZIP.","[N] Next  [P] Previous  [0] Back: ")?;
        } else {
            if display==Display::Rip {
                let mut labels:Vec<String>=items.iter().skip(start).take(7).enumerate().map(|(i,_)|format!("[{}] ART",i+1)).collect();
                let mut vals:Vec<String>=(1..=labels.len()).map(|n|n.to_string()).collect();labels.push("[N] NEXT".into());vals.push("N".into());labels.push("[0] BACK".into());vals.push("0".into());
                let opts:Vec<_>=labels.iter().zip(vals.iter()).map(|(a,b)|(a.as_str(),b.as_str())).collect();super::rip_toolbar(s,"ART GALLERY",&opts)?;
            }
            s.output(&format!("\r\n--- ART GALLERY / page {} ---\r\n",page+1))?;
            if items.is_empty(){s.output("No artwork. The sysop can add folders or ZIPs to data/bbs/gallery/.\r\n")?;}
            for (i,item) in items.iter().skip(start).take(7).enumerate(){s.output(&format!("[{}] {}\r\n",i+1,item.label))?;}
            s.output("[N] Next  [P] Previous  [0] Back: ")?;
        }
        let Some(c)=s.line(3)? else{return Ok(false)};
        match c.to_ascii_uppercase().as_str(){"0"|""=>return Ok(true),"N" if start+page_size<items.len()=>page+=1,"P" if page>0=>page-=1,_=>{
            if let Ok(n)=c.parse::<usize>() {if (1..=page_size).contains(&n){if let Some(item)=items.get(start+n-1){if !show(s,item,display)?{return Ok(false)}}}}
        }}
    }
}
