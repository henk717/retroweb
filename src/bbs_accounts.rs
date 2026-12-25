//! Local BBS accounts; passwords are never written or echoed in plaintext.
use std::{fs,io,path::Path,time::Duration};
use serde::{Deserialize,Serialize};
use openssl::{hash::MessageDigest,pkcs5,rand::rand_bytes};
use super::{Display,Session,RipTheme};

static ACCOUNTS_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const ROUNDS: usize = 180_000;
#[derive(Serialize,Deserialize)]
struct Account { name: String, salt: String, hash: String, iterations: usize,
    #[serde(default)] rip_theme: RipTheme,
}
fn load(path: &Path) -> io::Result<Vec<Account>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData,e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn hash(password: &str, salt: &[u8], rounds: usize) -> io::Result<[u8;32]> {
    let mut out=[0u8;32];
    pkcs5::pbkdf2_hmac(password.as_bytes(),salt,rounds,MessageDigest::sha256(),&mut out)
        .map_err(|e| io::Error::new(io::ErrorKind::Other,e))?;
    Ok(out)
}
fn verify(a:&Account,p:&str)->io::Result<bool> {
    let salt=hex::decode(&a.salt).unwrap_or_default();
    let expected=hex::decode(&a.hash).unwrap_or_default();
    if salt.len()!=16 || expected.len()!=32 || !(10_000..=2_000_000).contains(&a.iterations) { return Ok(false); }
    let actual=hash(p,&salt,a.iterations)?;
    Ok(openssl::memcmp::eq(&actual,&expected))
}
fn valid_name(n:&str)->bool {
    (3..=24).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b' '|b'_'|b'-')) && n.trim()==n
}
fn save(path:&Path, accounts:&[Account])->io::Result<()> {
    let data=serde_json::to_vec_pretty(accounts).map_err(|e|io::Error::new(io::ErrorKind::InvalidData,e))?;
    let tmp=path.with_extension("json.new");
    { let mut o=fs::OpenOptions::new();o.write(true).create(true).truncate(true);
      #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
      let mut f=o.open(&tmp)?;use std::io::Write;f.write_all(&data)?;f.sync_all()?; }
    // Same-directory rename replaces the existing file on Unix and Cosmopolitan.
    fs::rename(tmp,path)
}
// Re-read at commit time, not before waiting for a caller to confirm.
fn register(path: &Path, name: &str, password: &str) -> io::Result<bool> {
    let mut salt = [0u8; 16];
    rand_bytes(&mut salt).map_err(|e| io::Error::other(e))?;
    let digest = hash(password, &salt, ROUNDS)?;
    let _guard = ACCOUNTS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut users = load(path)?;
    if users.iter().any(|u| u.name.eq_ignore_ascii_case(name)) { return Ok(false); }
    users.push(Account { name: name.into(), salt: hex::encode(salt), hash: hex::encode(digest),
        iterations: ROUNDS, rip_theme: RipTheme::Desktop });
    save(path, &users)?;
    Ok(true)
}

#[cfg(feature = "experimental-doors")]
pub(super) fn user_number(board: &Path, name: &str) -> io::Result<usize> {
    load(&board.join("accounts.json"))?.iter().position(|u| u.name.eq_ignore_ascii_case(name))
        .map(|i| i + 1).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "BBS account not found"))
}

