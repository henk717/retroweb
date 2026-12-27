//! RetroScript: a capability-limited JSON expression/statement language.
//! No evaluation of source strings, filesystem, sockets, SQL, shell or host objects.

use anyhow::{bail, ensure, Context, Result};
use openssl::{memcmp, pkcs5, rand::rand_bytes, hash::MessageDigest};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_VALUE: usize = 512 * 1024;
const MAX_RECORD: usize = 16 * 1024;
const MAX_ROWS: i64 = 2048;
const PASSWORD_ROUNDS: usize = 210_000;
const SESSION_SECONDS: i64 = 7 * 86400;

fn now() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64 }
fn random_token() -> Result<String> { let mut bytes = [0; 32]; rand_bytes(&mut bytes)?; Ok(hex::encode(bytes)) }
pub fn valid_token(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) }
fn hash(s: &str) -> String { hex::encode(Sha256::digest(s.as_bytes())) }
fn csrf(token: &str) -> String { hash(&format!("retroscript-csrf:{token}")) }
fn text(v: &Value) -> String { match v { Value::String(s) => s.clone(), Value::Null => String::new(), v => v.to_string() } }
fn truth(v: &Value) -> bool { match v { Value::Null => false, Value::Bool(b) => *b, Value::Number(n) => n.as_f64().unwrap_or(0.) != 0., Value::String(s) => !s.is_empty(), Value::Array(a) => !a.is_empty(), Value::Object(o) => !o.is_empty() } }
fn bounded(v: Value) -> Result<Value> { ensure!(v.to_string().len() <= MAX_VALUE, "value limit exceeded"); Ok(v) }
fn name(s: &str) -> Result<&str> {
    ensure!(!s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "invalid identifier");
    Ok(s)
}
fn pass_hash(password: &str, salt: &[u8]) -> Result<[u8;32]> {
    let mut out = [0;32];
    pkcs5::pbkdf2_hmac(password.as_bytes(), salt, PASSWORD_ROUNDS, MessageDigest::sha256(), &mut out)?;
    Ok(out)
}

pub struct ResultPage { pub data: Value, pub token: String, pub cookie_changed: bool }

