import os,sys,socket,ssl,subprocess,time,re,tempfile,pathlib,json,hashlib,http.client,smtplib,threading,queue,base64,struct,zlib,io,zipfile,urllib.parse
from http.server import ThreadingHTTPServer,BaseHTTPRequestHandler
requests=queue.Queue()
slow_gate=threading.Event()
class LLM(BaseHTTPRequestHandler):
 def do_POST(self):
  assert self.path=='/v1/chat/completions', self.path
  data=json.loads(self.rfile.read(int(self.headers['content-length']))); requests.put(data)
  if data['messages'][-1]['content']=='SLOW-FIRST': slow_gate.wait(timeout=10)
  if 'ENDPOINT-ERROR' in data['messages'][-1]['content']:
   body=b'{"error":"LLM test failure"}'; self.send_response(503); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body); return
  body=json.dumps({'choices':[{'message':{'role':'assistant','content':'Mock bot reply'}}]}).encode()
  self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)
 def log_message(self,*a): pass
llm=ThreadingHTTPServer(('127.0.0.1',0),LLM); threading.Thread(target=llm.serve_forever,daemon=True).start()
def freeport():
 s=socket.socket(); s.bind(('127.0.0.1',0)); port=s.getsockname()[1]; s.close(); return port
with tempfile.TemporaryDirectory(prefix='retroweb-bot-smoke-') as d:
 p=pathlib.Path(d); (p/'data/mail').mkdir(parents=True)
 salt='test-salt'; digest=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 (p/'data/mail/accounts.json').write_text(json.dumps({'alice@hotmail.com':{'email':'alice@hotmail.com','username':'alice','domain':'hotmail.com','full_name':'Alice','provider':'hotmail','salt':salt,'password_hash':digest,'created_date':'1998-11-28'}}))
 port,smtp,pop,imap=freeport(),freeport(),freeport(),freeport()
 (p/'config.toml').write_text(f'''listen = "127.0.0.1:{port}"
data_dir = "{d}/data"
mail_enabled = true
smtp_listen = "127.0.0.1:{smtp}"
pop3_listen = "127.0.0.1:{pop}"
imap_listen = "127.0.0.1:{imap}"
try_standard_mail_ports = false
browservice_enabled = false
https_interception_enabled = true
rss_feeds = []
''')
 with open(p/'server.log','w+') as log:
  proc=subprocess.Popen(['/bin/sh',sys.argv[1],'run','-c',str(p/'config.toml')],cwd=d,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,RUST_LOG='info',NO_COLOR='1'))
  try:
   until=time.monotonic()+45
   while time.monotonic()<until:
    text=(p/'server.log').read_text(errors='replace')
    if 'native MSN TCP listener ready' in text and 'Mail SMTP server listening' in text: break
    if proc.poll() is not None: raise RuntimeError(text)
    time.sleep(.1)
   else: raise RuntimeError('server not ready '+text)
   conn=http.client.HTTPConnection('127.0.0.1',port,timeout=10)
   data=json.dumps({'email':'bot@hotmail.com','url':f'http://127.0.0.1:{llm.server_port}','model':'test-model'})
   conn.request('POST','/_api/bots',data,{'Content-Type':'application/json'}); r=conn.getresponse(); reply=r.read(); assert r.status==200 and json.loads(reply)['ok'],(r.status,reply); conn.close()
   # Import a real PNG card via the admin endpoint, including an embedded lorebook.
   card={'spec':'chara_card_v2','spec_version':'2.0','data':{'name':'Ada','description':'{{char}} likes tea with {{user}}.','first_mes':'Hello from the opening.','system_prompt':'Be kind.','character_book':{'scan_depth':3,'entries':[{'keys':['hello'],'content':'LORE: secret lighthouse','enabled':True,'insertion_order':1}]}}}
   def chunk(t,b): return struct.pack('>I',len(b))+t+b+struct.pack('>I',zlib.crc32(t+b)&0xffffffff)
   png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',1,1,8,2,0,0,0))+chunk(b'tEXt',b'chara\x00'+base64.b64encode(json.dumps(card).encode()))+chunk(b'IDAT',zlib.compress(b'\x00\x00\x00\x00'))+chunk(b'IEND',b'')
   archive=io.BytesIO()
   with zipfile.ZipFile(archive,'w') as z: z.writestr('extra.txt','additional card assets')
   png += archive.getvalue()  # hybrid PNG plus ZIP trailer
   conn=http.client.HTTPConnection('127.0.0.1',port,timeout=10)
   conn.request('POST','/_api/bots/card?email=bot%40hotmail.com',png,{'Content-Type':'application/octet-stream'}); r=conn.getresponse(); result=json.loads(r.read()); assert r.status==200 and result['ok'],result; conn.close()
   # The uploaded picture is saved without character-card metadata or ZIP attachments.
   saved=json.loads((p/'data/bots.json').read_text())[0]
   avatar=base64.b64decode(saved['avatar_png']); assert avatar.startswith(b'\x89PNG\r\n\x1a\n') and b'chara\x00' not in avatar and b'additional card assets' not in avatar
   assert struct.unpack('>II',avatar[16:24])==(96,96)
   with smtplib.SMTP('127.0.0.1',smtp,timeout=10) as mail:
    mail.sendmail('alice@hotmail.com',['bot@hotmail.com'],'From: alice@hotmail.com\r\nTo: bot@hotmail.com\r\nSubject: Test mail\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHello=20email=21\r\n')
   req=requests.get(timeout=10); assert 'Hello email!' in req['messages'][-1]['content'] and 'LORE: secret lighthouse' in req['messages'][0]['content'] and 'email reply' in req['messages'][0]['content'],req
   box=p/'data/mail/boxes/alice@hotmail.com.json'
   for i in range(100):
    if box.exists():
     messages=json.loads(box.read_text())['messages']
     if any(x['from']=='bot@hotmail.com' and x['body_text']=='Mock bot reply' for x in messages): break
    time.sleep(.05)
   else: raise AssertionError('no bot mail reply')
   # A backend failure sends a human-sounding email without leaking endpoint details.
   with smtplib.SMTP('127.0.0.1',smtp,timeout=10) as mail:
    mail.sendmail('alice@hotmail.com',['bot@hotmail.com'],'From: alice@hotmail.com\r\nTo: bot@hotmail.com\r\nSubject: Failure test\r\n\r\nENDPOINT-ERROR\r\n')
   req=requests.get(timeout=10); assert 'ENDPOINT-ERROR' in req['messages'][-1]['content'],req
   for i in range(100):
    messages=json.loads(box.read_text())['messages']
    if any(x['from']=='bot@hotmail.com' and x['body_text']=='Sorry I am busy right now, talk later.' for x in messages): break
    time.sleep(.05)
   else: raise AssertionError('no failure fallback in bot email')
   ns=socket.create_connection(('127.0.0.1',1863),timeout=10); ns.settimeout(10); nsf=ns.makefile('rb')
   def cmd(s):
    ns.sendall(s.encode())
    while True:
     line=nsf.readline().decode()
     if line.startswith('MSG '): nsf.read(int(line.split()[-1])); continue
     return line
   assert 'MSNP9' in cmd('VER 1 MSNP9 MSNP8 CVR0\r\n')
   assert cmd('CVR 2 0x0409 win 5.1 i386 MSNMSGR 6.0.0602 MSMSGS alice@hotmail.com\r\n').startswith('CVR 2')
   assert 'TWN S' in cmd('USR 3 TWN I alice@hotmail.com\r\n')
   sock=socket.create_connection(('127.0.0.1',port),timeout=10); sock.sendall(b'CONNECT login.passport.com:443 HTTP/1.1\r\nHost: login.passport.com\r\n\r\n')
   head=b''
   while not head.endswith(b'\r\n\r\n'): head+=sock.recv(1)
   assert b'200' in head,head
   ctx=ssl.create_default_context(cafile=str(p/'data/https-ca/ca-cert.pem')); ctx.set_ciphers('ALL:@SECLEVEL=0'); ctx.minimum_version=ssl.TLSVersion.TLSv1; ctx.maximum_version=ssl.TLSVersion.TLSv1
   with ctx.wrap_socket(sock,server_hostname='login.passport.com') as tls:
    tls.sendall(b'GET /login HTTP/1.0\r\nHost: login.passport.com\r\nAuthorization: Passport1.4 sign-in=alice%40hotmail.com,pwd=secret\r\n\r\n')
    data=b''
    while True:
     v=tls.recv(4096)
     if not v: break
     data+=v
   token=re.search(rb"from-PP='([^']+)'",data).group(1).decode()
   assert cmd(f'USR 4 TWN S {token}\r\n').startswith('USR 4 OK')
   add=cmd('ADD 5 FL bot@hotmail.com Bot\r\n'); assert add.startswith('ADD 5'),add
   nln=nsf.readline().decode(); assert nln.startswith('NLN NLN bot@hotmail.com'),nln
   msnobj=urllib.parse.unquote(nln.strip().split()[-1]); assert 'Type="3"' in msnobj and 'SHA1D="'+base64.b64encode(hashlib.sha1(avatar).digest()).decode()+'"' in msnobj,msnobj
   xfr=cmd('XFR 6 SB\r\n'); assert xfr.startswith('XFR 6 SB'),xfr; ticket=xfr.split()[-1]
   ring_ids=[]
   sb=socket.create_connection(('127.0.0.1',1863),timeout=10); sb.settimeout(10); sf=sb.makefile('rb')
   sb.sendall(f'USR 1 alice@hotmail.com {ticket}\r\nCAL 2 bot@hotmail.com\r\n'.encode())
   for prefix in (b'USR 1 OK',b'CAL 2 RINGING',b'JOI bot@hotmail.com'):
    line=sf.readline(); assert line.startswith(prefix),line
    if prefix==b'CAL 2 RINGING': ring_ids.append(line.split()[-1])
   # Request the advertised object through the real native switchboard.
   context=base64.b64encode(msnobj.encode()+b'\0').decode()
   slp=(f'INVITE MSNMSGR:bot@hotmail.com MSNSLP/1.0\r\nTo: <msnmsgr:bot@hotmail.com>\r\nFrom: <msnmsgr:alice@hotmail.com>\r\nVia: MSNSLP/1.0/TLP ;branch={{ABC}}\r\nCSeq: 0\r\nCall-ID: {{DEF}}\r\nContent-Type: application/x-msnmsgr-sessionreqbody\r\n\r\nEUF-GUID: {{A4268EEC-FEC5-49E5-95C3-F126696BDBF6}}\r\nSessionID: 42\r\nAppID: 1\r\nContext: {context}\r\n\r\n').encode()+b'\0'
   peer_header=struct.pack('<IIQQIIIIQ',0,77,0,len(slp),len(slp),0,555,0,0)
   payload=b'MIME-Version: 1.0\r\nContent-Type: application/x-msnmsgrp2p\r\nP2P-Dest: bot@hotmail.com\r\n\r\n'+peer_header+slp+struct.pack('>I',0)
   avatar_request=payload
   sb.sendall(f'MSG 11 D {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 11\r\n'
   received=bytearray(); got_ack=False; got_200=False; got_prep=False
   while len(received)<len(avatar):
    line=sf.readline(); assert line.startswith(b'MSG bot@hotmail.com'),line
    frame=sf.read(int(line.split()[-1])); _,binary=frame.split(b'\r\n\r\n',1)
    sid,ident,offset,total,length,flags,ackid,ackuid,acksize=struct.unpack('<IIQQIIIIQ',binary[:48]); data=binary[48:48+length]
    if flags==2: got_ack=ackid==77 and ackuid==555
    elif sid==0: got_200=b'MSNSLP/1.0 200 OK' in data
    elif sid==42 and flags==0: got_prep=(data==b'\0'*4)
    elif sid==42 and flags==0x20: assert offset==len(received) and total==len(avatar); received.extend(data)
    else: raise AssertionError((sid,flags))
   assert got_ack and got_200 and got_prep and received==avatar
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHello MSN!'
   sb.sendall(f'MSG 3 A {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 3\r\n'
   req=requests.get(timeout=10); assert req['messages'][-1]['content']=='Hello MSN!' and req['model']=='test-model' and 'LORE: secret lighthouse' in req['messages'][0]['content'] and 'emoji are not supported' in req['messages'][0]['content'] and 'Most messages should contain no emoticon' in req['messages'][0]['content'] and 'Ada likes tea with alice@hotmail.com' in req['messages'][0]['content'],req
   header=sf.readline(); assert header.startswith(b'MSG bot@hotmail.com'),header
   response=sf.read(int(header.split()[-1])); assert b'Mock bot reply' in response,response
   # Endpoint errors remain logged on the server, but the chat reply is natural.
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nENDPOINT-ERROR'
   sb.sendall(f'MSG 12 A {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 12\r\n'
   req=requests.get(timeout=10); assert req['messages'][-1]['content']=='ENDPOINT-ERROR',req
   header=sf.readline(); assert header.startswith(b'MSG bot@hotmail.com'),header
   response=sf.read(int(header.split()[-1])); assert response.endswith(b'Sorry I am busy right now, talk later.'),response
   # Keep context while the switchboard remains open.
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nStill here'
   sb.sendall(f'MSG 4 A {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 4\r\n'
   req=requests.get(timeout=10); assert [m['role'] for m in req['messages']]==['system','user','assistant','user'],req
   header=sf.readline(); assert header.startswith(b'MSG bot@hotmail.com'),header; assert b'Mock bot reply' in sf.read(int(header.split()[-1]))
   # OUT must really close the SB, without requiring notification sign-out.
   sb.sendall(b'OUT\r\n'); assert sf.readline()==b'OUT\r\n'; assert sf.readline()==b''; sf.close(); sb.close()
   xfr=cmd('XFR 8 SB\r\n'); ticket=xfr.split()[-1]
   sb=socket.create_connection(('127.0.0.1',1863),timeout=10); sb.settimeout(10); sf=sb.makefile('rb')
   sb.sendall(f'USR 1 alice@hotmail.com {ticket}\r\nCAL 2 bot@hotmail.com\r\n'.encode())
   for prefix in (b'USR 1 OK',b'CAL 2 RINGING',b'JOI bot@hotmail.com'):
    line=sf.readline(); assert line.startswith(prefix),line
    if prefix==b'CAL 2 RINGING': ring_ids.append(line.split()[-1])
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nSLOW-FIRST'
   sb.sendall(f'MSG 3 A {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 3\r\n'
   req=requests.get(timeout=10); assert len(req['messages'])==2 and not 'LORE: secret lighthouse' in req['messages'][0]['content'],req
   # Close while the old LLM reply is still pending; it must not leak into the next chat.
   sb.sendall(b'OUT\r\n'); assert sf.readline()==b'OUT\r\n'; assert sf.readline()==b''; sf.close(); sb.close()
   xfr=cmd('XFR 9 SB\r\n'); ticket=xfr.split()[-1]
   sb=socket.create_connection(('127.0.0.1',1863),timeout=10); sb.settimeout(10); sf=sb.makefile('rb')
   sb.sendall(f'USR 1 alice@hotmail.com {ticket}\r\nCAL 2 bot@hotmail.com\r\n'.encode())
   for prefix in (b'USR 1 OK',b'CAL 2 RINGING',b'JOI bot@hotmail.com'):
    line=sf.readline(); assert line.startswith(prefix),line
    if prefix==b'CAL 2 RINGING': ring_ids.append(line.split()[-1])
   assert len(ring_ids)==3 and len(set(ring_ids))==3,ring_ids
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nThird chat'
   sb.sendall(f'MSG 3 A {len(payload)}\r\n'.encode()+payload); assert sf.readline()==b'ACK 3\r\n'
   req=requests.get(timeout=10); assert len(req['messages'])==2 and req['messages'][-1]['content']=='Third chat',req
   header=sf.readline(); assert header.startswith(b'MSG bot@hotmail.com'),header; assert b'Mock bot reply' in sf.read(int(header.split()[-1]))
   slow_gate.set()
   # Also exercise EOF without OUT; the notification session remains signed in.
   sf.close(); sb.close()
   # Reuse the notification session to create a new ticket, then use HTTP gateway SB.
   xfr=cmd('XFR 7 SB\r\n'); ticket=xfr.split()[-1]
   def gateway(path, body):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=10)
    c.request('POST','http://gateway.messenger.hotmail.com/gateway/gateway.dll?'+path,body,{'Host':'gateway.messenger.hotmail.com','Content-Type':'application/x-msn-messenger'})
    r=c.getresponse(); result=(r.status,dict(r.getheaders()),r.read()); c.close(); return result
   status,headers,body=gateway('Action=open&Server=SB&IP=messenger.hotmail.com', f'USR 1 alice@hotmail.com {ticket}\r\n'.encode()); assert status==200 and b'USR 1 OK' in body,(status,body)
   hdr=next(v for k,v in headers.items() if k.lower()=='x-msn-messenger'); session=re.search(r'SessionID=([^;]+)',hdr).group(1)
   status,_,body=gateway('SessionID='+session,b'CAL 2 bot@hotmail.com\r\n'); assert b'JOI bot@hotmail.com' in body,body
   status,_,wire=gateway('SessionID='+session,f'MSG 11 D {len(avatar_request)}\r\n'.encode()+avatar_request); assert status==200 and wire.startswith(b'ACK 11\r\n')
   wire=wire[len(b'ACK 11\r\n'):]; received=bytearray(); got_200=False
   while wire:
    pos=wire.index(b'\r\n'); line=wire[:pos]; wire=wire[pos+2:]; assert line.startswith(b'MSG bot@hotmail.com'),line
    length=int(line.split()[-1]); frame,wire=wire[:length],wire[length:]; _,binary=frame.split(b'\r\n\r\n',1)
    sid,ident,offset,total,length,flags,ackid,ackuid,acksize=struct.unpack('<IIQQIIIIQ',binary[:48]); data=binary[48:48+length]
    if sid==0 and flags==0: got_200=b'MSNSLP/1.0 200 OK' in data
    if sid==42 and flags==0x20: assert offset==len(received); received.extend(data)
   assert got_200 and received==avatar
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nVia gateway'
   status,_,body=gateway('SessionID='+session,f'MSG 3 A {len(payload)}\r\n'.encode()+payload); assert b'ACK 3' in body,body
   req=requests.get(timeout=10); assert req['messages'][-1]['content']=='Via gateway',req
   result=body
   for i in range(100):
    if b'Mock bot reply' in result: break
    time.sleep(.05); status,_,result=gateway('SessionID='+session+'&Action=poll',b'')
   else: raise AssertionError(('gateway did not receive bot reply',result))
   status,headers,body=gateway('SessionID='+session,b'OUT\r\n'); assert status==200 and b'OUT' in body,(status,body)
   hdr=next(v for k,v in headers.items() if k.lower()=='x-msn-messenger'); assert 'Session=close' in hdr,hdr
   status,_,_=gateway('SessionID='+session+'&Action=poll',b''); assert status==410,status
   xfr=cmd('XFR 10 SB\r\n'); ticket=xfr.split()[-1]
   status,headers,body=gateway('Action=open&Server=SB&IP=messenger.hotmail.com',f'USR 1 alice@hotmail.com {ticket}\r\n'.encode()); assert status==200 and b'USR 1 OK' in body,body
   hdr=next(v for k,v in headers.items() if k.lower()=='x-msn-messenger'); session=re.search(r'SessionID=([^;]+)',hdr).group(1)
   status,_,body=gateway('SessionID='+session,b'CAL 2 bot@hotmail.com\r\n'); assert b'JOI bot@hotmail.com' in body,body
   payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nGateway reopened'
   status,_,body=gateway('SessionID='+session,f'MSG 3 A {len(payload)}\r\n'.encode()+payload); assert b'ACK 3' in body,body
   req=requests.get(timeout=10); assert len(req['messages'])==2 and req['messages'][-1]['content']=='Gateway reopened',req
   result=body
   for i in range(100):
    if b'Mock bot reply' in result: break
    time.sleep(.05); status,_,result=gateway('SessionID='+session+'&Action=poll',b'')
   else: raise AssertionError(('reopened gateway did not receive bot reply',result))
   status,headers,_=gateway('SessionID='+session+'&Action=close',b''); assert status==200 and 'Session=close' in next(v for k,v in headers.items() if k.lower()=='x-msn-messenger')
   nsf.close(); ns.close()
   # Editing model settings must not erase the saved card or avatar.
   c=http.client.HTTPConnection('127.0.0.1',port,timeout=10); c.request('POST','/_api/bots',json.dumps({'email':'bot@hotmail.com','url':f'http://127.0.0.1:{llm.server_port}','model':'test-model'}),{'Content-Type':'application/json'}); r=c.getresponse(); assert r.status==200,r.read(); r.read(); c.close()
   assert base64.b64decode(json.loads((p/'data/bots.json').read_text())[0]['avatar_png'])==avatar
   # Relaunch using the same data directory, then verify the avatar survived and card removal clears it.
   proc.terminate(); proc.wait(timeout=10)
   with (p/'config.toml').open('a') as cfg: cfg.write('admin_token = "test-admin"\n')
   proc=subprocess.Popen(['/bin/sh',sys.argv[1],'run','-c',str(p/'config.toml')],cwd=d,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,RUST_LOG='info',NO_COLOR='1'))
   until=time.monotonic()+30
   while True:
    if proc.poll() is not None: raise RuntimeError('restart failed '+(p/'server.log').read_text(errors='replace'))
    try:
     c=http.client.HTTPConnection('127.0.0.1',port,timeout=1); c.request('GET','/_api/bots',headers={'X-Admin-Token':'test-admin'}); r=c.getresponse(); listing=json.loads(r.read()); c.close(); break
    except (OSError,ConnectionError):
     if time.monotonic()>until: raise
     time.sleep(.1)
   assert listing['bots'][0]['has_avatar'] and listing['bots'][0]['character_name']=='Ada',listing
   for headers in ({},{'X-Admin-Token':'wrong'}):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=10); c.request('GET','/_api/bots',headers=headers); r=c.getresponse(); assert r.status==401,r.read(); r.read(); c.close()
   c=http.client.HTTPConnection('127.0.0.1',port,timeout=10); c.request('POST','/_api/bots/card/remove',json.dumps({'email':'bot@hotmail.com'}),{'Content-Type':'application/json','X-Admin-Token':'test-admin'}); r=c.getresponse(); assert r.status==200,r.read(); r.read(); c.close()
   saved=json.loads((p/'data/bots.json').read_text())[0]; assert 'avatar_png' not in saved and 'character' not in saved
   print('PASS: admin-token protection, avatar transfer/persistence, natural failure replies, SMTP, bot chat and session isolation')
  finally:
   proc.terminate()
   try: proc.wait(timeout=10)
   except subprocess.TimeoutExpired: proc.kill(); proc.wait()
llm.shutdown()
