// Test the actual embedded details renderer without requiring a browser.
const fs=require('fs'), vm=require('vm'), assert=require('assert');
const html=fs.readFileSync('src/web_ui.rs','utf8');
const start=html.indexOf('let statusDetailTimer = null;');
const end=html.indexOf('\nasync function refreshStatus()',start);
assert(start>=0 && end>start);
const elements={
  mailAccountsLabel:{innerHTML:'',textContent:''},
  modemPortList:{children:[],replaceChildren(...x){this.children=x;}},
  cachedDomainsBody:{innerHTML:''},
  ruleDockerSite:{value:'my-site',innerHTML:''},
  cfgDefaultStartpage:{value:'unsaved edit'},
};
let callback, requested=[];
const document={getElementById:id=>elements[id],createElement:()=>({value:''})};
const sandbox={document,console,esc:s=>String(s),escAttr:s=>String(s),setTimeout:fn=>(callback=fn,1),fetch:async u=>{requested.push(u);return {ok:true,json:async()=>({status_details_pending:false,status_details_ready:{cache:true,mail_accounts:true,serial_ports:true,docker_sites:true},cache:{domains:[{domain:'old.example',era:'1998',snapshots:42}]},mail_accounts:[{email:'user@example.test'}],serial_ports:['COM4'],docker_sites:[{id:'my-site',running:true,host_port:1234}]})}}};
vm.createContext(sandbox); vm.runInContext(html.slice(start,end),sandbox);
sandbox.renderStatusDetails({status_details_pending:true,status_details_ready:{cache:false,mail_accounts:false,serial_ports:false,docker_sites:false},cache:{domains:[]}});
assert(elements.cachedDomainsBody.innerHTML.includes('Loading'));
assert(elements.mailAccountsLabel.textContent.includes('Loading'));
assert.strictEqual(elements.cfgDefaultStartpage.value,'unsaved edit');
assert(callback);
(async()=>{await callback();assert.deepStrictEqual(requested,['/_api/status']);assert(elements.cachedDomainsBody.innerHTML.includes('old.example'));assert(elements.mailAccountsLabel.innerHTML.includes('user@example.test'));assert.strictEqual(elements.modemPortList.children[0].value,'COM4');assert(elements.ruleDockerSite.innerHTML.includes('my-site'));assert.strictEqual(elements.ruleDockerSite.value,'my-site');assert.strictEqual(elements.cfgDefaultStartpage.value,'unsaved edit');console.log('PASS: loading indicators and background update preserve unsaved settings');})().catch(e=>{console.error(e);process.exitCode=1});
