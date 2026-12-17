// Exercise the actual embedded control-panel loader without a browser dependency.
const fs = require('fs');
const vm = require('vm');
const assert = require('assert');
const html = fs.readFileSync('src/web_ui.rs', 'utf8');
assert(html.includes('MSN, AIM &amp; E-mail Chatbots'));
assert(html.includes('alice@aol.com') && html.includes('helperMSN'));
assert(html.includes('Run <code>aim-names</code>'));
assert(html.includes('Admin password/token:'));
assert(html.includes('This field does not set or change the configured token.'));
assert(html.includes('onclick="loadBots()">Show chatbots'));
const start = html.indexOf('let botLoadRequest = 0;');
const end = html.indexOf('\nasync function uploadBotCard', start);
assert(start >= 0 && end > start);
const elements = {adminTokenInput: {value: ''}};
function element() { return {children: [], textContent:'', replaceChildren(){this.children=[];this.textContent='';}, append(...v){this.children.push(...v)}}; }
elements.botList = element();
let answer;
const document = {getElementById(id) {return elements[id]}, createElement(){return element()}};
const sandbox = {document, apiHeaders: () => elements.adminTokenInput.value.trim() ? {'X-Admin-Token': elements.adminTokenInput.value.trim()} : {}, fetch: async () => answer, Array, console};
vm.createContext(sandbox);
vm.runInContext(html.slice(start, end), sandbox);
function response(status, data) {return {status, ok:status>=200 && status<300, json:async()=>data};}
(async () => {
  answer=response(401, {}); await sandbox.loadBots();
  assert(elements.botList.textContent.includes('hidden until authorized'));
  assert(!elements.botList.textContent.includes('No chatbots configured'));
  elements.adminTokenInput.value='incorrect'; await sandbox.loadBots();
  assert(elements.botList.textContent.includes('incorrect'));
  elements.adminTokenInput.value='correct'; answer=response(200, {ok:true,bots:[]}); await sandbox.loadBots();
  assert.strictEqual(elements.botList.textContent, 'No chatbots configured.');
  answer=response(200, {ok:true,bots:[{email:'bot@hotmail.com', url:'http://localhost:5001',model:'',character_name:'Ada',has_avatar:false}]});
  await sandbox.loadBots(); assert.strictEqual(elements.botList.children.length, 1);
  assert(elements.botList.children[0].children[0].textContent.includes('bot@hotmail.com'));
  answer=response(500, {ok:false,error:'server failed'}); await sandbox.loadBots(); assert.strictEqual(elements.botList.textContent,'server failed');
  let resolveOld; const old=new Promise(r=>resolveOld=r); sandbox.fetch=()=>old; const pending=sandbox.loadBots();
  sandbox.fetch=async()=>response(200,{ok:true,bots:[]}); await sandbox.loadBots(); resolveOld(response(401,{})); await pending;
  assert.strictEqual(elements.botList.textContent,'No chatbots configured.');
  console.log('PASS: missing/wrong token, authorized list, empty list, error, and stale-response protection');
})().catch(e => {console.error(e);process.exitCode=1});
