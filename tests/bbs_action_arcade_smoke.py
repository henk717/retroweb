#!/usr/bin/env python3
"""Linux PTY real BBS/DOSEMU2 test for the action arcade.
ACTION_MANUAL=1 installs the executable into an older RetroWeb for development.
"""
import collections,http.client,json,os,pathlib,pty,re,select,shutil,socket,struct,subprocess,sys,tempfile,time

def freeport():
    with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def api(p,method,path,data=None):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=4);c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'});r=c.getresponse();b=r.read();c.close();assert r.status==200,(r.status,b);return json.loads(b)
def wait(fn,seconds=30):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            x=fn()
            if x:return x
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('startup timeout')
class Serial:
    def __init__(self,fd):self.fd=fd;self.buf=b'';self.history=b''
    def send(self,b):os.write(self.fd,b)
    def until(self,m,seconds=30):
        end=time.monotonic()+seconds
        while m not in self.buf:
            if time.monotonic()>end:raise AssertionError((m,self.buf[-2500:]))
            if select.select([self.fd],[],[],.15)[0]:
                x=os.read(self.fd,65536);self.buf+=x;self.history+=x
        n=self.buf.index(m)+len(m);v=self.buf[:n];self.buf=self.buf[n:];return v
binary=str(pathlib.Path(sys.argv[1]).resolve());project=pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix='retroweb-action-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';(data/'bbs').mkdir(parents=True)
    game=data/'bbs-doors/action'
    if os.getenv('ACTION_MANUAL'):
        game.mkdir(parents=True);shutil.copy(project/'assets/retroweb-action/ACTION.COM',game/'ACTION.COM')
        (game/'door.toml').write_text('name="A Action Arcade"\nexecutable="ACTION.COM"\ndrop_file="DORINFO1.DEF"\n')
    pnum=freeport();master,slave=pty.openpty();ser=Serial(master);config=root/'config.toml'
    config.write_text(f'listen="127.0.0.1:{pnum}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';out=log.open('w+');env=dict(os.environ,NO_COLOR='1',RUST_LOG='info',RETROWEB_TEST_PORTABLE_STAGE_CLEANUP='1')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=env)
    try:
        settings=wait(lambda:api(pnum,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
        api(pnum,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        ser.send(b'ATD5\r');ser.until(b'CONNECT');ser.until(b'Choice: ');ser.send(b'N\r');ser.until(b'): ');ser.send(b'Test User\r');ser.until(b'Password (not echoed): ');ser.send(b'testpass\r');ser.until(b'Confirm password: ');ser.send(b'testpass\r');ser.until(b'Command: ')
        def start():
            ser.send(b'D\r');menu=ser.until(b'Door: ');m=re.search(rb'\[(\d+)\] (?:A Action Arcade|RetroWeb Action Arcade)',menu);assert m,menu
            ser.send(m.group(1)+b'\r');ser.until(b'RETROWEB ACTION ARCADE');ser.until(b'Welcome, Test User!');ser.until(b'Choice: ')
        def home():ser.until(b'RETROWEB ACTION ARCADE');ser.until(b'Choice: ')
        def end_round():
            ser.send(b'Q');s=ser.until(b'Press any key to return to the arcade.',20);m=re.search(rb'Round over\. Score: (\d+)',s);assert m,s
            time.sleep(.3);ser.send(b'X');home();return int(m.group(1))
        def exit_door():
            ser.send(b'Q');ser.until(b'Returned to RetroWeb BBS.',40);ser.until(b'Command: ');assert not list((data/'bbs').glob('.door-run-*'))
        start()
        # Pause the actual timed DOS game, reconstruct the ANSI cells and
        # use a pathfinder to eat one item without hitting the body.
        initial=len(ser.history);ser.send(b'1');ser.until(b'SNAKE - Eat');ser.until(b'Arrows/WASD: steer');ser.until(b'@@');ser.send(b'P');ser.until(b'PAUSED');time.sleep(.8)
        if select.select([master],[],[],0)[0]:ser.buf+=os.read(master,65536)
        assert not re.search(rb'\x1b\[\d+;\d+H@@',ser.buf), 'snake moved while paused'
        canvas={}
        for match in re.finditer(rb'\x1b\[(\d+);(\d+)H(..)',ser.history[initial:],re.S):
            row,col=int(match.group(1)),int(match.group(2))
            if 3<=row<21 and 2<=col<42 and col%2==0:canvas[((col-2)//2,row-3)]=match.group(3)
        heads=[p for p,v in canvas.items() if v==b'@@'];foods=[p for p,v in canvas.items() if v==b'<>'];body={p for p,v in canvas.items() if v==b'[]'}
        assert len(heads)==len(foods)==1 and len(body)==2,(heads,foods,body)
        head=heads[0];tail=[];current=head
        while body:
            near=[p for p in body if abs(p[0]-current[0])+abs(p[1]-current[1])==1];assert len(near)==1,(current,body)
            current=near[0];body.remove(current);tail.append(current)
        dirs=[(0,-1),(1,0),(0,1),(-1,0)];letters=[b'W',b'D',b'S',b'A'];direction=dirs.index((head[0]-tail[0][0],head[1]-tail[0][1]))
        state=(tuple([head]+tail),direction);queue=collections.deque([(state,[])]);seen={state};plan=None
        while queue and plan is None:
            (parts,d),path=queue.popleft()
            for nd,(dx,dy) in enumerate(dirs):
                if (nd+2)%4==d:continue
                nx,ny=parts[0][0]+dx,parts[0][1]+dy
                if not(0<=nx<20 and 0<=ny<18) or (nx,ny) in parts[:-1]:continue
                nxt=(tuple([(nx,ny)]+list(parts[:-1])),nd)
                if (nx,ny)==foods[0]:plan=path+[(nd,nx,ny)];break
                if nxt not in seen:seen.add(nxt);queue.append((nxt,path+[(nd,nx,ny)]))
        assert plan,foods
        ser.send(letters[plan[0][0]]);time.sleep(.15);ser.send(b'P')
        for index,(d,x,y) in enumerate(plan):
            if index:ser.send(letters[d])
            ser.until(b'\x1b['+str(y+3).encode()+b';'+str(x*2+2).encode()+b'H@@',seconds=6)
        ser.until(b'Score: 10',seconds=5);snake_score=end_round();assert snake_score>=10,snake_score
        # Blocks: rotate, move, hard-drop a piece; high score comes from locking.
        ser.send(b'2');ser.until(b'BLOCKS - Complete');ser.until(b'Space: drop');ser.until(b'@@');ser.send(b'\x1b[A');time.sleep(.2);ser.send(b'\x1b[D');time.sleep(.2);ser.send(b' ');time.sleep(.7);score=end_round();assert score>=1,score
        # Road advances in real time and steering works. Bank a nonzero score.
        ser.send(b'3');ser.until(b'ROAD DODGE');ser.until(b'Q: finish');ser.until(b'||');ser.send(b'A');time.sleep(1.2);score=end_round();assert score>=1,score
        ser.send(b'S');table=ser.until(b'Press any key to return.');assert b'Blocks: 1 by Test User' in table or re.search(rb'Blocks: [1-9]\d* by Test User',table),table;assert re.search(rb'Road Dodge: [1-9]\d* by Test User',table),table
        time.sleep(.3);ser.send(b'X');home();exit_door()
        scorefile=game/'ACTION.DAT';before=scorefile.read_bytes();assert len(before)==82 and before[:4]==b'RWA2',before
        start();ser.send(b'S');table2=ser.until(b'Press any key to return.');assert b'Snake: 10 by Test User' in table2,table2;time.sleep(.3);ser.send(b'X');home();exit_door();assert scorefile.read_bytes()==before
        scorefile.write_bytes(b'operator data');start();ser.send(b'S');bad=ser.until(b'Press any key to return.');assert b'score file unreadable' in bad,bad;time.sleep(.3);ser.send(b'X');home()
        ser.send(b'3');ser.until(b'ROAD DODGE');ser.until(b'Q: finish');ser.until(b'||');time.sleep(1);ser.send(b'Q');bad=ser.until(b'Press any key to return to the arcade.');assert b'score could not be saved' in bad,bad
        time.sleep(.3);ser.send(b'X');home();exit_door();assert scorefile.read_bytes()==b'operator data'
        print('PASS: real DOS COM1, ANSI action games, snake food, arrow movement/pause/drop, score saves/reloads, corrupt data retained, cleanup')
    except BaseException:
        out.flush();print('SERIAL HISTORY:',repr(ser.history[-6000:]));print('LOG:',log.read_text(errors='replace')[-10000:]);raise
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        out.close();os.close(master);os.close(slave)
