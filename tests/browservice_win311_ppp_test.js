// Exercise the actually served PPP IE shell with old APIs absent and a fake clock.
const fs=require('fs'),vm=require('vm'),assert=require('assert');
const html=fs.readFileSync(process.argv[2],'utf8'),match=html.match(/<script language="JavaScript" type="text\/javascript">([\s\S]*?)<\/script>/i);
assert(match && match[1].includes('function bvPppManifest('));
if(process.env.BV_ES3_CHECK){const ast=require('acorn').parse(match[1],{ecmaVersion:3});function visit(n,d){if(!n||typeof n!=='object')return;if(n.type==='FunctionExpression'||(n.type==='FunctionDeclaration'&&d))throw Error('nested/anonymous function');let k=d+(n.type==='FunctionDeclaration'?1:0);for(const v of Object.values(n))if(Array.isArray(v))v.forEach(x=>visit(x,k));else if(v&&typeof v==='object')visit(v,k)}visit(ast,0)}
const win311=html.includes('Windows 3.11 IE 5.0 client');let now=1000,next=0;const timers=new Map(),frames=[],manifests=[],requests=[],images=[],els={},alerts=[];
function FakeDate(){} FakeDate.prototype.getTime=function(){return now};
function node(id){return {id,style:{},focus(){},select(){},parentNode:null}}
for(const id of ['bvstage','bvpopbar','bvdownload','bvclipboard','bvaction','bvpatch','bva','bvb'])els[id]=node(id);
els.bvstage.children=[];els.bvstage.appendChild=function(n){n.parentNode=this;this.children.push(n)};els.bvstage.removeChild=function(n){n.parentNode=null;this.children=this.children.filter(x=>x!==n)};
for(const id of ['bva','bvb'])Object.defineProperty(els[id],'src',{set(v){this.url=v;frames.push({id,url:v})},get(){return this.url}});
Object.defineProperty(els.bvpatch,'src',{set(v){assert(win311,'unexpected navigation sound');this.url=v;manifests.push(v)},get(){return this.url}});
Object.defineProperty(els.bvaction,'src',{set(v){this.url=v;requests.push({url:v,done:false})},get(){return this.url}});
function createElement(){const n=node('region');Object.defineProperty(n,'src',{set(v){this.url=v;if(v.includes('/patch.jpg?'))images.push(n)},get(){return this.url}});return n}
const document={all:els,getElementById:id=>els[id],createElement,title:'Test',body:{clientWidth:640,clientHeight:480},execCommand(){return false}};
function Xhr(){this.readyState=0;this.status=0;}Xhr.prototype.open=function(method,url){this.url=url};let manifestXhr;
Xhr.prototype.send=function(){
 if(this.url.includes('/patch-list?')){
  assert.equal(param(this.url,'json'),1);
  manifests.push(this.url);manifestXhr=this;return;
 }
 requests.push({url:this.url,xhr:this,done:false})};
const ctx={document,window:null,name:'',location:{href:'http://example.test:88/'},Math,Date:FakeDate,alert(s){alerts.push(s)},open(){return {}},setTimeout(code,delay){const id=++next;timers.set(id,{code,at:now+delay});return id},clearTimeout(id){timers.delete(id)},setInterval(code,delay){ctx.interval=code;ctx.intervalDelay=delay;return ++next},XMLHttpRequest:win311?undefined:Xhr,ActiveXObject:function(){throw Error('not available')},clipboardData:{getData(){return ''}}};ctx.window=ctx;
vm.createContext(ctx);vm.runInContext('encodeURIComponent=undefined;JSON=undefined;Array.prototype.push=undefined;Array.prototype.shift=undefined;',ctx);vm.runInContext(match[1],ctx,{timeout:3000});
function advance(t){assert(t>=now);let count=0;while(true){let f=null;for(const [id,x] of timers)if(x.at<=t&&(!f||x.at<f.x.at))f={id,x};if(!f)break;assert(++count<2000,'timer loop');now=f.x.at;timers.delete(f.id);if(typeof f.x.code==='function')f.x.code();else vm.runInContext(f.x.code,ctx)}now=t}
function ev(){return {clientX:12,clientY:24,button:1,ctrlKey:false,altKey:false,metaKey:false,shiftKey:false,keyCode:0,detail:1}}
function param(url,k){return +new URL(url).searchParams.get(k)}
function pending(){return requests.find(a=>!a.done)}
function ack(){let a=pending();assert(a);a.done=true;if(win311)ctx.bvWin311ActionDone(param(a.url,'afseq'),{ok:true});else{a.xhr.status=200;a.xhr.responseText='{"ok":true}';a.xhr.readyState=4;a.xhr.onreadystatechange()};advance(now)}
function manifest(batch,record){const u=manifests[manifests.length-1];const token=param(u,'token');
 if(win311)ctx.bvPppManifest(token,batch,record);
 else {
  assert(manifestXhr);
  Object.assign(manifestXhr,{status:200,readyState:4,responseText:JSON.stringify([token,batch,record])});
  manifestXhr.onreadystatechange();manifestXhr=null;
 }
 advance(now)}
