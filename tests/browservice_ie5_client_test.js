// Run the actually served viewport script in a constrained IE5-like VM.
// This emulates missing JScript 5.5 features; it is not a real IE engine.
const fs = require('fs'), vm = require('vm'), assert = require('assert');
const html = fs.readFileSync(process.argv[2], 'utf8'), modern = process.argv.includes('--modern'), win311 = process.argv.includes('--win311'), win98 = process.argv.includes('--win98') || win311;
const match = html.match(/<script language="JavaScript" type="text\/javascript">([\s\S]*?)<\/script>/i);
assert(match, 'viewport script missing');
const code = match[1], events = [], xhrs = [], timers = [], opened = [], alerts = [];
let syncRequests = [], syncResponses = [], keyboardEventActive = false, clipboardWrites = [], denyClipboard = false, throwCopy = false, blockPopup = false;
if (process.env.BV_ES3_CHECK) {
 const ast=require('acorn').parse(code,{ecmaVersion:3});
 if(win98) { let errors=[];function walk(n,depth){if(!n||typeof n!=='object')return;if(n.type==='FunctionExpression')errors.push('function expression @ '+n.start);if(n.type==='FunctionDeclaration'&&depth>0)errors.push('nested function @ '+n.start);const d=depth+((n.type==='FunctionDeclaration'||n.type==='FunctionExpression')?1:0);for(const v of Object.values(n))if(Array.isArray(v))v.forEach(x=>walk(x,d));else if(v&&typeof v==='object')walk(v,d)}walk(ast,0);assert.deepStrictEqual(errors,[],'Win98 script must not have closures'); }
 console.log('PASS: served script parses as ECMAScript 3'+(win98?' with no function expressions or nested functions':''));
}
const elements = {};
let focused = null, selected = null;
function el(id) { return elements[id] = { id, style:{}, focus(){focused=id}, select(){assert.equal(focused,id);selected=id}, appendChild(){}, getBoundingClientRect(){return {left:0,top:0,right:640,bottom:480}} }; }
['bvstage','bvpopbar','bvdownload','bvclipboard','bva','bvb'].forEach(el);
const assignments={};
for (const id of ['bva','bvb']) for(const prop of ['onload','onerror']) {
  let value;const key=id+'.'+prop;assignments[key]=0;
  Object.defineProperty(elements[id],prop,{get(){return value},set(fn){assignments[key]++;value=fn},configurable:true});
}
const document = { title:'Test', documentElement:{clientWidth:640,clientHeight:480}, body:{clientWidth:640,clientHeight:480}, getElementById(id){return elements[id]}, createElement(){return {style:{},contentWindow:{document:{open(){},write(){},close(){}}}}}, execCommand(command){assert.equal(command,"Copy");assert(win98);assert(keyboardEventActive,"copy command must happen inside keydown");assert.equal(focused,"bvclipboard");assert.equal(selected,"bvclipboard");if(throwCopy)throw Error("blocked");if(denyClipboard)return false;clipboardWrites.push(elements.bvclipboard.value);return true} };
if(win311) {
 assert(html.includes('Windows 3.11 IE 5.0 client'),'wrong client selected for Windows 3.11');
 assert(!code.includes('document.getElementById('),'Win3.11 script must not call missing getElementById');
 delete document.getElementById;
 delete document.documentElement;
 if(process.argv.includes('--all-item')) document.all={item(id){return elements[id]}};
 else if(process.argv.includes('--all-callable')) document.all=function(id){return elements[id]};
 else if(process.argv.includes('--all-global')) { /* populated in the window below */ }
 else document.all=elements;
 for(const id of Object.keys(elements)) delete elements[id].getBoundingClientRect;
}
function setupXhr(x) {
  x.open = (method,url,async) => { x.url=url;x.async=async;assert.strictEqual(method,'GET'); };
  x.send = () => {
    if (x.async) xhrs.push(x);
    else {
      syncRequests.push(x.url);
      const response = syncResponses.shift();assert(response,'missing synchronous mock response');
      x.status=response.status === undefined ? 200 : response.status;
      x.responseText=JSON.stringify(response.body || {});x.readyState=4;
    }
  };
}
function ActiveXObject(name) {
  events.push('activex:'+name);
  if (name === 'Msxml2.XMLHTTP') throw Error('not available');
  if (name !== 'Microsoft.XMLHTTP') throw Error('unexpected ActiveX');
  setupXhr(this);
}
const ctx = {document, ActiveXObject, location:{href:'http://example.test:88/'}, history:{}, name:'', clipboardData:{getData(){return ctx.clipboardText},setData(format,text){
  assert.equal(format,'Text');assert(!win98,'Win98 must not use silently broken clipboardData.setData');if(!modern) assert(keyboardEventActive,'IE5-like clipboard write must happen inside keydown');
  if(denyClipboard) return false;clipboardWrites.push(text);return true;
}}, clipboardText:'', alert(message){alerts.push(message)}, setTimeout(fn){
  if(win311) assert.equal(typeof fn,'string','Win16 timer must use a string callback');
  timers.push(typeof fn==='string' ? ()=>vm.runInContext(fn,ctx) : fn);return timers.length;
},clearTimeout(){},setInterval(fn){
  if(win311) assert.equal(typeof fn,'string','Win16 interval must use a string callback');
  ctx.interval=typeof fn==='string' ? ()=>vm.runInContext(fn,ctx) : fn;return 1;
},open(url){opened.push(url);return blockPopup ? null : {}}, Math, Date};
if (modern) ctx.XMLHttpRequest = function() { setupXhr(this); };
if(win311 && process.argv.includes('--all-global')) for(const id of Object.keys(elements)) ctx[id]=elements[id];
ctx.window=ctx;vm.createContext(ctx);
if (!modern) vm.runInContext('encodeURIComponent=undefined; JSON=undefined; Array.prototype.push=undefined; Array.prototype.shift=undefined; String.prototype.charCodeAt=undefined;',ctx);
vm.runInContext(code,ctx,{timeout:2000,filename:'served-browservice-ie5.js'});
assert(elements.bvb.src && elements.bvb.src.includes('/__bv__/frame.jpg?'), 'initial frame not requested');
assert(ctx.name.startsWith('__bv_wid_'));
// Double buffering asks for a second frame after a successful load.
elements.bvb.onload();assert(elements.bva.src && elements.bva.src.includes('poll=1'));
// Simulate hundreds of successful frame loads: neither element's callbacks
// may be replaced, and both images must continue alternating.
for(let i=0;i<300;i++) {
  const back=i%2===0?elements.bva:elements.bvb;
  const front=i%2===0?elements.bvb:elements.bva;
  back.onload();assert.equal(back.style.zIndex,2);assert.equal(front.style.zIndex,1);
}
if(win98) for(const key of Object.keys(assignments)) assert.equal(assignments[key],1,'frame handler reassigned: '+key);
// Failed loads are retried without replacing handlers.
elements.bva.onerror();assert(timers.length);timers.pop()();assert(elements.bva.src.includes('poll=1'));
if(win98) for(const key of Object.keys(assignments)) assert.equal(assignments[key],1,'frame handler reassigned after error: '+key);
function ev(x){return Object.assign({clientX:12,clientY:24,button:1,ctrlKey:false,altKey:false,metaKey:false,shiftKey:false,keyCode:0,detail:1},x||{})}
function complete(response){const x=xhrs.find(x=>!x.done);assert(x,'no outstanding action');x.done=true;x.status=200;x.readyState=4;x.responseText=JSON.stringify(response||{title:'ready'});x.onreadystatechange()}
document.onmousedown(ev());document.onmouseup(ev({button:0}));document.onkeypress(ev({keyCode:233}));
assert.strictEqual(xhrs.length,1,'actions must remain single-flight');
assert(xhrs[0].url.includes('&op=mousedown'));complete();assert(xhrs[1].url.includes('&op=mouseup'));complete();assert(xhrs[2].url.includes('&op=char&c=%C3%A9'));complete();
// Exercises query delimiters, escape()'s different safe characters, BMP and surrogate pairs.
const text="Az09-_.!~*'() @+/%?&= café € 漢字 😀";
ctx.clipboardText=text;document.onkeydown(ev({keyCode:86,ctrlKey:true}));
assert(xhrs[xhrs.length-1].url.includes('&op=text&t='+encodeURIComponent(text)),xhrs[xhrs.length-1].url);complete();
const samples = Array.from({length:128},(_,i)=>String.fromCharCode(i)).join('')+'Ωあ€\u07ff\u0800\uffff😀';
ctx.clipboardText=samples;document.onkeydown(ev({keyCode:86,ctrlKey:true}));assert(xhrs[xhrs.length-1].url.includes('&op=text&t='+encodeURIComponent(samples)));complete();
ctx.clipboardText='bad\ud800';document.onkeydown(ev({keyCode:86,ctrlKey:true}));assert(xhrs[xhrs.length-1].url.includes('bad%EF%BF%BD'));complete();
// An IE5-like copy must write during the key event, never the async callback.
function keydown(properties) {keyboardEventActive=true;try {return document.onkeydown(ev(properties))} finally {keyboardEventActive=false}}
if (!modern || win98) {
  let before=syncRequests.length;
  syncResponses.push({body:{ok:true,clip:'Copied cafe Ω'}});
  keydown({keyCode:67,ctrlKey:true});assert.equal(syncRequests.length,before+1);assert(syncRequests[before].includes('&op=copy'));assert.equal(clipboardWrites.pop(),'Copied cafe Ω');if(win98)assert.equal(focused,'bvstage','stage focus restored after copy');
  // Pending asynchronous actions must not be overtaken by a synchronous copy.
  document.onmousedown(ev());before=syncRequests.length;keydown({keyCode:67,ctrlKey:true});
  assert.equal(syncRequests.length,before);assert(alerts.pop().includes('still processing'));
  complete({ok:true,clip:'do not write from asynchronous callback'});assert.equal(clipboardWrites.length,0);
  // Ctrl+Insert must be recognized on old keyCode-only events.
  syncResponses.push({body:{ok:true,clip:'insert copy'}});keydown({keyCode:45,ctrlKey:true});assert.equal(clipboardWrites.pop(),'insert copy');
  // A cut first copies; if writing fails it must not send a destructive cut.
  denyClipboard=true;before=syncRequests.length;syncResponses.push({body:{ok:true,clip:'keep me'}});keydown({keyCode:88,ctrlKey:true});
  assert.equal(syncRequests.length,before+1);assert(!syncRequests.slice(before).some(u=>u.includes('&op=cut')));assert(alerts.pop().includes('Could not copy'));
  if(win98)assert.equal(focused,'bvstage','stage focus restored after rejected copy');
  if(win98) {
    denyClipboard=false;throwCopy=true;before=syncRequests.length;syncResponses.push({body:{ok:true,clip:'keep safe'}});keydown({keyCode:88,ctrlKey:true});
    assert.equal(syncRequests.length,before+1);assert(!syncRequests.slice(before).some(u=>u.includes('&op=cut')));assert(alerts.pop().includes('Could not copy'));assert.equal(focused,'bvstage');throwCopy=false;
    const saved=ctx.clipboardData;ctx.clipboardData=undefined;syncResponses.push({body:{ok:true,clip:'without clipboardData'}});keydown({keyCode:67,ctrlKey:true});assert.equal(clipboardWrites.pop(),'without clipboardData');ctx.clipboardData=saved;
  }
  denyClipboard=false;before=syncRequests.length;syncResponses.push({body:{ok:true,clip:'cut text'}},{body:{ok:true,clip:'cut text'}});keydown({keyCode:88,ctrlKey:true});
  assert(syncRequests[before].includes('&op=copy'));assert(syncRequests[before+1].includes('&op=cut'));assert.equal(clipboardWrites.pop(),'cut text');
  before=syncRequests.length;syncResponses.push({body:{ok:true,clip:null}});keydown({keyCode:67,ctrlKey:true});assert.equal(syncRequests.length,before+1);assert(alerts.pop().includes('No selected text'));
  syncResponses.push({status:500,body:{}});keydown({keyCode:67,ctrlKey:true});assert(alerts.pop().includes('Could not copy'));
} else {
  const before=xhrs.length;keydown({keyCode:67,ctrlKey:true});assert.equal(xhrs.length,before+1);assert(xhrs[before].url.includes('&op=copy'));complete({ok:true,clip:'modern copy'});assert.equal(clipboardWrites.pop(),'modern copy');assert.equal(syncRequests.length,0);
}
if(win98) {
  // Exercise repeated action callbacks and require the same global function,
  // not a newly constructed closure for each request.
  let handler;
  for(let i=0;i<100;i++) {
    ctx.interval();const x=xhrs[xhrs.length-1];
    assert(x.url.includes('&op=poll'));
    if(!handler) handler=x.onreadystatechange;else assert.strictEqual(x.onreadystatechange,handler);
    complete({ok:true});
  }
}
ctx.interval();assert(xhrs[xhrs.length-1].url.includes('&op=poll'));
if(win98) blockPopup=true;
complete({title:'ready',popups:[{url:'http://popup.test:88/'}]});
if(!win98) {assert(timers.length,'popup attempt should have timeout');timers[timers.length-1]();}
assert.strictEqual(elements.bvpopbar.style.display,'block');
blockPopup=false;elements.bvpopbar.onclick(ev());assert.deepStrictEqual(opened,win98?['http://popup.test:88/','http://popup.test:88/']:['http://popup.test:88/']);assert.strictEqual(elements.bvpopbar.style.display,'none');
if(win311) {
  // Every Win16 deferred callback must work as a global string timer, not
  // just the initial polling interval and frame-retry path.
  document.onmousemove(ev()); assert(timers.length);timers.pop()();
  assert(xhrs[xhrs.length-1].url.includes('&op=move'));complete({ok:true});
  ctx.onmousewheel(ev({deltaY:2}));assert(timers.length);timers.pop()();
  assert(xhrs[xhrs.length-1].url.includes('&op=wheel'));complete({ok:true});
  ctx.onresize();assert(timers.length);timers.pop()();
  assert(xhrs[xhrs.length-1].url.includes('&op=poll'));complete({ok:true});
}
if (modern) assert(!events.length,'modern clients should use native XHR');
else assert(events.includes('activex:Microsoft.XMLHTTP')); 
console.log('PASS: '+(modern?'modern JS':(win311?'Win3.11 IE5 document.all fallback':(win98?'Win98 IE5':'IE5-like missing URI/array/JSON methods')))+'; 300 frames, FIFO mouse/keyboard, XHR transport, UTF-8 clipboard, copy/cut safety, polling and blocked-popup queue');
