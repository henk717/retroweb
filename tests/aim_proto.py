#!/usr/bin/env python3
"""Shared OSCAR (AIM) wire helper for the scripted smokes.

Extracted from `tests/aim_group_chat_smoke.py` so the AIM group smoke and
the mixed-protocol Xfire group smoke share one OSCAR client.
"""
import hashlib,socket,struct,time

def snac(f,s,body=b'',id=1):return struct.pack('!HHHI',f,s,0,id)+body
def readn(s,n):
 b=b''
 while len(b)<n:
  x=s.recv(n-len(b))
  if not x:raise EOFError((n,b))
  b+=x
 return b

# Food groups and subtypes.
NAV,CHAT=0x0d,0x0e
NAV_REQUEST_CHAT_RIGHTS=0x02;NAV_REQUEST_EXCHANGE_INFO=0x03;NAV_REQUEST_ROOM_INFO=0x04;NAV_CREATE_ROOM=0x08;NAV_INFO=0x09
CHAT_ROOM_INFO_UPDATE=0x02;CHAT_USERS_JOINED=0x03;CHAT_USERS_LEFT=0x04;CHAT_MSG_TO_HOST=0x05;CHAT_MSG_TO_CLIENT=0x06
NAV_TLV_MAX_CONCURRENT_ROOMS=0x0002;NAV_TLV_EXCHANGE_INFO=0x0003;NAV_TLV_ROOM_INFO=0x0004
ROOM_TLV_ROOM_NAME=0x00d3
CHAT_TLV_SENDER_INFO=0x0003;CHAT_TLV_MESSAGE_INFO=0x0005;CHAT_TLV_ENABLE_REFLECTION=0x0006
MESSAGE_TLV_TEXT=0x0001;MESSAGE_TLV_ENCODING=0x0002;MESSAGE_TLV_LANG=0x0003
PRIVATE_EXCHANGE=5

def tlv(k,b):return struct.pack('!HH',k,len(b))+b
def tlvs(b):
 d={}
 while b:
  assert len(b)>=4;(k,n)=struct.unpack('!HH',b[:4]);assert len(b)>=4+n;d[k]=b[4:4+n];b=b[4+n:]
 return d

class Oscar:
 def __init__(self,p):
  self.s=socket.create_connection(('127.0.0.1',p),timeout=10);self.s.settimeout(10);self.seq=1;self.stash=[];assert self.recv()[0]==1
 def send(self,ch,body):self.s.sendall(struct.pack('!BBHH',42,ch,self.seq,len(body))+body);self.seq+=1
 def recv(self):
  magic,ch,seq,n=struct.unpack('!BBHH',readn(self.s,6));assert magic==42;return ch,readn(self.s,n)
 def get(self,f,t,timeout=10):
  found=self.try_get(f,t,timeout)
  if found is None:raise AssertionError(('no SNAC',f,t))
  return found
 def try_get(self,f,t,timeout=10):
  deadline=time.time()+timeout
  for i,(sf,st,body) in enumerate(self.stash):
   if (sf,st)==(f,t):return self.stash.pop(i)[2]
  while time.time()<deadline:
   try:
    self.s.settimeout(max(0.2,min(1.0,deadline-time.time())))
    ch,b=self.recv()
   except TimeoutError:
    continue
   finally:
    self.s.settimeout(10)
   if ch!=2:continue
   sf,st=struct.unpack('!HH',b[:4])
   if (sf,st)==(f,t):return b[10:]
   self.stash.append((sf,st,b[10:]))
  return None
 def close(self):self.s.close()

def login(p,name,password):
 """Sign in to the native OSCAR listener and return the authenticated client."""
 a=Oscar(p);a.send(1,b'\0\0\0\1');a.send(2,snac(0x17,6,tlv(1,name.encode())))
 challenge=a.get(0x17,7);n=struct.unpack('!H',challenge[:2])[0];challenge=challenge[2:2+n]
 digest=hashlib.md5(challenge+hashlib.md5(password.encode()).digest()+b'AOL Instant Messenger (SM)').digest()
 a.send(2,snac(0x17,2,tlv(1,name.encode())+tlv(0x25,digest),2));reply=tlvs(a.get(0x17,3));a.close()
 assert 5 in reply and 6 in reply,reply
 b=Oscar(p);b.cookie=reply[6];b.send(1,b'\0\0\0\1'+tlv(6,reply[6]));b.groups=b.get(1,3)
 b.send(2,snac(1,0x17,struct.pack('!HHHHHHHHHHHH',1,3,2,1,3,1,4,1,9,1,19,4)))
 assert b.get(1,0x18);b.send(2,snac(1,6));assert b.get(1,7)
 b.send(2,snac(1,2));return b

def im(name,msg):
 """Build an OSCAR instant-message body for `name`."""
 b=msg.encode();f=b'\x05\x01\x00\x03\x01\x01\x02'+b'\x01\x01'+struct.pack('!H',len(b)+4)+b'\0\0\0\0'+b
 name=name.encode();return b'12345678\0\1'+bytes([len(name)])+name+tlv(2,f)

def im_text(body):
 """Extract the text and sender of an OSCAR instant message.

 The server writes the outgoing IM body as:
   cookie(8) 0x00 0x01  sender_len(1) sender(sender_len)
   00 00 00 01  tlv(1, ..)  tlv(2, message_block)
 where `message_block` is a TLV stream with a one-byte id, a one-byte
 version and a two-byte length; TLV id 1 holds the text.
 """
 p=8+2                                  # cookie(8) + 0x00 0x01
 n=body[p];p+=1
 sender=body[p:p+n].decode();p+=n
 p+=4                                   # 00 00 00 01
 block=tlvs(body[p:])
 content=block.get(2,b'')
 text=None
 c=0
 while c+4<=len(content):
  tid=content[c];ver=content[c+1]
  ln=struct.unpack('!H',content[c+2:c+4])[0];c+=4
  payload=content[c:c+ln];c+=ln
  if tid==1 and ver==1 and len(payload)>=4:
   charset=struct.unpack('!H',payload[0:2])[0]
   raw=payload[4:]
   if charset==0:text=raw.decode('ascii',errors='replace')
   elif charset==2:text=raw.decode('utf-16-be',errors='replace')
 return sender,text
 return sender,vals.get(0x0001,b'').decode('utf-8','replace')
