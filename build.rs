use std::{env,path::{Path,PathBuf},process::Command,io::Write};
use sha2::{Digest,Sha256};
fn walk_runtime(root: &Path, dir: &Path, entries: &mut Vec<(String,Vec<u8>)>) {
    let mut paths: Vec<_> = std::fs::read_dir(dir).expect("read DOS runtime").map(|e| e.unwrap().path()).collect();
    paths.sort();
    for path in paths {
        let meta=std::fs::symlink_metadata(&path).expect("DOS runtime metadata");
        if meta.file_type().is_symlink() { panic!("DOS runtime may not contain symlinks: {}",path.display()); }
        if meta.is_dir() { walk_runtime(root,&path,entries); }
        else if meta.is_file() {
            let rel=path.strip_prefix(root).unwrap().to_str().expect("non-UTF8 DOS runtime path").replace('\\',"/");
            if !rel.bytes().all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c)) { panic!("unsupported runtime path: {rel}"); }
            println!("cargo:rerun-if-changed={}",path.display());
            entries.push((rel,std::fs::read(&path).expect("read DOS runtime file")));
        } else { panic!("unsupported DOS runtime entry: {}",path.display()); }
    }
}
/// A companion runtime is a build *input* - `build.rs` embeds it as data - but it is
/// also reproducible from the source archive committed beside it. So when one is
/// missing we ask its builder to produce it before giving up, which lets a clone that
/// does not carry the binary still build. `OUT` is passed because both builders write
/// to `$(dirname $OUT)` and default to their own directory otherwise.
/// Set RETROWEB_NO_RUNTIME_REBUILD=1 to keep the fail-immediately behaviour.
fn ensure_companion(root: &Path, marker: &str, script: &str, what: &str) {
    let dest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()))
        .join(root)
        .join(marker);
    // Watching the marker itself, not only the directory, is what makes deleting or
    // restoring a companion reliably re-run this build script.
    println!("cargo:rerun-if-changed={}", dest.display());
    if dest.is_file() { return; }
    if env::var_os("RETROWEB_NO_RUNTIME_REBUILD").is_some() {
        println!("cargo:warning={what} is missing and RETROWEB_NO_RUNTIME_REBUILD is set, not rebuilding");
        return;
    }
    if !Path::new(script).is_file() {
        println!("cargo:warning={what} is missing and {script} is not present in this tree");
        return;
    }
    println!("cargo:warning={what} is missing, rebuilding it with {script}");
    match Command::new("bash").arg(script).env("OUT", &dest).status() {
        Ok(s) if s.success() => println!("cargo:warning={what} rebuilt from its source archive"),
        Ok(s) => println!("cargo:warning={script} exited with {}", s.code().unwrap_or(-1)),
        Err(e) => println!("cargo:warning=could not run {script}: {e}"),
    }
}

/// The RetroWeb Action arcade door ships a 16-bit .COM that `src/bbs.rs` embeds with
/// include_bytes! when a doors feature is on. `assets/retroweb-action/build.sh`
/// reproduces it from checked-in sources with plain gcc/binutils (bit-identically),
/// so a clone that carries no binary still builds.
fn ensure_arcade_asset() {
    let dir = "assets/retroweb-action";
    let script = format!("{dir}/build.sh");
    let dest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()))
        .join(dir).join("ACTION.COM");
    println!("cargo:rerun-if-changed={script}");
    for src in ["arcade.c", "start.s", "dos.ld"] {
        println!("cargo:rerun-if-changed={dir}/{src}");
    }
    println!("cargo:rerun-if-changed={}", dest.display());
    if dest.is_file() { return; }
    if env::var_os("RETROWEB_NO_RUNTIME_REBUILD").is_some() {
        println!("cargo:warning={dir}/ACTION.COM is missing and RETROWEB_NO_RUNTIME_REBUILD is set");
        return;
    }
    if !Path::new(&script).is_file() {
        println!("cargo:warning={script} is not present in this tree");
        return;
    }
    println!("cargo:warning=the arcade door binary is missing, building it with {script}");
    match Command::new("sh").arg(&script).status() {
        Ok(st) if st.success() => println!("cargo:warning=arcade door binary built from its sources"),
        Ok(st) => println!("cargo:warning={script} exited with {}", st.code().unwrap_or(-1)),
        Err(e) => println!("cargo:warning=could not run {script}: {e}"),
    }
}