fn secret(s:&mut Session<'_>)->io::Result<Option<String>> {
    let mut bytes=Vec::new();
    loop {
        let Some(ch)=s.byte()? else { return Ok(None) };
        match ch {
            b'\n' if bytes.is_empty()=>{},
            b'\r'|b'\n'=>{s.output("\r\n")?;return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));},
            8|127=>{bytes.pop();},
            32..=126 if bytes.len()<64=>bytes.push(ch),
            _=>{}
        }
    }
}
fn toolbar(s:&mut Session<'_>, display:Display, title:&str, opts:&[(&str,&str)])->io::Result<()> {
    if display==Display::Rip {
        super::rip_toolbar(s,title,opts)?;
        if s.rip_theme == RipTheme::Classic {
            s.output(&format!("!|c0E|@0F1L*  RETROWEB EXCHANGE  /  NODE {:02}\r\n!|c0B|@0F1YREGISTERED CALLERS  -  8 DATA / NO PARITY / 1 STOP\r\n", s.node))?;
        }
    } Ok(())
}
pub(super) fn login_screen(s:&mut Session<'_>, display:Display)->io::Result<()> {
    toolbar(s,display,"THE EXCHANGE / LOGIN",&[("[L] LOGIN","L"),("[N] SIGN UP","N"),("[G] GOODBYE","G")])?;
    s.output("\r\n[L] Log in   [N] Create account   [G] Goodbye\r\nChoice: ")
}
// Retains the late RIP response detector for the initial choice prompt.
pub(super) fn authenticate(s:&mut Session<'_>, board:&Path, display:&mut Display)->io::Result<Option<String>> {
    let path=board.join("accounts.json");
    for _ in 0..6 {
        if *display == Display::Rip && s.rip_theme == RipTheme::Desktop { return desktop_authenticate(s, &path); }
        login_screen(s,*display)?;
        let Some(choice)=s.login_line(8,display)? else{return Ok(None)};
        if choice == "\0RIP_FORM" { continue; }
        let c=choice.chars().next().map(|c|c.to_ascii_uppercase());
        if c==Some('G') {return Ok(None)}
        if c!=Some('L') && c!=Some('N') {s.output("Choose L, N or G.\r\n")?;continue;}
        let new=c==Some('N');
        toolbar(s,*display,if new {"CREATE ACCOUNT"} else {"ACCOUNT LOGIN"},&[])?;
        s.output("\r\nHandle (3-24 letters, digits, spaces, _ or -): ")?;
        let Some(name)=s.line(24)? else{return Ok(None)};
        if !valid_name(&name){s.output("Invalid handle.\r\n")?;continue;}
        let users=load(&path)?;
        let idx=users.iter().position(|u|u.name.eq_ignore_ascii_case(&name));
        if new && idx.is_some(){s.output("That handle is already registered.\r\n")?;continue;}
        s.output("Password (not echoed): ")?;
        let Some(password)=secret(s)? else{return Ok(None)};
        if new {
            if password.len()<6 || password.len()>64 {s.output("Use 6 to 64 characters.\r\n")?;continue;}
            s.output("Confirm password: ")?;
            let Some(confirm)=secret(s)? else{return Ok(None)};
            if password!=confirm {s.output("Passwords did not match.\r\n")?;continue;}
            if !register(&path, &name, &password)? {s.output("That handle is already registered.\r\n")?;continue;}
            s.output("Account created.\r\n")?;return Ok(Some(name));
        }
        if let Some(i)=idx { if verify(&users[i],&password)? {return Ok(Some(users[i].name.clone()));} }
        // Delay all failed logins; do not disclose whether a handle exists.
        std::thread::park_timeout(Duration::from_secs(1));
        s.output("Invalid handle or password.\r\n")?;
    }
    s.output("Too many attempts. Goodbye.\r\n")?;Ok(None)
}

/// An absent preference on old accounts intentionally defaults to the new desktop.
pub(super) fn rip_theme(board:&Path, name:&str)->io::Result<RipTheme> {
    Ok(load(&board.join("accounts.json"))?.iter().find(|a|a.name.eq_ignore_ascii_case(name)).map(|a|a.rip_theme).unwrap_or_default())
}
pub(super) fn set_rip_theme(board:&Path, name:&str, theme:RipTheme)->io::Result<()> {
    let _guard = ACCOUNTS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path=board.join("accounts.json"); let mut users=load(&path)?;
    let account=users.iter_mut().find(|a|a.name.eq_ignore_ascii_case(name)).ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"BBS account not found"))?;
    account.rip_theme=theme; save(&path,&users)
}

