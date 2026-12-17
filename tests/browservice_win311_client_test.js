// Run the served Win3.11 client with no XMLHTTP in an IE5-like VM.
// The iframe's src setter records requests; callbacks simulate script replies.
const fs=require('fs'),vm=require('vm'),assert=require('assert');
const html=fs.readFileSync(process.argv[2],'utf8');
const match=html.match(/<script language="JavaScript" type="text\/javascript">([\s\S]*?)<\/script>/i);
assert(match && html.includes('Windows 3.11 IE 5.0 client'));
assert(html.includes('id="bvaction"') && match[1].includes('/__bv__/act-frame?'));
if(process.env.BV_ES3_CHECK) {
 const ast=require('acorn').parse(match[1],{ecmaVersion:3});
 function visit(n,depth){if(!n||typeof n!=='object')return;if(n.type==='FunctionExpression'||(n.type==='FunctionDeclaration'&&depth))throw Error('nested/anonymous function');let d=depth+(n.type==='FunctionDeclaration'?1:0);for(const v of Object.values(n))if(Array.isArray(v))v.forEach(x=>visit(x,d));else if(v&&typeof v==='object')visit(v,d)}visit(ast,0);
}
const els={},requests=[],timers=new Map(),alerts=[],opened=[];let tid=0;
for(const id of ['bvstage','bvpopbar','bvdownload','bvclipboard','bvaction','bva','bvb']) els[id]={id,style:{},focus(){},select(){}};
Object.defineProperty(els.bvaction,'src',{get(){return this.url},set(value){this.url=value;requests.push({url:value,done:false})}});
let all;
if(process.argv.includes('--all-item')) all={item:id=>els[id]};
else if(process.argv.includes('--all-callable')) all=id=>els[id];
else if(process.argv.includes('--all-global')) all=null;
else all=els;
const document={all,title:'Test',body:{clientWidth:640,clientHeight:480},execCommand(){return false}};
const ctx={document,window:null,name:'',location:{href:'http://example.test:88/'},Math,Date,
 alert(s){alerts.push(s)},open(u){opened.push(u);return {}},
 setTimeout(code,delay){assert.equal(typeof code,'string');const id=++tid;timers.set(id,{code,delay});return id},
 clearTimeout(id){timers.delete(id)},setInterval(code){assert.equal(typeof code,'string');ctx.interval=code;return ++tid},
 clipboardData:{getData(){return 'paste'}},
 ActiveXObject:function(){throw Error('Automation server cannot create object')},
};ctx.window=ctx;if(process.argv.includes('--all-global'))Object.assign(ctx,els);
vm.createContext(ctx);vm.runInContext('encodeURIComponent=undefined;JSON=undefined;Array.prototype.push=undefined;Array.prototype.shift=undefined;',ctx);
vm.runInContext(match[1],ctx,{timeout:3000});
assert(els.bvb.src && els.bvb.src.includes('/frame.jpg?'));
for(let i=0;i<300;i++) {const x=i%2?els.bva:els.bvb;x.onload();}
function flush(){for(let rounds=0;rounds<30;rounds++){let found=false;for(const [id,t] of timers){if(t.delay===0){timers.delete(id);vm.runInContext(t.code,ctx);found=true;break}}if(!found)return;}throw Error('zero timer loop')}
function ev(x){return Object.assign({clientX:12,clientY:24,button:1,ctrlKey:false,altKey:false,metaKey:false,shiftKey:false,keyCode:0,detail:1},x||{})}
function pending(){return requests.find(r=>!r.done)}
function seq(req){return +new URL(req.url).searchParams.get('afseq')}
function complete(response){const req=pending();assert(req,'missing action');req.done=true;ctx.bvWin311ActionDone(seq(req),response||{ok:true});flush();return req}
assert.equal(requests.length,0);
document.onmousedown(ev());document.onmouseup(ev({button:0}));document.onkeypress(ev({keyCode:233}));
assert.equal(requests.length,1,'single flight');assert(pending().url.includes('&op=mousedown'));let old=seq(pending());complete();
assert(pending().url.includes('&op=mouseup'));const before=requests.length;ctx.bvWin311ActionDone(old,{ok:true});flush();assert.equal(requests.length,before,'late token ignored');complete();
assert(pending().url.includes('&op=char&c=%C3%A9'));complete();assert(!pending());
document.onkeydown(ev({keyCode:86,ctrlKey:true}));assert(pending().url.includes('&op=text&t=paste'));complete();
document.onmousemove(ev());let move=[...timers.values()].find(t=>t.delay===32);assert(move);vm.runInContext(move.code,ctx);assert(pending().url.includes('&op=move'));complete();
ctx.onmousewheel(ev({deltaY:2}));let wheel=[...timers.values()].find(t=>t.delay===16);assert(wheel);vm.runInContext(wheel.code,ctx);assert(pending().url.includes('&op=wheel'));complete();
vm.runInContext(ctx.interval,ctx);assert(pending().url.includes('&op=poll'));complete({title:'New title',popups:[{url:'http://popup.test:88/'}]});assert.equal(document.title,'New title');assert.equal(opened[0],'http://popup.test:88/');
// Never issue a destructive cut when XMLHTTP is unavailable.
const beforeCut=requests.length;document.onkeydown(ev({keyCode:88,ctrlKey:true}));assert.equal(requests.length,beforeCut);assert(alerts.some(x=>x.includes('Could not copy text')));
// A failed or missing reply must not replay or reorder uncertain input.
document.onmousedown(ev());let stuck=pending(),watch=[...timers.values()].find(t=>t.delay===20000);assert(watch);vm.runInContext(watch.code,ctx);assert(alerts.some(x=>x.includes('reload')));assert.equal(pending(),stuck);
console.log('PASS Win3.11 without XMLHTTP: 300 frames, ordered mouse/keyboard, stale reply rejection, polling, paste, popup, timer safety, safe cut');
