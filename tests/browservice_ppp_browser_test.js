// Browser/backend integration; does not emulate the historical JScript engine.
const {chromium}=require('playwright'),assert=require('assert');const win98=process.env.BV_WIN98==='1',small=process.env.BV_SMALL_CHANGE==='1';
(async()=>{
 const browser=await chromium.launch({headless:true,executablePath:process.argv[3],args:['--no-sandbox']});
 try {
  const context=await browser.newContext({viewport:{width:640,height:480},userAgent:win98?'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)'});
  if(!win98) await context.addInitScript(()=>{window.XMLHttpRequest=undefined;window.ActiveXObject=function(){throw Error('no XMLHTTP')};window.encodeURIComponent=undefined;window.JSON=undefined;document.getElementById=undefined});
  const page=await context.newPage(),errors=[],responses=[];let active=0,max=0,patches=0;
  page.on('pageerror',e=>errors.push(String(e)));page.on('dialog',d=>{errors.push('dialog: '+d.message());d.dismiss()});
  page.on('request',r=>{
    if(r.url().includes('/patch-list?') && r.isNavigationRequest() !== !win98)
      errors.push('wrong manifest transport: '+r.resourceType());
    if(r.url().includes('/patch.jpg?')){active++;max=Math.max(max,active);patches++}});
  page.on('requestfinished',r=>{if(r.url().includes('/patch.jpg?'))active--});page.on('requestfailed',r=>{if(r.url().includes('/patch.jpg?'))active--});
  page.on('response',r=>{if(r.url().includes('/patch.jpg?'))responses.push(r.status())});
  await page.goto(process.argv[2],{waitUntil:'domcontentloaded'});
  await page.waitForFunction(()=>{var b=document.querySelector('#bvb');return b.style.visibility==='visible'&&b.naturalWidth>0},null,{timeout:40000});
  if(small) {
    // The initial screenshot can precede the fixture's SVG background.
    // Count that first full paint as startup, before measuring button edits.
    await page.waitForFunction(()=>{
      const img=window.bvPppBaseOverlay || document.querySelector('#bvb');
      const c=document.createElement('canvas').getContext('2d');
      c.drawImage(img,0,0);
      const data=c.getImageData(0,120,128,1).data;
      for(let i=4;i<data.length;i+=4)if(Math.abs(data[i]-data[0])>50)return true;
      return false;
    },null,{timeout:60000});
    await page.evaluate(()=>fetch('/__start_edits'));
  }
  await page.mouse.click(30,30);
  await page.waitForFunction(async()=>{try{return (await (await fetch('/__fixture_hits')).text()).includes('/clicked')}catch(e){return false}},null,{timeout:30000});
  try { await page.waitForFunction((isSmall)=>{var x=isSmall?window.bvPppRegion&&window.bvPppRegion.node:window.bvPppBaseOverlay;return x&&x.style.visibility==='visible'&&x.naturalWidth>0},small,{timeout:40000}); }
  catch(e) { console.error('viewport debug',JSON.stringify(await page.evaluate(()=>({active:window.bvPppActive,fallback:window.bvPppFallback,waiting:window.bvPppAwaiting,inflight:window.bvPppInflight,batch:window.bvPppBatch,items:window.bvPppItems&&window.bvPppItems.length,base:!!window.bvPppBaseOverlay,region:!!window.bvPppRegion,next:window.bvPppNextPoll,loading:window.loading}))),{patches,max,responses,errors});throw e; }
  await page.evaluate(()=>{window.__priorRegion=window.bvPppRegion&&window.bvPppRegion.node;window.__priorFull=window.bvPppBaseOverlay});
  await page.mouse.click(280,170);
  await page.waitForFunction(async()=>{try{return (await (await fetch('/__fixture_hits')).text()).includes('/clicked2')}catch(e){return false}},null,{timeout:30000});
  // A hover/pressed image can arrive before the click result. Wait for the
  // actual green button in the decoded region before checking the screenshot.
  await page.waitForFunction(()=>{
    const r=window.bvPppRegion;
    if(!r || r.node===window.__priorRegion || r.node.style.visibility!=='visible')return false;
    const c=document.createElement('canvas').getContext('2d');
    c.drawImage(r.node,r.x-280,r.y-170);
    const [red,green,blue]=c.getImageData(0,0,1,1).data;
    return green>100 && green>red*2 && green>blue*2;
  },null,{timeout:40000});
  if(!small)assert(await page.evaluate(()=>window.bvPppBaseOverlay===window.__priorFull),'full background layer was lost');
  await page.waitForTimeout(500);
  if(process.env.BV_SCREENSHOT_AFTER)await page.screenshot({path:process.env.BV_SCREENSHOT_AFTER});
  assert(patches>=1,'expected an update image');assert.equal(max,1,'more than one update image loaded concurrently');assert(responses.includes(200),'no successful update image');assert.deepStrictEqual(errors,[]);
  console.log('PASS: real routed-PPP shell + Chromium backend: baseline, remote click, one '+(small?'dynamic region':'full-screen image')+', '+(win98?'Win98 XHR':'Win3.11 no XMLHTTP'));
  await context.close();
 }finally{await browser.close()}
})().catch(e=>{console.error(e);process.exit(1)});