const gap=win311?1400:350;
assert.equal(ctx.intervalDelay,win311?2500:800,'reduced Win3.11 background action polling');
assert.equal(frames.length,1);els.bvb.onload();advance(now);assert.equal(manifests.length,1);
manifest(41,[[0,20,30,50,50,0]]);assert.equal(images.length,1);assert.equal(ctx.bvPppInflight,1,'only one image request');images[0].onload.call(images[0]);advance(now);
assert.equal(els.bvstage.children.length,1);if(win311){advance(now+1399);assert.equal(manifests.length,1,'Win3.11 paint cooldown');advance(now+1)}else advance(now+gap);
assert.equal(manifests.length,2);assert.equal(param(manifests[1],'ack'),41);assert.equal(param(manifests[1],'cx'),20);assert.equal(param(manifests[1],'cw'),50);
manifest(42,[[0,10,20,130,120,0]]);assert.equal(images.length,2);images[1].onload.call(images[1]);advance(now);assert.equal(els.bvstage.children.length,1,'previous region replaced, not layered');assert(!images[0].parentNode);
document.onmousedown(ev());assert(pending());ack();advance(now+(win311?350:0));assert.equal(manifests.length,3,'input wakes the client');assert.equal(param(manifests[2],'abort'),42);assert.equal(param(manifests[2],'mask'),1,'completed region acknowledged on interruption');
manifest(43,[[0,0,0,640,480,1]]);assert.equal(images.length,3);assert.equal(ctx.bvPppInflight,1);images[2].onload.call(images[2]);advance(now);assert.equal(els.bvstage.children.length,1,'full update removes prior region');assert(ctx.bvPppBaseOverlay===images[2]);assert.equal(ctx.bvPppRegion,null);
advance(now+gap);assert.equal(manifests.length,4);assert.equal(param(manifests[3],'ack'),43);assert(!manifests[3].includes('&cx='),'full image resets region union');
manifest(44,[[0,220,100,60,40,0]]);assert.equal(images.length,4);advance(now+30000);assert.equal(ctx.bvPppInflight,1,'slow image is not cancelled at 30 seconds');
document.onmouseup(ev());assert.equal(ctx.bvPppInflight,0);ack();advance(now+(win311?350:0));assert.equal(manifests.length,5);assert.equal(param(manifests[4],'abort'),44);assert.equal(param(manifests[4],'mask'),0);assert(!images[3].parentNode);
manifest(45,[[0,220,100,60,40,0]]);assert.equal(images.length,5);images[4].onerror.call(images[4]);advance(now+1000);assert.equal(images.length,6,'failed image retried');images[5].onload.call(images[5]);advance(now);assert.equal(els.bvstage.children.length,2,'one full base and one region');
// A two-second transfer has already exceeded the normal paint interval.
advance(now+gap);
manifest(46,[[0,220,100,60,40,0]]);
advance(now+2000);
const slow=images[images.length-1],beforeSlow=manifests.length;
slow.onload.call(slow);
const pause=win311?1400:100;
advance(now+pause-1);
assert.equal(manifests.length,beforeSlow,'leave room for user input');
advance(now+1);
assert.equal(manifests.length,beforeSlow+1,'respect the post-paint interval even after a slow transfer');
assert.equal(param(manifests[beforeSlow],'ack'),46);
// Only XMLHTTP clients accelerate an idle poll interrupted by input.
document.onmousedown(ev());
ack();
manifest(0,[]);
if(win311){
 advance(now+3499);
 assert.equal(manifests.length,beforeSlow+1,'Win16 keeps its idle interval');
 advance(now+1);
}
assert.equal(manifests.length,beforeSlow+2,'recheck after stale idle response');
manifest(47,[[0,220,100,60,40,0]]);
const latest=images[images.length-1];
latest.onload.call(latest);
advance(now);
const startManifests=manifests.length;
for(let j=0;j<20;j++){
 const prev=now;advance(now+gap);assert.equal(manifests.length,startManifests+j+1,'one manifest per completed update');
 manifest(100+j,[[0,220,100,60,40,0]]);assert.equal(ctx.bvPppInflight,1);let img=images[images.length-1];img.onload.call(img);advance(now);
 assert(now-prev>=gap);assert.equal(els.bvstage.children.length,2,'long run keeps layers bounded');
}
advance(now+gap);assert.equal(manifests.length,startManifests+21);document.body.clientWidth=800;ctx.onresize();advance(now+80);assert(pending().url.includes('&op=poll'));ack();advance(now+(win311?500:250));assert.equal(frames.length,2,'resize fetches a fresh baseline');assert.equal(els.bvstage.children.length,0,'resize clears old layers');els.bva.onload();advance(now);assert.equal(manifests.length,startManifests+22);
manifest(0,null);advance(now);assert.equal(frames.length,3,'missing baseline safely falls back to full frames');assert.deepStrictEqual(alerts,[]);
console.log('PASS: '+(win311?'Win3.11':'Win98/NT')+' single region, full-image switch, bounded layers, 20-update pacing, priority, retry and resize');