pub fn run(program: &Value, mut data: Map<String, Value>, db_path: &Path,
           cookie: Option<&str>, method: &str) -> Result<ResultPage> {
    let db = Connection::open(db_path)?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS records (collection TEXT, key TEXT, value TEXT NOT NULL, PRIMARY KEY(collection,key));
        CREATE TABLE IF NOT EXISTS users (name TEXT PRIMARY KEY, salt TEXT NOT NULL, password TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS sessions (token TEXT PRIMARY KEY, name TEXT NOT NULL, expires INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS auth_attempts (name TEXT PRIMARY KEY, window INTEGER NOT NULL, count INTEGER NOT NULL);")?;
    // The session lookup and writes share one transaction, including concurrent logout.
    db.execute_batch("BEGIN IMMEDIATE")?;
    let token = match cookie.filter(|s| valid_token(s)) { Some(s) => s.to_owned(), None => random_token()? };
    let cookie_changed = cookie != Some(token.as_str());
    let user: Option<String> = db.query_row("SELECT name FROM sessions WHERE token=?1 AND expires>?2", params![hash(&token), now()], |r| r.get(0)).optional()?;
    let supplied = data.get("form").and_then(|f| f.get("_csrf")).and_then(Value::as_str).unwrap_or("");
    let expected = csrf(&token);
    let write = method.eq_ignore_ascii_case("POST") && supplied.len() == expected.len() && memcmp::eq(supplied.as_bytes(), expected.as_bytes());
    data.insert("user".into(), json!(user));
    data.insert("csrf".into(), json!(expected));
    data.insert("can_write".into(), json!(write));
    let var_bytes=data.values().map(|v|v.to_string().len()).sum::<usize>();
    ensure!(var_bytes <= 8 * MAX_VALUE,"script context too large");
    let mut vm = Vm { db, vars: data, token, cookie_changed, write, fuel: 20_000, auth_calls: 0, var_bytes };
    // Failed scripts must not commit partial forum posts or account changes.
    vm.block(program, 0)?;
    vm.db.execute_batch("COMMIT")?;
    vm.vars.insert("csrf".into(), json!(csrf(&vm.token)));
    Ok(ResultPage { data: Value::Object(vm.vars), token: vm.token, cookie_changed: vm.cookie_changed })
}

struct Vm {
    db: Connection, vars: Map<String, Value>, token: String,
    cookie_changed: bool, write: bool, fuel: usize, auth_calls: usize, var_bytes: usize,
}

impl Vm {
    fn tick(&mut self, depth: usize) -> Result<()> {
        ensure!(depth < 32 && self.fuel > 0, "script execution limit exceeded");
        self.fuel -= 1;
        Ok(())
    }
    fn lookup(&self, path: &str) -> Value {
        let mut parts = path.split('.');
        let mut v = self.vars.get(parts.next().unwrap_or(""));
        for p in parts { v = v.and_then(|x| match x { Value::Array(a) => p.parse::<usize>().ok().and_then(|i| a.get(i)), _ => x.get(p) }); }
        v.cloned().unwrap_or(Value::Null)
    }
    fn set(&mut self, key: &str, v: Value) -> Result<()> {
        name(key)?;
        ensure!(!matches!(key, "form"|"query"|"params"|"method"|"host"|"path"|"csrf"|"user"|"can_write"), "read-only variable");
        let v=bounded(v)?;
        self.var_bytes+=v.to_string().len();
        if let Some(old)=self.vars.insert(key.to_owned(),v) {self.var_bytes=self.var_bytes.saturating_sub(old.to_string().len());}
        ensure!(self.vars.len() <= 128, "too many variables");
        ensure!(self.var_bytes <= 8 * MAX_VALUE, "script memory limit exceeded");
        Ok(())
    }
    fn block(&mut self, code: &Value, depth: usize) -> Result<()> {
        self.tick(depth)?;
        for stmt in code.as_array().context("script must be an array of statements")? {
            self.tick(depth)?;
            if let Some(key) = stmt.get("set").and_then(Value::as_str) {
                let v = self.expr(&stmt["value"], depth+1)?;
                self.set(key, v)?;
            } else if let Some(cond) = stmt.get("if") {
                let yes = truth(&self.expr(cond, depth+1)?);
                if let Some(code) = stmt.get(if yes {"then"} else {"else"}) { self.block(code, depth+1)?; }
            } else if let Some(key) = stmt.get("for").and_then(Value::as_str) {
                let items = self.expr(&stmt["in"], depth+1)?;
                let empty = Vec::new();
                let items = if items.is_null() { &empty } else { items.as_array().context("for expects an array")? };
                for item in items {
                    self.tick(depth)?;
                    self.set(key, item.clone())?;
                    self.block(&stmt["do"], depth+1)?;
                }
            } else if let Some(expr) = stmt.get("do") {
                self.expr(expr, depth+1)?;
            } else { bail!("unknown statement"); }
        }
        Ok(())
    }
    fn expr(&mut self, expr: &Value, depth: usize) -> Result<Value> {
        self.tick(depth)?;
        let result = match expr {
            Value::Object(obj) if obj.contains_key("var") => self.lookup(obj["var"].as_str().context("var expects a name")?),
            Value::Object(obj) if obj.contains_key("call") => {
                let f = obj["call"].as_str().context("call expects a function name")?;
                let mut args = Vec::new();
                let mut size = 0usize;
                if let Some(a) = obj.get("args") {
                    for v in a.as_array().context("args must be an array")? {
                        let value=self.expr(v, depth+1)?;
                        if f=="and" && !truth(&value) {return Ok(json!(false));}
                        if f=="or" && truth(&value) {return Ok(json!(true));}
                        size+=value.to_string().len(); ensure!(size<=MAX_VALUE, "argument limit exceeded"); args.push(value);
                    }
                }
                self.call(f, &args)?
            }
            Value::Object(obj) => {
                let mut result = Map::new();
                for (k,v) in obj { result.insert(k.clone(), self.expr(v,depth+1)?); }
                Value::Object(result)
            }
            Value::Array(a) => Value::Array(a.iter().map(|v| self.expr(v,depth+1)).collect::<Result<Vec<_>>>()?),
            v => v.clone(),
        };
        bounded(result)
    }
    fn call(&mut self, f: &str, args: &[Value]) -> Result<Value> {
        let a = args.first().unwrap_or(&Value::Null);
        let b = args.get(1).unwrap_or(&Value::Null);
        let c = args.get(2).unwrap_or(&Value::Null);
        let sa = text(a); let sb = text(b);
        Ok(match f {
            "eq" | "ne" => {
                let equal=match (a.as_f64(),b.as_f64()) {(Some(a),Some(b))=>a==b,_=>a==b};
                json!(if f=="eq" {equal} else {!equal})
            },
            "and" => json!(args.iter().all(truth)), "or" => json!(args.iter().any(truth)), "not" => json!(!truth(a)),
            "concat" => json!(args.iter().map(text).collect::<Vec<_>>().join("")),
            "lower" => json!(sa.to_lowercase()), "trim" => json!(sa.trim()),
            "contains" => json!(match a { Value::Array(items) => items.contains(b), _ => sa.contains(&sb) }),
            "len" => json!(match a { Value::Array(v) => v.len(), Value::Object(v) => v.len(), _ => sa.chars().count() }),
            "gt" => json!(a.as_f64().unwrap_or(0.) > b.as_f64().unwrap_or(0.)),
            "lt" => json!(a.as_f64().unwrap_or(0.) < b.as_f64().unwrap_or(0.)),
            "ge" => json!(a.as_f64().unwrap_or(0.) >= b.as_f64().unwrap_or(0.)),
            "le" => json!(a.as_f64().unwrap_or(0.) <= b.as_f64().unwrap_or(0.)),
            "mul" => json!(a.as_f64().unwrap_or(0.) * b.as_f64().unwrap_or(0.)),
            "div" => {let d=b.as_f64().unwrap_or(0.);ensure!(d!=0.,"division by zero");json!(a.as_f64().unwrap_or(0.) / d)},
            "object" => {
                let mut obj=Map::new();
                for pair in args.chunks_exact(2) { obj.insert(text(&pair[0]),pair[1].clone()); }
                Value::Object(obj)
            },
            "add" => json!(a.as_f64().unwrap_or(0.) + b.as_f64().unwrap_or(0.)),
            "sub" => json!(a.as_f64().unwrap_or(0.) - b.as_f64().unwrap_or(0.)),
            "split" => { ensure!(!sb.is_empty(), "empty separator"); json!(sa.split(&sb).take(2048).collect::<Vec<_>>()) },
            "replace" => { ensure!(!sb.is_empty(), "empty pattern"); let replacement=text(c); ensure!(sa.len().saturating_add(replacement.len().saturating_mul(sa.matches(&sb).take(1024).count())) <= MAX_VALUE, "replacement too large"); json!(sa.replacen(&sb,&replacement,1024)) },
            "http_url" => {
                match url::Url::parse(&sa) {
                    Ok(u) if matches!(u.scheme(), "http"|"https") && u.username().is_empty() && u.password().is_none() => json!(u.to_string()),
                    _ => Value::Null,
                }
            },
            "match" => {
                ensure!(sb.len() <= 1024, "regex too long");
                let regex = regex_automata::meta::Regex::builder()
                    .configure(regex_automata::meta::Regex::config().nfa_size_limit(Some(128*1024)))
                    .build(&sb)?;
                json!(regex.find_iter(sa.as_bytes()).take(100).filter_map(|m| sa.get(m.start()..m.end())).collect::<Vec<_>>())
            },
            "json" => serde_json::from_str(&sa).context("invalid JSON")?,
            "pointer" => a.pointer(&sb).cloned().unwrap_or(Value::Null),
            "get" => match a { Value::Array(v) => sb.parse::<usize>().ok().and_then(|i| v.get(i)).cloned().unwrap_or(Value::Null), _ => a.get(&sb).cloned().unwrap_or(Value::Null) },
            "take" => Value::Array(a.as_array().context("take expects array")?.iter().take(b.as_u64().unwrap_or(0).min(2048) as usize).cloned().collect()),
            "push" => { let mut v = a.as_array().context("push expects array")?.clone(); v.push(b.clone()); Value::Array(v) },
            "now" => json!(now()),
            "db_get" => {
                let row: Option<String> = self.db.query_row("SELECT value FROM records WHERE collection=?1 AND key=?2", params![name(&sa)?, sb], |r|r.get(0)).optional()?;
                row.map(|s|serde_json::from_str(&s)).transpose()?.unwrap_or(Value::Null)
            },
            "db_list" => {
                let limit = b.as_u64().unwrap_or(50).clamp(1,100) as i64;
                let offset = c.as_u64().unwrap_or(0).min(MAX_ROWS as u64) as i64;
                let mut stmt = self.db.prepare("SELECT key,value FROM records WHERE collection=?1 ORDER BY rowid DESC LIMIT ?2 OFFSET ?3")?;
                let mut rows = stmt.query(params![name(&sa)?,limit,offset])?;
                let mut entries = Vec::new();
                let mut size = 0usize;
                while let Some(row) = rows.next()? {
                    let key: String = row.get(0)?; let raw: String = row.get(1)?;
                    size += key.len() + raw.len() + 32;
                    if size > MAX_VALUE / 2 { break; }
                    entries.push(json!({"key":key,"value":serde_json::from_str::<Value>(&raw)?}));
                }
                json!(entries)
            },
            "db_put" | "db_append" => {
                self.require_write()?;
                let collection=name(&sa)?;
                let (key,value) = if f == "db_append" { (random_token()?, b) } else { (sb,c) };
                let raw=value.to_string();
                ensure!(!key.is_empty() && key.len()<=128 && raw.len()<=MAX_RECORD, "record too large");
                let count: i64=self.db.query_row("SELECT count(*) FROM records", [], |r|r.get(0))?;
                let exists: bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM records WHERE collection=?1 AND key=?2)",params![collection,key],|r|r.get(0))?;
                ensure!(exists || count<MAX_ROWS, "site storage quota reached");
                self.db.execute("INSERT INTO records(collection,key,value) VALUES(?1,?2,?3) ON CONFLICT(collection,key) DO UPDATE SET value=excluded.value",params![collection,key,raw])?;
                json!(key)
            },
            "db_delete" => { self.require_write()?; json!(self.db.execute("DELETE FROM records WHERE collection=?1 AND key=?2",params![name(&sa)?,sb])? > 0) },
            "register" | "login" => {
                self.require_write()?;
                self.auth_calls+=1;
                ensure!(self.auth_calls<=1, "only one password operation per request");
                let username=sa.trim().to_ascii_lowercase();
                if name(&username).is_err() || username.len()<3 || sb.len()<8 || sb.len()>128 { return Ok(json!(false)); }
                if !self.allow_auth(&username)? { return Ok(json!(false)); }
                if f=="register" {
                    let count:i64=self.db.query_row("SELECT count(*) FROM users",[],|r|r.get(0))?;
                    ensure!(count<MAX_ROWS,"account quota reached");
                    let mut salt=[0u8;16]; rand_bytes(&mut salt)?;
                    let password=hex::encode(pass_hash(&sb,&salt)?);
                    if self.db.execute("INSERT OR IGNORE INTO users(name,salt,password) VALUES(?1,?2,?3)",params![username,hex::encode(salt),password])?==0 { return Ok(json!(false)); }
                } else {
                    let row:Option<(String,String)>=self.db.query_row("SELECT salt,password FROM users WHERE name=?1",params![username],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
                    let Some((salt,expected))=row else { let _=pass_hash(&sb,&[0;16])?; return Ok(json!(false)); };
                    let actual=pass_hash(&sb,&hex::decode(salt)?)?;
                    let expected=hex::decode(expected)?;
                    if expected.len()!=actual.len() || !memcmp::eq(&actual,&expected) {return Ok(json!(false));}
                }
                self.rotate(Some(&username))?;
                json!(true)
            },
            "logout" => { self.require_write()?; self.rotate(None)?; json!(true) },
            _ => bail!("unknown function: {f}"),
        })
    }
    fn allow_auth(&self, user: &str) -> Result<bool> {
        let t=now();
        self.db.execute("DELETE FROM auth_attempts WHERE window < ?1",params![t-300])?;
        // Bound both per-account guessing and site-wide expensive password hashing.
        let limits=[("@all",60,60),(user,300,10)];
        for (key,seconds,max) in limits {
            let row:Option<(i64,i64)>=self.db.query_row("SELECT window,count FROM auth_attempts WHERE name=?1",params![key],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            if row.is_some_and(|(start,count)| t-start<seconds && count>=max) {return Ok(false);}
        }
        for (key,seconds,_) in limits {
            self.db.execute("INSERT INTO auth_attempts(name,window,count) VALUES(?1,?2,1) ON CONFLICT(name) DO UPDATE SET count=CASE WHEN window<=?3 THEN 1 ELSE count+1 END, window=CASE WHEN window<=?3 THEN ?2 ELSE window END",params![key,t,t-seconds])?;
        }
        Ok(true)
    }
    fn require_write(&self) -> Result<()> { ensure!(self.write, "writes require POST with a valid CSRF token"); Ok(()) }
    fn rotate(&mut self, user: Option<&str>) -> Result<()> {
        self.db.execute("DELETE FROM sessions WHERE token=?1 OR expires<=?2",params![hash(&self.token),now()])?;
        self.token=random_token()?;
        self.cookie_changed=true;
        if let Some(user)=user {
            let count:i64=self.db.query_row("SELECT count(*) FROM sessions",[],|r|r.get(0))?;
            ensure!(count<MAX_ROWS,"session quota reached");
            self.db.execute("INSERT INTO sessions(token,name,expires) VALUES(?1,?2,?3)",params![hash(&self.token),user,now()+SESSION_SECONDS])?;
        }
        self.vars.insert("user".into(),json!(user));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn community_demo_register_post_login_and_radio() {
        let program = parse(include_str!("../assets/dynamic/_example-retroscript/index.rws")).unwrap();
        let db=std::env::temp_dir().join(format!("retroscript-demo-{}.sqlite",random_token().unwrap()));
        let mut data = json!({
            "host":"sim.retroweb.org","path":"/","method":"GET","query":{},"form":{},
            "rss":[{"title":"Test headline","url":"https://example.com/news","source_name":"Test Wire","summary":"Summary"}],
            "radio_stations":[{"stationuuid":"station1","name":"Test station","url_resolved":"http://example.com/live","bitrate":128}],
            "earthquakes":[], "weather":{"location":"Test City","forecast":[]}
        }).as_object().unwrap().clone();
        let first = run(&program,data.clone(),&db,None,"GET").unwrap();
        assert_eq!(first.data["headlines"][0]["title"],"Test headline");
        assert_eq!(first.data["stations"][0]["name"],"Test station");
        data.insert("method".into(),json!("POST"));
        data.insert("form".into(),json!({"_csrf":first.data["csrf"],"action":"Register","username":"tester","password":"unique-password"}));
        let reg=run(&program,data.clone(),&db,Some(&first.token),"POST").unwrap();
        assert_eq!(reg.data["user"],"tester"); assert_ne!(reg.token,first.token);
        data.insert("form".into(),json!({"_csrf":reg.data["csrf"],"action":"post","subject":"Hello","body":"<test>"}));
        let post=run(&program,data.clone(),&db,Some(&reg.token),"POST").unwrap();
        assert_eq!(post.data["posts"][0]["value"]["subject"],"Hello");
        let rendered=crate::dynamic_sites::render_legacy_template(include_str!("../assets/dynamic/_example-retroscript/index.html"),&post.data);
        assert!(rendered.contains("&lt;test&gt;"));
        data.insert("form".into(),json!({"_csrf":post.data["csrf"],"action":"logout"}));
        let logged_out=run(&program,data.clone(),&db,Some(&post.token),"POST").unwrap();
        assert!(logged_out.data["user"].is_null());
        data.insert("form".into(),json!({"_csrf":logged_out.data["csrf"],"action":"Sign In","username":"tester","password":"unique-password"}));
        let again=run(&program,data.clone(),&db,Some(&logged_out.token),"POST").unwrap();
        assert_eq!(again.data["user"],"tester");
        data.insert("method".into(),json!("GET")); data.insert("path".into(),json!("/listen.pls"));
        data.insert("query".into(),json!({"station":"station1"}));data.insert("form".into(),json!({}));
        let playlist=run(&program,data,&db,Some(&again.token),"GET").unwrap();
        let pls=crate::dynamic_sites::render_legacy_template(include_str!("../assets/dynamic/_example-retroscript/listen.pls"),&playlist.data);
        assert!(pls.contains("File1=http://example.com/live"));
        let _=std::fs::remove_file(db);
    }

    #[test]
    fn readable_script_operators_loops_and_short_circuit() {
        let p=parse(r#"
            let count = 0;
            for x in [1,2,3] { let count = count + x; }
            if count == 6 && true { let result = {ok: true, "call": "data"}; }
            let safe = false && db_delete("anything","anything");
        "#).unwrap();
        let db=std::env::temp_dir().join(format!("retroscript-ops-{}.sqlite",random_token().unwrap()));
        let r=run(&p,Map::new(),&db,None,"GET").unwrap();
        assert_eq!(r.data["result"]["ok"],true);
        assert_eq!(r.data["result"]["call"],"data");
        assert_eq!(r.data["safe"],false);
        let _=std::fs::remove_file(db);
    }

    #[test]
    fn expressions_and_persistent_post() {
        let path=std::env::temp_dir().join(format!("retroscript-{}.sqlite",random_token().unwrap()));
        let mut data=Map::new(); data.insert("form".into(),json!({}));
        let program=json!([{"set":"result","value":{"call":"concat","args":["hello"," world"]}}]);
        let first=run(&program,data.clone(),&path,None,"GET").unwrap();
        assert_eq!(first.data["result"],"hello world");
        let write=json!([{"do":{"call":"db_put","args":["posts","one",{"message":"hi"}]}}]);
        assert!(run(&write,data.clone(),&path,Some(&first.token),"POST").is_err());
        data.insert("form".into(),json!({"_csrf":first.data["csrf"]}));
        run(&write,data.clone(),&path,Some(&first.token),"POST").unwrap();
        let read=json!([{"set":"post","value":{"call":"db_get","args":["posts","one"]}}]);
        assert_eq!(run(&read,data,&path,None,"GET").unwrap().data["post"]["message"],"hi");
        let _=std::fs::remove_file(path);
    }
}

/// Parse readable RetroScript into the same bounded VM instructions as JSON.
/// JSON programs remain accepted for machine-generated scripts.
pub fn parse(source: &str) -> Result<Value> {
    if source.trim_start().starts_with('[') { return Ok(serde_json::from_str(source)?); }
    let tokens = tokenize(source)?;
    let mut p = Parser { tokens, at: 0 };
    let code = p.block(false, 0)?;
    ensure!(p.peek() == &Token::End, "unexpected trailing token");
    Ok(code)
}

#[derive(Clone, Debug, PartialEq)]
enum Token { Word(String), Literal(Value), Symbol(&'static str), End }

fn tokenize(source: &str) -> Result<Vec<Token>> {
    let b = source.as_bytes();
    let mut at = 0;
    let mut out = Vec::new();
    while at < b.len() {
        ensure!(out.len() < 32_000, "too many script tokens");
        let start = at;
        let c = b[at];
        if c.is_ascii_whitespace() { at += 1; continue; }
        if c == b'#' || b.get(at..at+2) == Some(b"//") {
            while at < b.len() && b[at] != b'\n' { at += 1; }
            continue;
        }
        if c == b'"' {
            at += 1;
            while at < b.len() && b[at] != b'"' {
                if b[at] == b'\\' { at += 1; }
                at += 1;
            }
            ensure!(at < b.len(), "unterminated string");
            at += 1;
            out.push(Token::Literal(serde_json::from_str(&source[start..at])?));
            continue;
        }
        if c.is_ascii_digit() {
            at += 1;
            while at < b.len() && b[at].is_ascii_digit() { at += 1; }
            if b.get(at) == Some(&b'.') {
                at += 1;
                while at < b.len() && b[at].is_ascii_digit() { at += 1; }
            }
            out.push(Token::Literal(serde_json::from_str(&source[start..at])?));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            at += 1;
            while at < b.len() && (b[at].is_ascii_alphanumeric() || matches!(b[at], b'_'|b'.')) { at += 1; }
            let word = &source[start..at];
            out.push(match word {
                "true" => Token::Literal(json!(true)), "false" => Token::Literal(json!(false)), "null" => Token::Literal(Value::Null),
                _ => Token::Word(word.to_owned())
            });
            continue;
        }
        let symbol = ["==","!=","&&","||",">=","<=","=","!","+", "-", "*", "/", ">", "<", "(",")","{","}","[","]",":",",",";"]
            .into_iter().find(|s| b[at..].starts_with(s.as_bytes()))
            .with_context(|| format!("unexpected character at byte {at}"))?;
        at += symbol.len();
        out.push(Token::Symbol(symbol));
    }
    out.push(Token::End);
    Ok(out)
}

struct Parser { tokens: Vec<Token>, at: usize }
impl Parser {
    fn peek(&self) -> &Token { &self.tokens[self.at] }
    fn next(&mut self) -> Token {
        let t=self.peek().clone();
        if t!=Token::End { self.at+=1; }
        t
    }
    fn eat(&mut self, symbol: &str) -> bool {
        if matches!(self.peek(),Token::Symbol(s) if *s==symbol) { self.next(); true } else { false }
    }
    fn expect(&mut self, symbol: &str) -> Result<()> { ensure!(self.eat(symbol), "expected '{symbol}' at token {}", self.at); Ok(()) }
    fn word(&mut self) -> Result<String> {
        match self.next() { Token::Word(s) => Ok(s), _ => bail!("expected identifier at token {}",self.at) }
    }
    fn eat_word(&mut self, word: &str) -> bool {
        if matches!(self.peek(),Token::Word(s) if s==word) { self.next(); true } else { false }
    }
    fn block(&mut self, braced: bool, depth: usize) -> Result<Value> {
        ensure!(depth < 32,"script nesting limit");
        if braced { self.expect("{")?; }
        let mut statements=Vec::new();
        while self.peek()!=&Token::End {
            if braced && self.eat("}") { return Ok(json!(statements)); }
            let stmt = if self.eat_word("let") || self.eat_word("set") {
                let key=self.word()?; self.expect("=")?;
                let value=self.expr(0,depth+1)?; self.expect(";")?;
                json!({"set":key,"value":value})
            } else if self.eat_word("if") {
                let cond=self.expr(0,depth+1)?;
                let yes=self.block(true,depth+1)?;
                let no=if self.eat_word("else") { self.block(true,depth+1)? } else { json!([]) };
                json!({"if":cond,"then":yes,"else":no})
            } else if self.eat_word("for") {
                let key=self.word()?;
                ensure!(self.eat_word("in"),"expected 'in'");
                let items=self.expr(0,depth+1)?;
                let body=self.block(true,depth+1)?;
                json!({"for":key,"in":items,"do":body})
            } else {
                let expr=self.expr(0,depth+1)?; self.expect(";")?;
                json!({"do":expr})
            };
            statements.push(stmt);
        }
        ensure!(!braced,"missing closing brace");
        Ok(json!(statements))
    }
    fn expr(&mut self, min_prec: u8, depth: usize) -> Result<Value> {
        ensure!(depth<32,"expression nesting limit");
        let mut left = if self.eat("!") { json!({"call":"not","args":[self.expr(7,depth+1)?]}) }
        else if self.eat("-") { json!({"call":"sub","args":[0,self.expr(7,depth+1)?]}) }
        else if self.eat("(") { let v=self.expr(0,depth+1)?; self.expect(")")?; v }
        else if self.eat("[") { Value::Array(self.arguments("]",depth+1)?) }
        else if self.eat("{") {
            let mut obj=Map::new();
            if !self.eat("}") {
                loop {
                    let key=match self.next(){ Token::Word(s)|Token::Literal(Value::String(s))=>s,_=>bail!("expected object key") };
                    self.expect(":")?; obj.insert(key,self.expr(0,depth+1)?);
                    if self.eat("}") {break;} self.expect(",")?;
                    if self.eat("}") {break;}
                }
            }
            // Object values use an explicit operation so keys named "var" or "call"
            // are legal data, not confused with VM syntax.
            json!({"call":"object","args":obj.into_iter().flat_map(|(k,v)|[json!(k),v]).collect::<Vec<_>>()})
        } else {
            match self.next() {
                Token::Literal(v)=>v,
                Token::Word(w) if self.eat("(") => json!({"call":w,"args":self.arguments(")",depth+1)?}),
                Token::Word(w)=>json!({"var":w}),
                _=>bail!("expected expression at token {}",self.at),
            }
        };
        let mut operators=0;
        loop {
            let (prec, func) = match self.peek() {
                Token::Symbol("||")=>(1,"or"), Token::Symbol("&&")=>(2,"and"),
                Token::Symbol("==")=>(3,"eq"), Token::Symbol("!=")=>(3,"ne"),
                Token::Symbol(">")=>(4,"gt"), Token::Symbol("<")=>(4,"lt"),
                Token::Symbol(">=")=>(4,"ge"), Token::Symbol("<=")=>(4,"le"),
                Token::Symbol("+")=>(5,"add"),Token::Symbol("-")=>(5,"sub"),
                Token::Symbol("*")=>(6,"mul"),Token::Symbol("/")=>(6,"div"),
                _=>break,
            };
            if prec<min_prec {break;}
            operators+=1;
            ensure!(operators<32,"operator chain too long");
            self.next();
            let right=self.expr(prec+1,depth+1)?;
            left=json!({"call":func,"args":[left,right]});
        }
        Ok(left)
    }
    fn arguments(&mut self, end: &str, depth: usize) -> Result<Vec<Value>> {
        let mut args=Vec::new();
        if self.eat(end) {return Ok(args);}
        loop {
            args.push(self.expr(0,depth+1)?);
            if self.eat(end) {break;}
            self.expect(",")?;
            if self.eat(end) {break;}
        }
        Ok(args)
    }
}