fn bundle_dosemu() {
    let root=Path::new("third_party/dosemu-runtime");
    ensure_companion(root,"dosemu2.com","tools/dosemu/build-ape.sh","the DOSEMU2 companion APE");
    // An older companion can still run isolated doors but would ignore the
    // shared-game broker environment. Rebuild stale binaries when possible.
    let companion = root.join("dosemu2.com");
    let broker_marker = b"RETROWEB_MFS_BROKER_PORT";
    let stale = |path: &Path| std::fs::read(path).is_ok_and(|bin|
        !bin.windows(broker_marker.len()).any(|part| part == broker_marker));
    if stale(&companion) {
        if std::fs::symlink_metadata(&companion).is_ok_and(|m| m.file_type().is_symlink()) {
            panic!("DOS runtime may not contain a symlink: {}", companion.display());
        }
        if env::var_os("RETROWEB_NO_RUNTIME_REBUILD").is_none() {
            println!("cargo:warning=updating DOSEMU2 for shared multi-node doors");
            let status = Command::new("bash").arg("tools/dosemu/build-ape.sh").arg("--force")
                .env("OUT", PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into())).join(&companion)).status();
            if !matches!(status, Ok(s) if s.success()) {
                println!("cargo:warning=DOSEMU2 broker rebuild did not complete");
            }
        }
        if stale(&companion) {
            println!("cargo:warning=old DOSEMU2 companion: shared doors are disabled; rebuild with tools/dosemu/build-ape.sh --force");
        }
    }

    for f in ["dosemu2.com","commands/dosemu/EXITEMU.COM"] {println!("cargo:rerun-if-changed={}",root.join(f).display());}
    println!("cargo:rerun-if-changed={}",root.display());
    for required in ["dosemu2.com","freedos.img","NOTICE.txt","COPYING.DOSEMU.txt","DOSEMU2-MODIFIED-SOURCE.zip","commands/dosemu/EXITEMU.COM","etc/dosemu.conf","etc/global.conf"] {
        if !root.join(required).is_file() { panic!("missing embedded DOS runtime file: {required}; tools/dosemu/build-ape.sh rebuilds it from \
            DOSEMU2-MODIFIED-SOURCE.zip, or restore it from version control"); }
    }
    let mut entries=Vec::new(); walk_runtime(root,root,&mut entries);
    let mut gz=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());
    gz.write_all(b"RWDOS001").unwrap(); gz.write_all(&(entries.len() as u32).to_le_bytes()).unwrap();
    for (name,data) in entries {
        let n=u16::try_from(name.len()).expect("runtime path too long");
        gz.write_all(&n.to_le_bytes()).unwrap(); gz.write_all(&(data.len() as u64).to_le_bytes()).unwrap();
        gz.write_all(name.as_bytes()).unwrap(); gz.write_all(&data).unwrap();
    }
    let bundle=gz.finish().unwrap(); let digest=Sha256::digest(&bundle);
    let id: String=digest.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("dosemu-runtime.gz"),bundle).unwrap();
    println!("cargo:rustc-env=RETROWEB_DOSEMU_BUNDLE_ID={id}");
}


