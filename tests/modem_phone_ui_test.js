const fs = require('fs'), vm = require('vm'), assert = require('assert');
const source = fs.readFileSync('src/web_ui.rs','utf8');
const script = source.slice(source.indexOf('function updatePhoneType()'),source.indexOf('/* ── SIP Dial-Up Gateway ── */'));
const els = {};
for (const id of ['phoneFormTitle','phoneNumber','phoneLabel','phoneType','phoneTarget','phoneTargetLabel','phoneHelp','phoneRoutesBody','phoneSipWrap','phoneTrunkServer','phoneTrunkUser','phoneTrunkPass','phoneTrunkRealm','phoneModemMode']) els[id] = {style:{},value:'',textContent:'',innerHTML:'',firstChild:{textContent:''}};
els.phoneType.value='telnet';
let routes = [{dial_number:'999',command:'echo hello',route_type:'',label:''}];
const ctx={document:{getElementById:id=>els[id]},appStatus:{settings:{modem_custom_dials:routes}},editingPhone:null,confirm:()=>true,apiHeaders:()=>({}),showToast:msg=>ctx.toast=msg,esc:s=>String(s??'').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;'),fetch:async(_url,opts)=>{routes=JSON.parse(opts.body);return {ok:true,json:async()=>({ok:true})}},refreshStatus:async()=>{ctx.appStatus.settings.modem_custom_dials=routes;ctx.renderPhoneRoutes(routes)}};
vm.createContext(ctx);vm.runInContext(script,ctx);
(async()=>{
 ctx.renderPhoneRoutes(routes);assert(els.phoneRoutesBody.innerHTML.includes('Host program'));
 els.phoneNumber.value='12345';els.phoneLabel.value='<RIP BBS>';els.phoneType.value='telnet';els.phoneTarget.value='example.org:23';await ctx.savePhoneRoute();
 assert.equal(routes.length,2);assert.equal(routes[1].command,'example.org:23');assert(els.phoneRoutesBody.innerHTML.includes('&lt;RIP BBS&gt;'));
 ctx.editPhone(1);assert.equal(els.phoneNumber.value,'12345');els.phoneType.value='console';els.phoneTarget.value='lynx';await ctx.savePhoneRoute();assert.equal(routes[1].route_type,'console');ctx.editPhone(1);assert.equal(els.phoneType.value,'console');els.phoneType.value='program';els.phoneTarget.value='my-app';await ctx.savePhoneRoute();assert.equal(routes[1].route_type,'program');assert.equal(routes[1].command,'my-app');
 for (const builtin of ['4','5']) { els.phoneNumber.value=builtin;els.phoneTarget.value='x';await ctx.savePhoneRoute();assert(ctx.toast.includes('reserved'));assert.equal(routes.length,2); }
 ctx.clearPhoneForm();els.phoneNumber.value='1337';els.phoneLabel.value='DOS PC';els.phoneType.value='serial';ctx.updatePhoneType();assert.equal(els.phoneTargetLabel.firstChild.textContent,'Serial port');assert.equal(els.phoneSipWrap.style.display,'none');els.phoneTarget.value='COM3';await ctx.savePhoneRoute();
 assert.equal(routes[2].route_type,'serial');assert.equal(routes[2].command,'COM3');assert(els.phoneRoutesBody.innerHTML.includes('Serial modem'));ctx.editPhone(2);assert.equal(els.phoneType.value,'serial');assert.equal(els.phoneTarget.value,'COM3');await ctx.deletePhone(2);
 await ctx.deletePhone(1);assert.equal(routes.length,1);console.log('PASS: Phone Numbers UI add/edit/delete, validation, legacy display, safe HTML');
})().catch(e=>{console.error(e);process.exit(1)});
