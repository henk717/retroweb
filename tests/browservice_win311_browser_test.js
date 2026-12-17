// Integration, not a real IE5 engine: actual frame transport and real browser backend.
const {chromium}=require('playwright');const assert=require('assert');
(async()=>{
 const browser=await chromium.launch({headless:true,executablePath:process.argv[3],args:['--no-sandbox']});
 try {
  const context=await browser.newContext({viewport:{width:640,height:480},userAgent:'Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)'});
  await context.addInitScript(()=>{
   window.XMLHttpRequest=undefined;window.ActiveXObject=function(){throw Error('no ActiveX XMLHTTP')};
   window.encodeURIComponent=undefined;window.JSON=undefined;document.getElementById=undefined;
  });
  const page=await context.newPage(),errors=[];page.on('pageerror',e=>errors.push(String(e)));page.on('dialog',d=>{errors.push('dialog: '+d.message());d.dismiss()});
  let actions=0, seen=[];page.on('request',r=>{seen.push(r.url());if(r.url().includes('/__bv__/act-frame'))actions++});
  await page.goto(process.argv[2],{waitUntil:'domcontentloaded'});
  await page.waitForFunction(()=>{var a=document.querySelector('#bva'),b=document.querySelector('#bvb');return (a.style.visibility==='visible'&&a.naturalWidth>0)||(b.style.visibility==='visible'&&b.naturalWidth>0)},null,{timeout:30000});
  await page.waitForTimeout(500);await page.mouse.click(30,30);
  async function awaitHit(needle){for(let n=0;n<100;n++){let hits=await page.evaluate(async()=>await (await fetch('/__fixture_hits')).text());if(hits.includes(needle))return;await page.waitForTimeout(150)}throw Error('missing backend hit '+needle)}
  await awaitHit('/clicked');
  await page.mouse.click(30,120);await page.keyboard.type('abc');
  await awaitHit('/typed?value=abc');
  assert(actions>0,'action frame was not used: '+seen.join(', '));assert.deepStrictEqual(errors,[]);
  console.log('PASS: actual Win3.11 action-frame shell + local Chromium backend, no XMLHTTP, live image, remote click and typing');
  await context.close();
 } finally {await browser.close()}
})().catch(e=>{console.error(e);process.exit(1)});
