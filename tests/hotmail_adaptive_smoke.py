#!/usr/bin/env python3
"""Real sessions/mail operations across UA-selected Hotmail views in both modes."""
import http.client, os, pathlib, re, socket, subprocess, sys, tempfile, time, urllib.parse

def freeport():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p

def request(p,path,ua,method='GET',data=None,cookie=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=20);h={'Host':'www.hotmail.com','User-Agent':ua}
 if data is not None: data=urllib.parse.urlencode(data);h['Content-Type']='application/x-www-form-urlencoded'
 if cookie: h['Cookie']=cookie
 c.request(method,path,body=data,headers=h);r=c.getresponse();raw=r.read();status=r.status;headers=dict(r.getheaders());c.close();return status,headers,raw

binary=str(pathlib.Path(sys.argv[1]).resolve());ape='--ape' in sys.argv
xp='Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)';new='Mozilla/5.0 (Windows NT 10.0; Win64; x64)';old='Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)';win2k='Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 5.0)';win16='Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)'
with tempfile.TemporaryDirectory(prefix='rw-hotmail-') as tmp:
 root=pathlib.Path(tmp);p=freeport();config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n'); log=(root/'server.log').open('w+')
 proc=subprocess.Popen((['/bin/sh',binary] if ape else [binary])+['run','-c',str(config)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  for i in range(300):
   if proc.poll() is not None: raise RuntimeError((root/'server.log').read_text())
   try: s=socket.create_connection(('127.0.0.1',p),timeout=.2);s.close();break
   except OSError:time.sleep(.1)
  else: raise RuntimeError('no server')
  for mode,base in [('proxy','http://www.hotmail.com'),('portal','/__retroweb__/webmail/hotmail')]:
   user='mail'+mode
   def rq(path,ua=xp,method='GET',data=None,cookie=None):return request(p,base+path,ua,method,data,cookie)
   for agent in [xp,old,'Mozilla/2.0 (compatible; MSIE 3.02; Windows 3.1)']:
    st,_,landing=rq('/login',agent);assert st==200 and b'class="hotlogin-page"' in landing and b'class="hotlogin-sidebar"' in landing and b'class="hotlogin-bottom" valign="bottom"' in landing
   status,h,b=rq('/signup',xp,'POST',{'username':user,'password':'secret123','password2':'secret123','full_name':'Mail Tester'});assert status==200 and b'Congratulations' in b and b'class="hot03header"' in b,(mode,b[:1000])
   cookie=h['Set-Cookie'].split(';')[0];assert h['Vary']=='User-Agent' and h['Cache-Control']=='no-store'
   # The same account switches theme per request, not based on login or global state.
   for ua,view in [(xp,'web'),(new,'web'),(old,'explorer'),(win16,'explorer'),('Mozilla/4.0 (compatible; MSIE 5.0; Win16)','explorer'),(win2k,'explorer'),('Mozilla/5.0 (X11; Linux)','explorer'),('Mozilla/2.0 (compatible; MSIE 3.02; Windows 3.1)','original'),('', 'original')]:
    status,h,b=rq('/inbox',ua,cookie=cookie);assert h['Vary']=='User-Agent',(mode,ua)
    assert (b'class="hot03header"' in b)==(view=='web') and (b'hm03_ban_tl.gif' in b)==(view=='explorer'),(mode,ua,b[:800])
    if view=='original': assert b'hotmail_bg.gif' in b and b'Compose Mail' in b and b'&bull;' not in b and b'height="1%"' not in b and b'height="99%"' not in b
    if view=='explorer': assert b'hm03_ban_l_on.gif" width="165" height="40"' in b and b'Write E-mail' in b and b'hm03_tab_corner_on.gif' in b and b'hm03_tab_corner_off.gif' in b and b'hm03_tab_tile_off.gif' in b and b'colspan="7"' in b
    if view=='web': assert b'class="mailnav"' not in b and b'>Calendar<' not in b and b'>Contacts<' not in b
   for name in ['hm03_ban_l_on','hm03_ban_l_off','hm03_tab_tile_on','hm03_tab_tile_off','hm03_tab_corner_on','hm03_tab_corner_off','hm03_ban_tl','hm03_folder_online_on','hm03_tab_r_on-off','hm03_newmsg_unmarked','msn9_message','msn9_folder_yellow','msn9_listhead','msn9_delete']:
    path='/__retroweb__/asset/'+name+'.gif' if mode=='portal' else base+'/__retroweb__/asset/'+name+'.gif'
    st,hh,image=request(p,path,xp);assert st==200 and image.startswith(b'GIF') and hh['Content-Type']=='image/gif',(mode,name,st,hh,image[:100])
    if name in ('hm03_ban_l_on','hm03_ban_l_off','hm03_ban_tl','hm03_folder_online_on','hm03_tab_r_on-off','hm03_newmsg_unmarked','hm03_tab_tile_on','hm03_tab_tile_off','hm03_tab_corner_on','hm03_tab_corner_off','msn9_message'):
     st,_,old_image=request(p,path,win16);assert st==200 and old_image==image and image[:6]==b'GIF87a'
     pos=13+(3*(1<<((image[10]&7)+1)) if image[10]&128 else 0)
     assert image[pos]==0x2c and not (image[pos+9]&0x40), (name,'must be noninterlaced, with no extensions')
   # IE3 uses the same real account, but with simple, content-sized tables.
   ie3='Mozilla/2.0 (compatible; MSIE 3.02; Windows 3.1)'
   for path in ['/inbox','/compose','/setup']:
    st,h,b=rq(path,ie3,cookie=cookie);assert st==200 and b'&bull;' not in b and b'height="1%"' not in b and b'height="99%"' not in b and b'Compose Mail' in b
   st,h,b=rq('/compose',xp,cookie=cookie);assert b'New Message' in b and b'name="body"' in b and b'class="hot03header"' in b
   st,h,b=rq('/compose',old,cookie=cookie);assert b'Write E-mail' in b and b'name="body"' in b and b'hm03_ban_tl.gif' in b
   assert b'hm03_ban_l_off.gif" width="165" height="40"' in b and b'hm03_tab_corner_off.gif' in b and b'hm03_tab_corner_on.gif' in b and b'hm03_tab_tile_on.gif' in b and b'hm03_tab_r_off-on.gif' in b and b'colspan="7"' in b
   assert re.search(rb'<a class="tab" href="[^"]*/inbox\?sid=[^"]+">My E-mail</a>', b)
   assert re.search(rb'<a class="tab" href="[^"]*/compose\?sid=[^"]+">.*?Write E-mail</a>', b)
   for n in [1,2]:
    st,h,b=rq('/send',xp,'POST',{'to':user+'@hotmail.com','subject':'Test subject '+str(n),'body':'Real message '+str(n)},cookie);assert st==200 and b'Message sent!' in b and ('Test subject '+str(n)).encode() in b
   st,h,b=rq('/inbox?folder=INBOX',xp,cookie=cookie); assert time.strftime('%b %d, %Y',time.gmtime()).encode() in b, 'new message dates should reflect the actual UTC delivery time'; ids=re.findall(rb'name="select_(\d+)"',b);assert len(ids)>=2 and b'3 unread' in b, (ids,b); ids=ids[:2]
   uid=ids[0].decode();st,h,b=rq('/read?uid='+uid,xp,cookie=cookie);assert b'Real message' in b and b'Reply' in b and b'Read Message' in b
   st,h,b=rq('/inbox',old,cookie=cookie);assert b'Test subject 1' in b and b'Test subject 2' in b and b'hm03_ban_tl.gif' in b
   # Bulk actions are real, folder-scoped and work across both renderers.
   st,h,b=rq('/inbox?show=unread',xp,cookie=cookie);assert ('select_'+uid).encode() not in b and b'Show me mail:' in b
   st,h,b=rq('/delete-selected',old,'POST',{'folder':'INBOX','op':'Mark as Unread','select_'+uid:'1'},cookie);assert b'marked unread' in b
   st,h,b=rq('/inbox?show=unread',xp,cookie=cookie);assert ('select_'+uid).encode() in b
   st,h,b=rq('/delete-selected',old,'POST',{'folder':'INBOX','op':'Junk','select_'+uid:'1'},cookie);assert b'moved to Junk' in b
   st,h,b=rq('/inbox?folder=Junk',xp,cookie=cookie);assert ('select_'+uid).encode() in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'Junk','op':'Move','target':'INBOX','select_'+uid:'1'},cookie);assert b'moved to INBOX' in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'INBOX','op':'Move','target':'bad-folder','select_'+uid:'1'},cookie);assert b'Invalid message action' in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'Junk','op':'Delete','select_'+uid:'1'},cookie);assert b'No messages selected' in b
   st,h,b=rq('/read?uid='+uid,old,cookie=cookie);assert b'Real message' in b and b'hm03_ban_tl.gif' in b
   st,h,b=rq('/inbox?folder=Sent',xp,cookie=cookie);assert b'Test subject 1' in b and b'Test subject 2' in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'INBOX',**{'select_'+i.decode():'1' for i in ids}},cookie);assert b'2 message(s) moved to Trash.' in b and b'Test subject 1' not in b
   st,h,b=rq('/inbox?folder=Trash',xp,cookie=cookie);assert b'Test subject 1' in b and b'Test subject 2' in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'Trash','select_'+uid:'1'},cookie);assert b'permanently deleted' in b
   st,h,b=rq('/delete-selected',xp,'POST',{'folder':'Sent','select_'+uid:'1'},cookie); assert b'No messages selected' in b  # do not move IDs from a different folder
   st,h,b=rq('/setup',xp,cookie=cookie);assert b'POP3' in b and b'class="hot03header"' in b
   st,h,b=rq('/logout',xp,cookie=cookie);assert b'signed out' in b.lower()
   st,h,b=rq('/inbox',xp,cookie=cookie);assert b'Hotmail Member Sign-In' in b and b'hm03_ban_tl.gif' not in b
   for agent,view in [(xp,'web'),(old,'explorer'),(win16,'explorer'),(ie3,'original')]:
    st,h,b=rq('/login',agent,'POST',{'login':user,'passwd':'secret123'}); location=h.get('Location','')
    assert st==302 and location.startswith(base+'/inbox?sid=') and 'rw_hm_sid=' in h.get('Set-Cookie','') and 'secret123' not in location,(mode,st,h)
    # Follow with no cookie as well: IE can use the session ID in the Location.
    st,_,b=request(p,location,agent);assert st==200 and user.encode() in b and b'INBOX' in b.upper()
    assert (b'hm03_ban_tl.gif' in b)==(view=='explorer') and (b'class="hot03header"' in b)==(view=='web')
  print('PASS: Hotmail 1999/2003 per-request, embedded original GIFs, both modes, send/read/seen/folders/batch delete/logout/login')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
