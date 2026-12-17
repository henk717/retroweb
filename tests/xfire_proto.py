#!/usr/bin/env python3
"""Shared Xfire wire codec and test client.

Extracted from `tests/xfire_network_smoke.py` so the network smoke and the
mixed-protocol group smoke share one implementation of the Xfire framing:
a two-byte big-endian length prefix, a one-byte message kind, a one-byte
attribute count, and then the attributes themselves.
"""
import hashlib,socket,struct,time

ATTR_STRING=1;ATTR_INT=2;ATTR_SID=3;ATTR_LIST=4;ATTR_STRING_MAP=5;ATTR_DID=6;ATTR_INT8=8;ATTR_INT8_MAP=9
RAW_NAMES={132:{0x0b},141:{0x4c},150:{0x21,0x22,0x23},151:{0x19,0x1a},152:{0x01,0x19},153:{0x19,0x1a},155:{0x04}}
# Room notifications (kinds 350 and up) carry single byte attribute names.
RAW_ALL_KINDS=set(range(350,391))

def s_val(s):
 b=s.encode();return (ATTR_STRING,struct.pack('<H',len(b))+b)
def i_val(i):
 return (ATTR_INT,struct.pack('<i',i & 0xffffffff))
def b_val(b):
 return (ATTR_INT8,bytes([b]))
def sid_val(s):
 assert len(s)==16;return (ATTR_SID,bytes(s))
def list_int(xs):
 return (ATTR_LIST,bytes([ATTR_INT])+struct.pack('<H',len(xs))+b''.join(struct.pack('<i',x & 0xffffffff) for x in xs))
def list_str(xs):
 return (ATTR_LIST,bytes([ATTR_STRING])+struct.pack('<H',len(xs))+b''.join(struct.pack('<H',len(s.encode()))+s.encode() for s in xs))
def list_sid(xs):
 return (ATTR_LIST,bytes([ATTR_SID])+struct.pack('<H',len(xs))+b''.join(bytes(s) for s in xs))
def smap(entries):
 out=bytes([len(entries)])
 for k,t,v in entries:
  kb=k.encode();out+=bytes([len(kb)])+kb+bytes([t])+v
 return (ATTR_STRING_MAP,out)
def smap_int(k,i):
 return (k,ATTR_INT,struct.pack('<i',i & 0xffffffff))
def smap_str(k,s):
 b=s.encode();return (k,ATTR_STRING,struct.pack('<H',len(b))+b)
def smap_byte(k,b):
 return (k,ATTR_INT8,bytes([b]))
def smap_int_typed(k,i):  # msgtype is a 32-bit int on the wire
 return (k,ATTR_INT,struct.pack('<i',i & 0xffffffff))
def did_val(d):
 assert len(d)==21;return (ATTR_DID,bytes(d))
def list_did(ds):
 for d in ds:assert len(d)==21
 return (ATTR_LIST,bytes([ATTR_DID])+struct.pack('<H',len(ds))+b''.join(bytes(d) for d in ds))
def imap(entries):
 """Integer-keyed attribute map (type 0x09).

 One count byte, then per entry a one byte key, a one byte type and the
 value. The room protocol uses this for the `msg` attribute of a kind 25
 request. Each entry is a (key, (type, payload)) pair."""
 out=bytes([len(entries)])
 for k,value in entries:
  out+=bytes([k & 0xff])+bytes([value[0]])+value[1]
 return (ATTR_INT8_MAP,out)

def msg(kind,attrs):
 body=struct.pack('<HB',kind,len(attrs))
 for raw,name,value in attrs:
  if raw:body+=bytes([name])
  else:nb=name.encode() if isinstance(name,str) else name;body+=bytes([len(nb)])+nb
  body+=bytes([value[0]])+value[1]
 return struct.pack('<H',len(body)+2)+body

def attr_text(name,value):return (False,name,value)
def attr_raw(name,value):return (True,name,value)

def line(f):
 l=f.readline();assert l,l;return l.decode().strip()

def readn(s,n):
 b=b''
 while len(b)<n:
  x=s.recv(n-len(b))
  if not x:raise EOFError((n,b))
  b+=x
 return b

def parse_value(t,buf,pos):
 if t==ATTR_STRING:
  n=struct.unpack('<H',buf[pos:pos+2])[0];return buf[pos+2:pos+2+n].decode(),pos+2+n
 if t==ATTR_INT:
  return struct.unpack('<i',buf[pos:pos+4])[0],pos+4
 if t==ATTR_SID:
  return bytes(buf[pos:pos+16]),pos+16
 if t==ATTR_DID:
  return bytes(buf[pos:pos+21]),pos+21
 if t==ATTR_INT8:
  return buf[pos],pos+1
 if t==ATTR_LIST:
  item=buf[pos];count=struct.unpack('<H',buf[pos+1:pos+3])[0];pos+=3;items=[]
  for _ in range(count):
   v,pos=parse_value(item,buf,pos);items.append(v)
  return items,pos
 if t==ATTR_STRING_MAP:
  count=buf[pos];pos+=1;d={}
  while count:
   n=buf[pos];k=buf[pos+1:pos+1+n].decode();pos+=1+n
   t2=buf[pos];pos+=1
   v,pos=parse_value(t2,buf,pos);d[k]=v;count-=1
  return d,pos
 if t==ATTR_INT8_MAP:
  count=buf[pos];pos+=1;d={}
  while count:
   k=buf[pos];pos+=1
   t2=buf[pos];pos+=1
   v,pos=parse_value(t2,buf,pos);d[k]=v;count-=1
  return d,pos
 raise AssertionError(f'unknown attribute type {t}')

