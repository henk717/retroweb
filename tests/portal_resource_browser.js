// Invoked by portal_resource_smoke.py against its isolated fixture.
const { chromium } = require('playwright');
(async () => {
 const browser = await chromium.launch({headless:true, executablePath:process.env.CHROME, args:['--no-sandbox']});
 const page = await browser.newPage(); const requests=[];
 page.on('request', r => requests.push(new URL(r.url()).pathname));
 await page.goto(process.env.PORTAL+'/');
 await page.evaluate(() => navigateTo('http://fixture.test/dir/page.html'));
 const frame=page.frameLocator('#retroFrame');
 await frame.locator('#img').waitFor();
 await page.waitForTimeout(1500);
 const state=await frame.locator('#img').evaluate(e=>({ok:e.complete && e.naturalWidth===1, src:e.currentSrc}));
 if (!state.ok || !state.src.includes('/_proxy/http://fixture.test/assets/p.png')) throw new Error(JSON.stringify(state));
 const css=await frame.locator('#styled').evaluate(e=>getComputedStyle(e).backgroundImage);
 if (!css.includes('/_proxy/http://fixture.test/assets/bg.png')) throw new Error(css);
 for (const expected of ['/assets/p.png','/assets/bg.png','/assets/s.js','/assets/more.css','/assets/css.png']) {
   if (!requests.some(x=>x.endsWith('/_proxy/http://fixture.test'+expected))) throw new Error('missing proxied '+expected+'\n'+requests.join('\n'));
   if (requests.includes(expected)) throw new Error('escaped portal '+expected);
 }
 await frame.locator('#link').click();
 await frame.locator('#destination').waitFor();
 if (!page.frame({url:/fixture\.test\/assets\/next/})) throw new Error('bad link navigation');
 await browser.close(); console.log('PASS: real Navigator iframe loads ProtoWeb base, images, CSS imports, CSS images, scripts and links through proxy');
})().catch(e=>{console.error(e);process.exit(1)});
