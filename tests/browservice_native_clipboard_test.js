// Pass the generic :88 HTML shell as argv[2]. Run on a private display:
// these are real browser shortcuts and will overwrite the test clipboard.
const assert = require('assert');
const fs = require('fs');
const { chromium, firefox } = require('playwright');
const html = fs.readFileSync(process.argv[2], 'utf8');
const sample = 'café & Ω + %\nsecond line';

async function run(engine) {
  const browser = await engine.launch();
  try {
    const page = await browser.newPage();
    const errors = [], actions = [];
    page.on('pageerror', e => errors.push(String(e)));
    page.on('dialog', d => { errors.push(d.message()); d.dismiss(); });
    await page.route('**/*', route => {
      const url = new URL(route.request().url());
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: html });
      if (url.pathname.endsWith('/act')) {
        const op = url.searchParams.get('op');
        if (op !== 'poll') actions.push([op, url.searchParams.get('t')]);
        return route.fulfill({ json: { ok: true, clip: op === 'copy' ? sample : null } });
      }
      return route.abort();
    });
    await page.goto('http://example.test:88/', { waitUntil: 'domcontentloaded' });
    async function press(key) {
      await page.keyboard.press(key);
      await page.waitForTimeout(100);
      assert.deepStrictEqual(errors, []);
      assert.equal(await page.evaluate(() => document.activeElement.id), 'bvstage');
    }
    await press('Control+c');
    await press('Control+v');
    assert.deepStrictEqual(actions, [['copy', null], ['text', sample]]);
    actions.length = 0;
    await press('Control+x');
    await press('Control+v');
    assert.deepStrictEqual(actions, [['copy', null], ['cut', null], ['text', sample]]);
    // Approximate earlier Gecko: no clipboard events, no input notification,
    // no event.key, and no JSON parser. The native edit still runs.
    await page.evaluate(() => {
      document.onpaste = null;
      document.getElementById('bvclipboard').oninput = null;
      document.onkeyup = null;
      Object.defineProperty(KeyboardEvent.prototype, 'key', { get() { return undefined; } });
      window.JSON = undefined;
    });
    actions.length = 0;
    await press('Control+Insert');
    await press('Shift+Insert');
    assert.deepStrictEqual(actions, [['copy', null], ['text', sample]]);
    actions.length = 0;
    await page.evaluate(() => document.addEventListener('cut', e => e.preventDefault(), true));
    await press('Control+x');
    assert.deepStrictEqual(actions, [['copy', null]], 'cancelled cut must preserve remote text');
    console.log('PASS:', engine.name(), 'native copy, paste, cut and cancelled cut');
  } finally { await browser.close(); }
}

(async () => { await run(firefox); await run(chromium); })().catch(e => { console.error(e); process.exitCode = 1; });
