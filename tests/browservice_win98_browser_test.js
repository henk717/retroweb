// Modern Chromium drives the actual Windows 98 shell with missing IE5-era APIs.
// This is an integration test, not an emulation of the JScript 5.0 engine.
const {chromium} = require('playwright');
const assert = require('assert');
(async () => {
  const browser = await chromium.launch({headless:true, executablePath:process.argv[3], args:['--no-sandbox']});
  try {
    const context=await browser.newContext({viewport:{width:640,height:480},userAgent:'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)'});
    await context.addInitScript(() => {
      const NativeXHR=window.XMLHttpRequest;
      window.ActiveXObject=function(name) { return new NativeXHR(); };
      window.XMLHttpRequest=undefined;
      window.encodeURIComponent=undefined;
      window.JSON=undefined;
      window.__copied='';
      window.clipboardData={getData:function(){return window.__copied},setData:function(){throw Error('Win98 must not use setData')}};
      document.execCommand=function(command){if(command !== 'Copy') return false;var box=document.getElementById('bvclipboard');if(document.activeElement !== box || box.selectionStart !== 0 || box.selectionEnd !== box.value.length) return false;window.__copied=box.value;return true};
    });
    const page=await context.newPage(),errors=[];
    page.on('pageerror',e=>errors.push(String(e)));
    page.on('dialog',d=>{errors.push('dialog: '+d.message());d.dismiss()});
    await page.goto(process.argv[2],{waitUntil:'domcontentloaded'});
    await page.waitForFunction(() => {var a=document.getElementById('bva'),b=document.getElementById('bvb');return (a.style.visibility==='visible'&&a.naturalWidth>0)||(b.style.visibility==='visible'&&b.naturalWidth>0)},null,{timeout:20000});
    await page.waitForTimeout(500);
    await page.mouse.click(30,30);
    await page.waitForTimeout(700);
    const hits=await page.evaluate(async()=>await (await fetch('/__fixture_hits')).text());
    assert(hits.includes('/clicked'),'remote page click did not arrive: '+hits);
    await page.mouse.click(30,120);
    await page.waitForTimeout(700);
    await page.keyboard.press('Control+C');
    await page.waitForTimeout(200);
    assert.equal(await page.evaluate(()=>window.__copied),'RetroWeb copy sample');
    assert.deepStrictEqual(errors,[]);
    console.log('PASS: actual Win98 shell + local Chromium backend, frame display, mouse click, synchronous copy');
    await context.close();
  } finally {await browser.close()}
})().catch(e=>{console.error(e);process.exit(1)});