fn bundle_modem_dsp() {
    // The modem DSP sidecar is a separate Cosmopolitan APE, because the DSP
    // library is GPL-2.0-or-later while RetroWeb is MIT/Apache-2.0. It is
    // embedded here and extracted on first use, the same way the DOSEMU2
    // companion runtime is. The bundle carries the matching source archive
    // next to the binary, as the DOSEMU2 runtime carries its modified
    // source.
    let root=Path::new("third_party/modem-dsp-runtime");
    ensure_companion(root,"retroweb-modem-dsp.com","tools/modem-dsp/build-ape.sh","the modem DSP sidecar APE");
    for f in ["retroweb-modem-dsp.com","retroweb-modem-dsp-source.tar.gz"] {println!("cargo:rerun-if-changed={}",root.join(f).display());}
    for required in ["retroweb-modem-dsp.com","NOTICE.txt","retroweb-modem-dsp-source.tar.gz"] {
        if !root.join(required).is_file() {
            panic!("missing embedded modem DSP runtime file: {required}; run tools/modem-dsp/build-ape.sh to rebuild the sidecar and its source archive");
        }
    }
    let mut entries=Vec::new();
    println!("cargo:rerun-if-changed={}",root.display());
    walk_runtime(root,root,&mut entries);
    let mut gz=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());
    gz.write_all(b"RWDSP001").unwrap(); gz.write_all(&(entries.len() as u32).to_le_bytes()).unwrap();
    for (name,data) in entries {
        let n=u16::try_from(name.len()).expect("runtime path too long");
        gz.write_all(&n.to_le_bytes()).unwrap(); gz.write_all(&(data.len() as u64).to_le_bytes()).unwrap();
        gz.write_all(name.as_bytes()).unwrap(); gz.write_all(&data).unwrap();
    }
    let bundle=gz.finish().unwrap(); let digest=Sha256::digest(&bundle);
    let id: String=digest.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("modem-dsp-runtime.gz"),bundle).unwrap();
    println!("cargo:rustc-env=RETROWEB_MODEM_DSP_BUNDLE_ID={id}");
}

fn run(cmd: &mut Command, what: &str) {
    let status=cmd.status().unwrap_or_else(|e| panic!("{what}: {e}"));
    if !status.success() { panic!("{what} failed with {status}"); }
}
fn main() {
    println!("cargo:rustc-check-cfg=cfg(rust_ape_shim)");
    if env::var_os("CARGO_FEATURE_DOSEMU_DOORS").is_some() { ensure_arcade_asset(); }
    bundle_modem_dsp();
    if env::var_os("CARGO_FEATURE_DOSEMU_DOORS").is_some() { bundle_dosemu(); }
    // Preserve feature unification with the modern vendored OpenSSL build.
    println!("cargo:rustc-env=RETROWEB_OPENSSL_SRC_VERSION={}", openssl_src::version());
    println!("cargo:rerun-if-changed=vendor/ssl40/openssl-1.0.2u.tar.gz");
    println!("cargo:rerun-if-changed=vendor/ssl40/build.sh");
    println!("cargo:rerun-if-changed=vendor/ssl40/shim.c");
    if env::var_os("CARGO_FEATURE_SSL40").is_none() { return; }
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target=env::var("TARGET").unwrap();
    let cc=cc::Build::new().get_compiler();
    let prefix=if env::var_os("CARGO_FEATURE_APE").is_some() {
        let arch=target.split('-').next().unwrap();
        let sdk=env::var("RUST_APE_HOME").unwrap_or_else(|_|format!("{}/.cache/rust-ape",env::var("HOME").unwrap()));
        format!("{sdk}/vendor/cosmocc/bin/{arch}-linux-cosmo-")
    } else { String::new() };
    run(Command::new("bash").arg("vendor/ssl40/build.sh").arg(&out).arg(cc.path()).arg(&prefix),"building isolated SSLv3 export library");
    println!("cargo:rustc-link-search=native={}",out.display());
    println!("cargo:rustc-link-lib=static=rw40shim");
    println!("cargo:rustc-link-lib=static=rw40ssl");
    println!("cargo:rustc-link-lib=static=rw40crypto");
}
