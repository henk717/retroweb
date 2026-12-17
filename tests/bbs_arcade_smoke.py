#!/usr/bin/env python3
"""DOS arcade integration: real BBS and DOSEMU2 over Linux PTY.
Pass the release APE path. Installs the previous arcade explicitly as a legacy regression fixture.
"""
import http.client,json,os,pathlib,pty,re,select,shutil,socket,struct,subprocess,sys,tempfile,time

def port():
    with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def api(p,method,path,data=None):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=4);c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'});r=c.getresponse();b=r.read();c.close();assert r.status==200,(r.status,b);return json.loads(b)
def wait(fn,secs=40):
    end=time.monotonic()+secs
    while time.monotonic()<end:
        try:
            v=fn()
            if v:return v
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('server startup timeout')
class Serial:
    def __init__(self,fd):self.fd=fd;self.buf=b''
    def send(self,b):os.write(self.fd,b)
    def any(self,markers,seconds=30):
        end=time.monotonic()+seconds
        while not any(x in self.buf for x in markers):
            if time.monotonic()>end:raise AssertionError((markers,self.buf[-2500:]))
            if select.select([self.fd],[],[],.2)[0]:self.buf+=os.read(self.fd,65536)
        marker=min((x for x in markers if x in self.buf),key=lambda x:self.buf.index(x));n=self.buf.index(marker)+len(marker);out=self.buf[:n];self.buf=self.buf[n:];return marker,out
    def until(self,b,seconds=30):return self.any([b],seconds)[1]
root_project=pathlib.Path(__file__).resolve().parents[1]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-arcade-') as temp:
    root=pathlib.Path(temp);data=root/'data';(data/'bbs').mkdir(parents=True)
    # Historical number-guessing fixture is no longer seeded by default.
    game=data/'bbs-doors/arcade';game.mkdir(parents=True)
    shutil.copy(root_project/'assets/retroweb-arcade/ARCADE.COM',game/'ARCADE.COM')
    (game/'door.toml').write_text('name="RetroWeb Arcade"\nexecutable="ARCADE.COM"\ndrop_file="DORINFO1.DEF"\n')
    pnum=port();master,slave=pty.openpty();ser=Serial(master)
    config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{pnum}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';out=log.open('w+');env=dict(os.environ,NO_COLOR='1',RUST_LOG='info',RETROWEB_TEST_PORTABLE_STAGE_CLEANUP='1')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=env)
    try:
        settings=wait(lambda:api(pnum,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
        api(pnum,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        ser.send(b'ATD5\r');ser.until(b'CONNECT');ser.until(b'Choice: ');ser.send(b'N\r');ser.until(b'): ');ser.send(b'Test User\r');ser.until(b'Password (not echoed): ');ser.send(b'testpass\r');ser.until(b'Confirm password: ');ser.send(b'testpass\r');ser.until(b'Command: ')
        def start():
            ser.send(b'D\r'); menu=ser.until(b'Door: ');m=re.search(rb'\[(\d+)\] (?:A )?RetroWeb Arcade',menu);assert m,menu
            ser.send(m.group(1)+b'\r');ser.until(b'RETROWEB ARCADE');ser.until(b'Welcome, Test User!');ser.until(b'Your choice: ')
        def quit():
            ser.send(b'Q');ser.until(b'Returned to RetroWeb BBS.',40);ser.until(b'Command: ');assert not list((data/'bbs').glob('.door-run-*'))
        start()
        ser.send(b'S');ser.until(b'Number Guess: 0');ser.until(b'High-Low:     0');ser.until(b'Math:         0');ser.until(b'Your choice: ')
        # Binary-search the secret and check the hints and scoring. Seven
        # guesses cover the whole 1..100 range.
        ser.send(b'1');ser.until(b'Your guess (1-100): ');lo,hi=1,100
        for n in range(1,8):
            mid=(lo+hi)//2;ser.send(str(mid).encode()+b'\r')
            marker,outcome=ser.any([b'Too low! Try higher.',b'Too high! Try lower.',b'Your score: '])
            if marker==b'Your score: ':
                v=int(ser.until(b'\r\n').strip());assert v==110-10*n,(v,n);ser.until(b'High score saved.');ser.until(b'Your choice: ');break
            if marker==b'Too low! Try higher.':lo=mid+1
            else:hi=mid-1
            assert lo<=hi
            ser.until(b'Your guess (1-100): ')
        else:raise AssertionError('could not guess within seven tries')
        ser.send(b'3')
        for _ in range(2):
            q=ser.until(b'? ');m=re.search(rb'What is (\d+) \+ (\d+)\? ',q);assert m,q
            ser.send(str(int(m.group(1))+int(m.group(2))).encode()+b'\r');ser.until(b'Correct!')
        ser.until(b'? ');ser.send(b'Q');ser.until(b'Your score: 20');ser.until(b'High score saved.');ser.until(b'Your choice: ')
        # High-low: bank one point, retry a losing start if necessary.
        won=False
        for _ in range(10):
            ser.send(b'2');prompt=ser.until(b'[H]igher, [L]ower or [Q]uit: ');m=re.search(rb'Current card: (\d+)',prompt);assert m,prompt
            card=int(m.group(1));ser.send(b'L' if card>=8 else b'H')
            marker,_=ser.any([b'Correct!',b'A tie!',b'Your score: '])
            if marker==b'Correct!':
                ser.until(b'[H]igher, [L]ower or [Q]uit: ');ser.send(b'Q');ser.until(b'Your score: 1');ser.until(b'High score saved.');ser.until(b'Your choice: ');won=True;break
            if marker==b'A tie!':
                ser.until(b'[H]igher, [L]ower or [Q]uit: ');ser.send(b'Q');ser.until(b'Your score: 0')
            else:ser.until(b'0\r\n')
            ser.until(b'Your choice: ')
        assert won,'ten losing high-low attempts'
        ser.send(b'S');table=ser.until(b'Your choice: ');assert b'by Test User' in table and b'Math:         20 by Test User' in table,table
        quit();score=game/'ARCADE.DAT';assert score.exists() and score.stat().st_size==82;before=score.read_bytes();assert before[:4]==b'RWA1'
        start();ser.send(b'S');table=ser.until(b'Your choice: ');assert b'20 by Test User' in table and b'High-Low:     1 by Test User' in table,table
        quit();assert score.read_bytes()==before
        # A bad score file is not overwritten; it warns rather than pretending.
        score.write_bytes(b'operator data')
        start();ser.send(b'S');table=ser.until(b'Your choice: ');assert b'high-score file could not be loaded or saved' in table,table
        ser.send(b'3');q=ser.until(b'? ');m=re.search(rb'What is (\d+) \+ (\d+)\? ',q);assert m,q
        ser.send(str(int(m.group(1))+int(m.group(2))).encode()+b'\r');ser.until(b'Correct!');ser.until(b'? ');ser.send(b'Q')
        ser.until(b'high-score file could not be loaded or saved');ser.until(b'Your choice: ')
        quit();assert score.read_bytes()==b'operator data'
        print('PASS: real serial arcade, all 3 games, caller identity, highscores, restart persistence, no leftover stages, corrupt-score preservation')
    except BaseException:
        out.flush();print('SERIAL TAIL:',ser.buf[-4000:]);print('SERVER LOG:',log.read_text(errors='replace')[-10000:]);raise
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        out.close();os.close(master);os.close(slave)
