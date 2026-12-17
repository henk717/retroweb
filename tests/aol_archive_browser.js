// Invoked with PORTAL and optional screenshot directory.
const { chromium } = require('playwright');
(async()=>{
 const browser=await chromium.launch({headless:true,executablePath:process.env.CHROME,args:['--no-sandbox']});
 for (const [year,ua] of [['1999','Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)'],['2004','Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)']]) {
  const ctx=await browser.newContext({userAgent:ua,viewport:{width:1024,height:900}}), page=await ctx.newPage(), requests=[];
  page.on('request',r=>requests.push(r.url()));
  await page.goto(process.env.PORTAL+'/');await page.evaluate(()=>navigateTo('http://www.aol.com/'));
  const frame=page.frameLocator('#retroFrame');
  if(year==='1999') await frame.getByText('Daily Essentials').first().waitFor();
  else await frame.locator('img[alt="AOL Members, Sign On"]').waitFor();
  for (const img of await frame.locator('img').all()) {
   const x=await img.evaluate(e=>({src:e.currentSrc,loaded:e.complete&&e.naturalWidth>0}));
   if (!x.loaded) throw new Error(year+' broken image '+JSON.stringify(x));
  }
  if (process.env.AOL_SCREENSHOTS) await page.screenshot({path:process.env.AOL_SCREENSHOTS+'/aol-'+year+'.png',fullPage:true});
  if(year==='2004') {
   const nav=frame.locator('img[usemap="#aolnav"]');
   await nav.click({position:{x:180,y:12}});
   await frame.getByText('Get more from your time online.',{exact:false}).waitFor();
   for(const img of await frame.locator('img').all()) {
    const ok=await img.evaluate(e=>e.complete&&e.naturalWidth>0);if(!ok)throw Error('Broken AOL section image');
   }
   if(process.env.AOL_SCREENSHOTS) await page.screenshot({path:process.env.AOL_SCREENSHOTS+'/aol-what-2004.png'});
   await page.evaluate(()=>navigateTo('http://www.aol.com/'));
   await frame.locator('img[alt="AOL Members, Sign On"]').waitFor();
  }
  await frame.getByText('AOL Mail', {exact:false}).first().click();
  await frame.getByText(year==='1999'?'What is AOL Mail on the Web?':'Welcome to AOL Mail on the Web',{exact:false}).waitFor();
  if(year==='2004') {
   await frame.getByText('Get a Screen Name',{exact:true}).click();
   await frame.locator('input[name=username]').fill('browseraol');
   await frame.locator('input[name=full_name]').fill('Browser Test');
   await frame.locator('input[name=password]').fill('secret123');
   await frame.locator('input[name=password2]').fill('secret123');
   await frame.locator('input[type=submit]').first().click();
   await frame.getByText('Mail Folders',{exact:true}).waitFor();
   await frame.getByText('Old Mail',{exact:true}).click();
   await frame.getByText('No messages in this folder.',{exact:true}).waitFor();
   if(process.env.AOL_SCREENSHOTS) await page.screenshot({path:process.env.AOL_SCREENSHOTS+'/aol-mail-2004.png'});
  }
  if (requests.some(u=>/^https?:\/\/(?!127\.0\.0\.1|localhost)/.test(u))) throw new Error('external browser request: '+requests.join('\n'));
  await ctx.close();
 }
 await browser.close();console.log('PASS: real Navigator iframe, original local graphics, both eras, AOL Mail navigation, no external browser requests');
})().catch(e=>{console.error(e);process.exit(1)});
