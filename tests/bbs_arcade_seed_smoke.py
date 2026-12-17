#!/usr/bin/env python3
"""Verify arcade seeding does not overwrite old diagnostics or operator files."""
import http.client,os,pathlib,shutil,socket,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def freeport():
    with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def boot(data,root):
    p=freeport();config=root/'settings.toml';config.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,env=dict(os.environ,NO_COLOR='1'))
    deadline=time.monotonic()+30
    while time.monotonic()<deadline:
        if proc.poll() is not None:raise AssertionError('server failed to start')
        try:
            c=http.client.HTTPConnection('127.0.0.1',p,timeout=1);c.request('GET','/_api/status');r=c.getresponse();r.read();c.close()
            if r.status==200:return proc
        except OSError:pass
        time.sleep(.1)
    proc.kill();proc.wait();raise AssertionError('timeout')
def stop(p):
    p.terminate()
    try:p.wait(timeout=5)
    except subprocess.TimeoutExpired:p.kill();p.wait()
with tempfile.TemporaryDirectory(prefix='retroweb-seed-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';(data/'bbs').mkdir(parents=True)
    old=data/'bbs-doors/diagnostic';old.mkdir(parents=True);(old/'OXIDECHK.DAT').write_bytes(b'old data');(data/'bbs/.diagnostic-door-seeded').write_text('old marker')
    prior=data/'bbs-doors/arcade';prior.mkdir();(prior/'ARCADE.DAT').write_bytes(b'old arcade save')
    proc=boot(data,root);arcade=data/'bbs-doors/action';assert (arcade/'ACTION.COM').exists() and (arcade/'door.toml').exists();assert (old/'OXIDECHK.DAT').read_bytes()==b'old data';assert (prior/'ARCADE.DAT').read_bytes()==b'old arcade save';stop(proc)
    # Once installed, user edits and deletion survive all future boots.
    (arcade/'ACTION.DAT').write_bytes(b'operator save');(arcade/'door.toml').write_text('operator manifest')
    (data/'bbs/art/main.ans').write_bytes(b'operator artwork');(data/'bbs/art/main.rip').write_bytes(b'operator RIP');(data/'bbs/bulletins.txt').write_text('operator bulletin');(data/'bbs/files/WELCOME.TXT').write_text('operator welcome')
    proc=boot(data,root);assert (arcade/'ACTION.DAT').read_bytes()==b'operator save' and (arcade/'door.toml').read_text()=='operator manifest';assert (data/'bbs/art/main.ans').read_bytes()==b'operator artwork' and (data/'bbs/art/main.rip').read_bytes()==b'operator RIP' and (data/'bbs/bulletins.txt').read_text()=='operator bulletin' and (data/'bbs/files/WELCOME.TXT').read_text()=='operator welcome';stop(proc)
    shutil.rmtree(arcade);proc=boot(data,root);assert not arcade.exists();stop(proc)
with tempfile.TemporaryDirectory(prefix='retroweb-seed-existing-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';arcade=data/'bbs-doors/action';arcade.mkdir(parents=True);(arcade/'myfile').write_bytes(b'untouched')
    proc=boot(data,root);assert sorted(p.name for p in arcade.iterdir())==['myfile'];assert (arcade/'myfile').read_bytes()==b'untouched';stop(proc)
print('PASS: fresh/upgrade seeding, legacy data, operator-owned directory, edits and deletion preserved')
