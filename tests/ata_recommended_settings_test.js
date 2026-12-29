// Exercise the actual embedded ATA guide functions without a browser dependency.
const assert = require('assert');
const fs = require('fs');
const vm = require('vm');
const html = fs.readFileSync('src/web_ui.rs', 'utf8');
assert(html.includes('onclick="showAtaRecommendedSettings()">Recommended settings'));
assert(html.includes('onclick="showAtaRecommendedSettings(${i})">Recommended settings'));
const start = html.indexOf('function renderSipAccounts(');
const end = html.indexOf('\nfunction showAtaProfile(', start);
const escStart = html.indexOf('function esc(s) {');
const escEnd = html.indexOf('\nfunction escAttr(', escStart);
assert(start >= 0 && end > start && escStart >= 0 && escEnd > escStart);
const elements = {};
const document = {getElementById(id) { return elements[id] ||= {style: {}, innerHTML: ''}; }};
const settings = {sip_server: {bind_address: '0.0.0.0:5072', accounts: []}, modem_dsp: {alaw: false}};
const sandbox = {document, window: {location: {hostname: 'ata.example.test', port: '8080'}}, appStatus: {settings}};
vm.createContext(sandbox);
vm.runInContext(html.slice(escStart, escEnd) + '\n' + html.slice(start, end), sandbox);
const body = document.getElementById('ataRecommendedBody');
const box = document.getElementById('ataRecommendedBox');
const generic = document.getElementById('ataGenericProfile');
sandbox.renderSipAccounts([]);
assert.strictEqual(generic.style.display, '');
sandbox.showAtaRecommendedSettings();
assert.strictEqual(box.style.display, '');
assert(body.innerHTML.includes('ata.example.test') && body.innerHTML.includes('5072'));
assert(!body.innerHTML.includes('8080'));
assert(body.innerHTML.includes('Any (e.g. retroweb)') && body.innerHTML.includes('Any, or leave blank'));
assert(body.innerHTML.includes('<td>Preferred Codec</td><td>G.711u'));
assert(body.innerHTML.includes('<td>Second Preferred Codec</td><td>G.711a'));
const expected = {
  'Register': 'Yes', 'Make Call Without Reg': 'No',
  'NAT Mapping Enable / NAT Keep Alive Enable': 'Yes / Yes', 'Use Pref Codec Only': 'Yes',
  'Silence Supp Enable': 'No', 'Echo Canc Enable / Echo Canc Adapt Enable / Echo Supp Enable': 'No / No / No',
  'FAX CED Detect Enable / FAX CNG Detect Enable': 'No / No', 'FAX Passthru Method': 'None',
  'FAX Process NSE': 'No (or select None for fax passthrough)', 'Modem Line': 'Yes',
  'Network Jitter Level': 'High, Very High or Extremely High (depending on distance / network quality)',
  'Jitter Buffer Adjustment (adaptive jitter buffer)': 'No (fixed buffer)',
  'Call Waiting Serv': 'No', 'Dial Plan': '(xx.)',
};
const rows = Object.fromEntries(sandbox.ataRecommendedSettings(null, 'localhost', '0.0.0.0:5060', false));
for (const [label, value] of Object.entries(expected)) assert.strictEqual(rows[label], value);
assert.strictEqual(rows['SIP server port'], '5060');
assert.strictEqual(Object.fromEntries(sandbox.ataRecommendedSettings(null, '[::1]', '[::]:0', false))['SIP server port'], 'Set a fixed SIP listen port first');
settings.sip_server.accounts = [{username: '<test&user>', password: 'should-not-be-shown'}];
settings.modem_dsp.alaw = true;
sandbox.renderSipAccounts(settings.sip_server.accounts);
assert.strictEqual(box.style.display, 'none');
assert.strictEqual(generic.style.display, 'none');
sandbox.showAtaRecommendedSettings();
assert.strictEqual(box.style.display, 'none'); // no generic guide if named accounts exist
sandbox.showAtaRecommendedSettings(0);
assert.strictEqual(box.style.display, '');
assert(body.innerHTML.includes('&lt;test&amp;user&gt;') && !body.innerHTML.includes('<test&user>'));
assert(body.innerHTML.includes('not displayed') && !body.innerHTML.includes('should-not-be-shown'));
assert(body.innerHTML.includes('<td>Preferred Codec</td><td>G.711a'));
assert(body.innerHTML.includes('<td>Second Preferred Codec</td><td>G.711u'));
sandbox.closeAtaRecommendedSettings();
assert.strictEqual(box.style.display, 'none');
assert.strictEqual(body.innerHTML, '');
console.log('PASS: generic and named ATA settings, codec order, SIP host/port, complete checklist, escaped user and no password disclosure');