// Native RIP logon dialog. The host owns the two input buffers; passwords are
// masked before any bytes are sent. Mouse regions send control-key events,
// while Tab/Enter and ordinary typing work without a mouse.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoginFocus { User, Password, Confirm }
struct LoginForm { name:String, password:String, confirm:String, checked_name:String, signup:bool, focus:LoginFocus }
impl LoginForm {
    fn new()->Self {Self{name:String::new(),password:String::new(),confirm:String::new(),checked_name:String::new(),signup:false,focus:LoginFocus::User}}
}
fn n(x:usize)->String { const D:&[u8]=b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"; format!("{}{}",D[x/36] as char,D[x%36] as char) }
fn xy(a:usize,b:usize,c:usize,d:usize)->String {format!("{}{}{}{}",n(a),n(b),n(c),n(d))}
fn pos(a:usize,b:usize)->String {format!("{}{}",n(a),n(b))}
fn field_row(which:LoginFocus)->usize {match which {LoginFocus::User=>18, LoginFocus::Password=>22, LoginFocus::Confirm=>26}}
fn paint_field(s:&mut Session<'_>,f:&LoginForm,which:LoginFocus)->io::Result<()> {
    let val=match which {LoginFocus::User=>f.name.clone(),LoginFocus::Password=>"*".repeat(f.password.len().min(30)),LoginFocus::Confirm=>"*".repeat(f.confirm.len().min(30))};
    let row=field_row(which);
    // Reset the viewport, erase the previous value, and return to the caret.
    s.output(&format!("\r\n!|w{}10\r\n\x1b[0;30;47m\x1b[1;1H{}\x1b[1;1H{}",xy(20,row,60,row+1)," ".repeat(32),val))
}
fn focus_field(s:&mut Session<'_>,f:&mut LoginForm,which:LoginFocus)->io::Result<()> {
    if which==LoginFocus::Confirm && !f.signup {return Ok(());}
    f.focus=which;paint_field(s,f,which)
}
fn draw_login_form(s:&mut Session<'_>,f:&LoginForm,status:&str)->io::Result<()> {
    let action=if f.signup {"[CREATE]"} else {"[NEW USER]"};
    super::rip_desktop_window(s,if f.signup {"CREATE YOUR ACCOUNT"} else {"WELCOME TO RETROWEB"},&[("[SIGN IN]","^L"),(action,"^N"),("[GOODBYE]","^G")],true)?;
    let mut g=String::new();
    g.push_str(&format!("!|c01|@{}Username:\r\n!|c01|@{}Password:\r\n",pos(40,139),pos(40,174)));
    if f.signup {g.push_str(&format!("!|c01|@{}Confirm:\r\n",pos(40,209)));}
    for (i,y) in [136,171,206].iter().enumerate() {
        if i==2 && !f.signup {continue;}
        let x=148;let y=*y;let x1=510;let y1=y+23;
        g.push_str(&format!("!|S0107|B{}\r\n!|c08|L{}|L{}\r\n!|c0F|L{}|L{}\r\n!|1M{}{}1000000{}\r\n",xy(x,y,x1,y1),xy(x,y,x1,y),xy(x,y,x,y1),xy(x,y1,x1,y1),xy(x1,y,x1,y1),n(10+i),xy(x,y,x1,y1),["^A","^B","^C"][i]));
    }
    s.output(&g)?;
    // Status and help are outside the boxes; no user-controlled RIP text.
    s.output(&format!("!|w{}10\r\n\x1b[0;30;47m{}",xy(5,30,72,34),status))?;
    paint_field(s,f,LoginFocus::User)?;paint_field(s,f,LoginFocus::Password)?;
    if f.signup {paint_field(s,f,LoginFocus::Confirm)?;}
    paint_field(s,f,f.focus)
}
// Leaving the username field determines the mode. Explicitly label the new
// account path so a typo cannot silently create an account. Compare handles in
// exactly the same case-insensitive way as authentication and registration.
fn advance_username(s:&mut Session<'_>,path:&Path,f:&mut LoginForm)->io::Result<()> {
    if !valid_name(&f.name) {
        f.focus=LoginFocus::User;
        return draw_login_form(s,f,"Username: 3-24 letters, numbers, spaces, _ or -.");
    }
    let is_new=!load(path)?.iter().any(|u|u.name.eq_ignore_ascii_case(&f.name));
    let name_changed=!f.checked_name.eq_ignore_ascii_case(&f.name);
    if name_changed && !f.checked_name.is_empty() { f.password.clear(); f.confirm.clear(); }
    f.checked_name=f.name.clone();
    f.focus=LoginFocus::Password;
    if is_new != f.signup {
        f.signup=is_new;
        f.confirm.clear();
        draw_login_form(s,f,if is_new {"New username: create an account; confirm your password."} else {"Existing account: enter your password."})
    } else { paint_field(s,f,LoginFocus::Password) }
}
fn desktop_authenticate(s:&mut Session<'_>,path:&Path)->io::Result<Option<String>> {
    let mut f=LoginForm::new();let mut failures=0;let mut swallow_lf=false;let mut swallow_mouse_cr=false;
    draw_login_form(s,&f,"Enter username and password. Enter advances; click to edit.")?;
    loop {
        let Some(ch)=s.byte()? else{return Ok(None)};
        if swallow_mouse_cr && ch==b'\r' {swallow_mouse_cr=false;continue;}
        swallow_mouse_cr=false;
        if swallow_lf && ch==b'\n' {swallow_lf=false;continue;}
        swallow_lf=false;
        let mut submit=false;
        match ch {
            // Clickable username, password and signup-confirmation fields.
            1=>focus_field(s,&mut f,LoginFocus::User)?,
            2=>if f.focus==LoginFocus::User {advance_username(s,path,&mut f)?;} else {focus_field(s,&mut f,LoginFocus::Password)?;},
            3=>focus_field(s,&mut f,LoginFocus::Confirm)?,
            7=>return Ok(None),
            12=>{swallow_mouse_cr=true;if f.focus==LoginFocus::User {advance_username(s,path,&mut f)?;} else {submit=true;}},
            14=>{swallow_mouse_cr=true;if !f.signup {f.signup=true;f.focus=LoginFocus::User;draw_login_form(s,&f,"Choose a username, password and confirmation.")?;} else {submit=true;}},
            b'\t'=>{if f.focus==LoginFocus::User {advance_username(s,path,&mut f)?;} else {let next=if f.focus==LoginFocus::Password && f.signup {LoginFocus::Confirm} else {LoginFocus::User};focus_field(s,&mut f,next)?;}},
            b'\r'|b'\n'=>{
                swallow_lf=ch==b'\r';
                match f.focus {
                    LoginFocus::User if f.name.eq_ignore_ascii_case("N") && f.password.is_empty()=>{f.name.clear();f.signup=true;draw_login_form(s,&f,"Choose a username, password and confirmation.")?;},
                    LoginFocus::User if f.name.eq_ignore_ascii_case("L") && f.password.is_empty()=>{f.name.clear();f.signup=false;draw_login_form(s,&f,"Enter username and password. Enter advances; click to edit.")?;},
                    LoginFocus::User if f.name.eq_ignore_ascii_case("G") && f.password.is_empty()=>return Ok(None),
                    LoginFocus::User=>advance_username(s,path,&mut f)?,
                    LoginFocus::Password if f.signup=>focus_field(s,&mut f,LoginFocus::Confirm)?,
                    _=>submit=true,
                }
            },
            8|127=>{match f.focus {LoginFocus::User=>{f.name.pop();},LoginFocus::Password=>{f.password.pop();},LoginFocus::Confirm=>{f.confirm.pop();}};paint_field(s,&f,f.focus)?;},
            32..=126=>{let b=ch as char;match f.focus {LoginFocus::User if f.name.len()<24 && (b.is_ascii_alphanumeric() || matches!(b,' '|'_'|'-'))=>f.name.push(b),LoginFocus::Password if f.password.len()<64=>f.password.push(b),LoginFocus::Confirm if f.confirm.len()<64=>f.confirm.push(b),_=>{}};paint_field(s,&f,f.focus)?;},
            _=>{},
        }
        if !submit {continue;}
        if !valid_name(&f.name) {f.focus=LoginFocus::User;draw_login_form(s,&f,"Username: 3-24 letters, numbers, spaces, _ or -.")?;continue;}
        if f.password.is_empty() {f.focus=LoginFocus::Password;draw_login_form(s,&f,"Please enter a password.")?;continue;}
        let users=load(path)?;let idx=users.iter().position(|u|u.name.eq_ignore_ascii_case(&f.name));
        if !f.signup && idx.is_none() {
            f.signup=true; f.confirm.clear(); f.focus=LoginFocus::Confirm;
            draw_login_form(s,&f,"New username: create an account; confirm your password.")?;continue;
        }
        if f.signup {
            if f.password.len()<6 || f.password.len()>64 {f.focus=LoginFocus::Password;draw_login_form(s,&f,"Password must have 6 to 64 characters.")?;continue;}
            if f.password!=f.confirm {f.confirm.clear();f.focus=LoginFocus::Confirm;draw_login_form(s,&f,"Passwords did not match. Please confirm again.")?;continue;}
            if idx.is_some(){f.focus=LoginFocus::User;draw_login_form(s,&f,"That handle is already registered.")?;continue;}
            if !register(path, &f.name, &f.password)? {f.focus=LoginFocus::User;draw_login_form(s,&f,"That handle is already registered.")?;continue;}
            return Ok(Some(f.name));
        }
        if let Some(i)=idx {if verify(&users[i],&f.password)? {return Ok(Some(users[i].name.clone()));}}
        failures+=1;std::thread::park_timeout(Duration::from_secs(1));
        if failures>=6 {s.output("Too many attempts. Goodbye.\r\n")?;return Ok(None)}
        f.password.clear();f.focus=LoginFocus::Password;draw_login_form(s,&f,"Invalid handle or password.")?;
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_signup_preserves_accounts_and_rejects_duplicate_handle() {
        let path = std::env::temp_dir().join(format!("retroweb-signup-{}-{}.json", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::thread::scope(|scope| {
            for name in ["Alice", "Bob"] {
                let path = &path;
                scope.spawn(move || assert!(register(path, name, "password123").unwrap()));
            }
        });
        assert!(!register(&path, "aLiCe", "differentpassword").unwrap());
        let accounts = load(&path).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts.iter().any(|a| a.name == "Alice"));
        assert!(accounts.iter().any(|a| a.name == "Bob"));
        fs::remove_file(path).unwrap();
    }
}