class Client:
 def __init__(self,p,greet=True):
  self.s=socket.create_connection(('127.0.0.1',p),timeout=10);self.s.settimeout(10)
  from collections import deque
  self.stash=deque()
  self.frames=[]
  if greet:self.s.sendall(b'UA01')
 def send(self,kind,attrs):
  self.s.sendall(msg(kind,attrs))
 def challenge(self):
  self.send(3,[attr_text('version',i_val(70)),attr_text('major_version',i_val(1))])
  reply=self.recv_frames([128])[128]
  return reply['salt']
 def login(self,name,password,expect_success=True):
  salt=self.challenge()
  inner=hashlib.sha1((name+password+'UltimateArena').encode()).hexdigest()
  response=hashlib.sha1((inner+salt).encode()).hexdigest()
  self.send(1,[attr_text('name',s_val(name)),attr_text('password',s_val(response)),attr_text('flags',i_val(0))])
  reply=self.recv_frames([130,129],all_of=False)
  if not expect_success:
   assert 129 in reply,reply;return None
  assert 130 in reply,reply
  return reply[130]
 def flurry(self):
  self.send(17,[attr_text('conn',i_val(1)),attr_text('nat',i_val(0)),attr_text('naterr',i_val(0)),attr_text('sec',i_val(0)),attr_text('clientip',i_val(0)),attr_text('upnpinfo',s_val(''))])
  return self.recv_frames([141,151,152,148,155,131,132])
 def recv_frames(self,wanted,timeout=10,all_of=True):
  out={};deadline=time.time()+timeout
  need=(lambda: all(k in out for k in wanted)) if all_of else (lambda: any(k in out for k in wanted))
  while True:
   # Move the wanted frames out of the stash. A frame is removed by
   # identity: removing it by index shifts the remaining ones.
   for k,a in list(self.stash):
    if k in wanted:
     out[k]=a
     for j,(k2,a2) in enumerate(self.stash):
      if k2==k and a2 is a:
       del self.stash[j];break
   if need():break
   rem=deadline-time.time()
   if rem<=0:break
   try:
    frame=self.read_one_frame(min(0.5,rem))
   except TimeoutError:
    if need() or deadline-time.time()<=0:break
    continue
   kind,attrs=frame
   if kind in wanted:out[kind]=attrs
   else:self.stash.append(frame)
  self.s.settimeout(0.4)
  try:
   while True:
    frame=self.read_one_frame(0.4)
    kind,attrs=frame
    if kind in wanted:out[kind]=attrs
    else:self.stash.append(frame)
  except TimeoutError:
   pass
  finally:
   self.s.settimeout(timeout)
  return out
 def read_one_frame(self,timeout):
  self.s.settimeout(timeout)
  buf=readn(self.s,2)
  size=struct.unpack('<H',buf)[0]-2
  body=readn(self.s,size)
  kind,count=struct.unpack('<HB',body[:3]);pos=3;attrs={}
  raws=RAW_NAMES.get(kind,set());allraw=kind in RAW_ALL_KINDS
  for _ in range(count):
   first=body[pos]
   if allraw or first in raws:
    name=first;pos+=1
   else:
    n=body[pos];name=body[pos+1:pos+1+n];pos+=1+n
   t=body[pos];pos+=1
   v,pos=parse_value(t,body,pos)
   key=name if isinstance(name,int) else name.decode()
   attrs[key]=v
  self.frames.append((kind,attrs))
  return kind,attrs
 def find_frame(self,kind,pred,timeout=10):
  for k,a in reversed(self.frames):
   if k==kind and pred(a):return a
  return self.expect_match(kind,pred,timeout)
 def expect_match(self,kind,pred,timeout=10):
  deadline=time.time()+timeout
  while time.time()<deadline:
   for i,(k,a) in enumerate(list(self.stash)):
    if k==kind and pred(a):
     del self.stash[i];return a
   try:
    frame=self.read_one_frame(min(0.5,deadline-time.time()))
   except TimeoutError:
    continue
   if frame[0]==kind and pred(frame[1]):return frame[1]
   self.stash.append(frame)
  raise TimeoutError((kind, 'no matching frame'))
 def expect(self,kind,timeout=10):
  return self.recv_frames([kind],timeout)[kind]
 def close(self):
  try:self.s.close()
  except OSError:pass
