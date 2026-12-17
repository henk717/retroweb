#!/usr/bin/env python3
"""PPP end-to-end tests over a PTY, including routed and unshaped viewport TCP."""
import hashlib,base64,http.client,http.server,json,os,pathlib,pty,random,re,signal,socket,subprocess,sys,tempfile,time,threading,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve())
profile=sys.argv[2] if len(sys.argv)>2 else '2'
link=sys.argv[3] if len(sys.argv)>3 else None
mode=sys.argv[4] if len(sys.argv)>4 else ''
measure=mode=='measure'
client=str((pathlib.Path(__file__).parent/'ppp_client_harness/target/debug/retroweb-ppp-client-test').resolve())
def api(p,m,u,d=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=8);c.request(m,u,None if d is None else json.dumps(d),{'Content-Type':'application/json'});r=c.getresponse();x=r.read();c.close();return r.status,json.loads(x)
def wait(f):
 end=time.monotonic()+30
 while time.monotonic()<end:
  try:
   r=f()
   if r:return r
  except (OSError,ValueError,http.client.HTTPException):pass
  time.sleep(.05)
 raise AssertionError('startup timeout')
with tempfile.TemporaryDirectory(prefix='retroweb-ppp-e2e-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir()
 if os.environ.get('TEST_STALE_ROUTE'): (data/'runtime_state.json').write_text(json.dumps({'modem_custom_dials':[{'dial_number':'4','command':'/bin/cat'}]}))
 if os.environ.get('TEST_LEGACY_PERSISTED'): (data/'runtime_state.json').write_text(json.dumps({'modem_impairments_auto':False,'modem_latency_ms':2000,'modem_loss_percent':10}))
 with socket.socket() as sk:sk.bind(('127.0.0.1',0));web=sk.getsockname()[1]
 cfg=root/'config.toml'; bv=mode in ('brow88','brow-custom','brow-frame','brow-slow','brow311','brow98delta','browntdelta');bvport=18888 if mode=='brow-custom' else 88
 ftp_fixture=None
 if mode in ('ftp-proxy','ftp-native','ftp-native-active','ftp-native-cache','ftp-native-local','ftp-native-gnu'):
  class FtpProto(http.server.BaseHTTPRequestHandler):
   def log_message(self,*args):pass
   def do_GET(self):
    if getattr(self.server,'dead',False):
     self.connection.shutdown(socket.SHUT_RDWR);self.connection.close();return
    if self.path.startswith('ftp://ftp.gnu.org/'):
     body=b'<title>Protoweb - Host Not Found</title>';self.send_response(503);self.send_header('Content-Type','text/html');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body);return
    if self.path=='ftp://remote.test/sample.bin':body=b'PPP-FTP-PROTOWEB';ct='application/octet-stream'
    elif self.path=='ftp://ftp.inode.com/':body=b'<html><a href="ftp://ftp.inode.com/games/">games/</a><a href="ftp://ftp.inode.com/file.bin">file.bin</a></html>';ct='text/html'
    elif self.path=='ftp://ftp.inode.com/file.bin':body=b'PPP-FTP-BINARY\x00';ct='application/octet-stream'
    else:self.send_error(404);return
    self.send_response(200);self.send_header('Content-Type',ct);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
    if mode=='ftp-native-cache' and self.path=='ftp://ftp.inode.com/file.bin':self.server.dead=True
  ftp_fixture=http.server.ThreadingHTTPServer(('127.0.0.1',0),FtpProto);threading.Thread(target=ftp_fixture.serve_forever,daemon=True).start()
 if mode=='ftp-native-local':
  mirror=data/'ftp'/'ftp.inode.com';(mirror/'games').mkdir(parents=True);(mirror/'file.bin').write_bytes(b'PPP-FTP-BINARY\x00')
 cfg.write_text(f'listen="127.0.0.1:{web}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled={str(bv).lower()}\nbrowservice_port={bvport}\nrss_feeds=[]\n' + (f'pipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{ftp_fixture.server_port}"\n' if ftp_fixture else ('pipeline_order=["real_protoweb"]\nprotoweb_proxy="wayback.protoweb.org:7851"\n' if mode=='ftp-native-live' else '')))
 runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
 if mode=='aim-ppp':
  salt='ppp-test-salt'; email='ppptest@aol.com';(data/'mail').mkdir()
  (data/'mail/accounts.json').write_text(json.dumps({email:dict(email=email,username='ppptest',domain='aol.com',full_name='PPP Test',provider='aol',salt=salt,password_hash=hashlib.sha256((salt+':retroweb-mail:aimpass1').encode()).hexdigest(),created_date='2002-01-01')}))
 master,slave=pty.openpty();log=(root/'log').open('w+');proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,start_new_session=True,env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN=os.environ.get('RETROWEB_BROWSER_BIN','/bin/true')))
 try:
  st=wait(lambda:api(web,'GET','/_api/status')[1]['settings']);st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);
  if mode=='aim-ppp':
   body=urllib.parse.urlencode({'login':'ppptest','passwd':'aimpass1'})
   c=http.client.HTTPConnection('127.0.0.1',web,timeout=10);c.request('POST','http://www.aol.com/netmail/login',body,{'Content-Type':'application/x-www-form-urlencoded'});r=c.getresponse();assert b'New Mail' in r.read();c.close()
  if os.environ.get('TEST_LEGACY_PERSISTED'): assert st['modem_impairments_auto'] is False and st['modem_latency_ms']==2000 and st['modem_loss_percent']==10
  if link:st.update(modem_link_profile=link)
  if os.environ.get('TEST_MANUAL_IMPAIRMENTS'):st.update(modem_impairments_auto=False,modem_latency_ms=2000,modem_loss_percent=10)
  assert api(web,'POST','/_api/settings',st)[0]==200
  wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
  fixture=None; extra=[]
  if mode in ('brow-frame','brow-slow'):
   class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_GET(self):
     body=b"<html><title>PPP viewport fixture</title><body>Rendered over PPP</body></html>"
     if mode=='brow-slow':
      rng=random.Random(10);rects=['<rect x="%d" y="%d" width="8" height="8" fill="#%06x"/>'%(x,y,rng.randrange(0x1000000)) for y in range(0,480,8) for x in range(0,640,8)]
      svg=('<svg xmlns="http://www.w3.org/2000/svg" width="640" height="480">'+''.join(rects)+'</svg>').encode()
      body=b'<html><body style="margin:0"><img src="data:image/svg+xml;base64,'+base64.b64encode(svg)+b'"></body></html>'
     self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
   fixture=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler);threading.Thread(target=fixture.serve_forever,daemon=True).start();extra=[str(fixture.server_port)]
  try:
   if mode=='brow-slow':
    # Preload the target so the first frame contains a deliberately large image.
    ppp=int(wait(lambda: (re.search(r'Transparent HTTP Capture\s*:\s*127\.0\.0\.1:(\d+)',(root/'log').read_text()) or [None,None])[1]))
    u=f'http://127.0.0.1:{fixture.server_port}/'
    params={'u':u,'w':640,'h':480,'s':'stream1'}
    if not os.environ.get('PPP_NO_WID'):params['wid']='ppp-test'
    q=urllib.parse.urlencode(params)
    c=http.client.HTTPConnection('127.0.0.1',ppp,timeout=20);c.request('GET','/__bv__/frame.jpg?'+q,headers={'Host':'example.test:88','Connection':'close'});r=c.getresponse();r.read();c.close()
    cdp=int(wait(lambda:(re.search(r'Browservice active on local CDP 127\.0\.0\.1:(\d+)',(root/'log').read_text()) or [None,None])[1]))
    time.sleep(1)
    def target_list():
     c=http.client.HTTPConnection('127.0.0.1',cdp,timeout=2);c.request('GET','/json/list');r=c.getresponse();v=json.loads(r.read());c.close();return v
    tid=wait(lambda:next((x['id'] for x in target_list() if x.get('url')==u),None))
    child=subprocess.Popen([client,str(master),profile,mode]+extra,pass_fds=(master,),stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    time.sleep(float(os.environ.get('PPP_SLOW_PROBE_SECS','5.5')))
    assert child.poll() is None,'image arrived too fast to test idle while receiving'
    assert any(x['id']==tid for x in target_list()),'tab closed despite real PPP guest ACK progress'
    out,err=child.communicate(timeout=120)
    result=subprocess.CompletedProcess(child.args,child.returncode,out,err)
    print('PASS: PPP image ACKs kept backend target alive beyond idle timeout')
   else:
    result=subprocess.run([client,str(master),profile]+([mode] if mode else [])+extra,pass_fds=(master,),capture_output=True,text=True,timeout=90,env=dict(os.environ,PPP_HTML_OUT=str(root/'ppp-shell.html')))
  finally:
   if fixture:fixture.shutdown();fixture.server_close()
  if result.returncode!=0:raise AssertionError((result.stdout,result.stderr,(root/'log').read_text(errors='replace')[-6000:]))
  if mode in ('brow311','brow98delta','browntdelta'):
   subprocess.run(['node',str(pathlib.Path(__file__).with_name('browservice_win311_ppp_test.js')),str(root/'ppp-shell.html')],check=True,timeout=20)
   if os.environ.get('PPP_SHELL_CAPTURE'): pathlib.Path(os.environ['PPP_SHELL_CAPTURE']).write_bytes((root/'ppp-shell.html').read_bytes())
  if measure:
   vals=[int(v) for v in result.stdout.strip().split('MEASURE ')[1].split(',')]; small=sorted(vals[:9]); median=small[4]; large=vals[9];
   if profile in ('2','4'): assert median<100 and large<300,(link,vals)
   elif link=='v90_56k': assert 85<=median<=260 and 350<=large<=950,(link,vals)
   elif link=='v32_14k': assert 95<=median<=350 and 1100<=large<=2200,(link,vals)
   elif link=='bell_9600': assert 100<=median<=400 and 1700<=large<=3000,(link,vals)
   elif link=='isdn_128k': assert 15<=median<=200 and 120<=large<=550,(link,vals)
   print(f'PASS: PPP {profile} {link}: idle median {median}ms; 1000-byte RTT {large}ms; samples {vals[:9]}')
  elif mode in ('aim-ppp','aim-web'):
   print(result.stdout.strip())
  elif mode in ('ftp-native','ftp-native-active','ftp-native-raw','ftp-native-cache','ftp-native-local','ftp-native-live','ftp-native-gnu'):
   print(result.stdout.strip())
  elif mode=='ftp-proxy':
   _,elapsed,count=result.stdout.strip().split();assert int(count)>50;print(f'PASS: FTP-over-HTTP reaches ProtoWeb through PPP {profile}: {count} bytes in {elapsed}ms (PTY)')
  elif bv:
   _,elapsed,count=result.stdout.strip().split();elapsed=int(elapsed);count=int(count);assert count>(1000 if mode in ('brow-frame','brow-slow') else 5000)
   if mode not in ('brow-frame','brow-slow'):assert elapsed<4500,(profile,link,elapsed,count)
   print(f'PASS: direct viewport via PPP {profile} {link} port {bvport}: {count} bytes in {elapsed}ms')
  elif mode in ('tcp','tcp80','tcp8080','tcp2121'):
   _,elapsed,count=result.stdout.strip().split();elapsed=int(elapsed);count=int(count);assert count==8192
   if profile=='1':assert 1200<=elapsed<=10000,(elapsed,count)
   if profile in ('2','4'):assert elapsed<4000,(elapsed,count)
   print(f'PASS: TCP transfer over PPP {profile}: {count} bytes in {elapsed}ms')
  elif mode=='loaded':
   _,elapsed,count=result.stdout.strip().split();elapsed=int(elapsed);count=int(count);assert 750<=elapsed<=6000 and count==9,(elapsed,count)
   print(f'PASS: loaded 56k PPP queues small ping behind 8 frames: {elapsed}ms, {count}/9 replies')
  else:print(result.stdout.strip())
 finally:
  try:os.killpg(proc.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:proc.wait(timeout=10)
  except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
  if ftp_fixture:ftp_fixture.shutdown();ftp_fixture.server_close()
  # The signal also terminates Chromium's children; allow them to finish
  # releasing the temporary profile before TemporaryDirectory removes it.
  if mode in ('brow-frame','brow-slow'): time.sleep(1)
  os.close(master);os.close(slave);log.close()
