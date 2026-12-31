const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1200 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const on = (id) => pg.evaluate((id) => document.querySelector('#s-' + id).classList.contains('on'), id);
  await pg.evaluate(async () => { store = await invoke('store_get'); vault = store.vaults[0]; show('keys'); }); await pg.waitForTimeout(700);
  await pg.evaluate(() => openKeyCard(vault.keys[1].pubkey)); await pg.waitForTimeout(600);
  check('a key opens as a page of its own, titled with its name', (await on('key')) && !(await on('keys')) && (await pg.innerText('#title')) === 'keyring', await pg.innerText('#title'));
  check('the breadcrumb runs vault, Keys, the key', /demo vault.*Keys.*keyring/s.test(await pg.innerText('#crumbs')), await pg.innerText('#crumbs'));
  check('the Keys tab stays lit, with Keys marked beneath', (await pg.getAttribute('#vt-tabs button:has-text("Keys")', 'aria-current')) === 'page' && (await pg.getAttribute('#vt-sub button:has-text("Keys")', 'aria-current')) === 'page');
  check('the list of keys is not on the page', !(await pg.isVisible('#keys-list')) && (await pg.innerText('#key-detail')).includes('keyring'));
  await pg.evaluate(() => show('activity')); await pg.waitForTimeout(500);
  await pg.evaluate(() => goBack()); await pg.waitForTimeout(600);
  check('going elsewhere and Back returns to the same key', (await on('key')) && (await pg.innerText('#title')) === 'keyring' && (await pg.innerText('#key-detail')).includes('keyring'));
  await pg.click('#key-back'); await pg.waitForTimeout(600);
  check('its own back button returns to the vault\'s keys', (await on('keys')) && (await pg.isVisible('#keys-list')) && (await pg.innerText('#title')) === 'Keys');
  // from Security › Keys, with another vault selected
  await pg.evaluate(() => { store.vaults.push(Object.assign({}, store.vaults[0], { name: 'second', keys: [{ name: 'spare', serial: 9, pubkey: '02' + 'ab'.repeat(32) }], threshold: 1 })); vault = store.vaults[0]; show('allkeys'); }); await pg.waitForTimeout(600);
  await pg.evaluate(() => openKeyFromApp('02' + 'ab'.repeat(32))); await pg.waitForTimeout(600);
  check('a key opened from Security is its own page under Security › Keys', (await on('key')) && (await pg.innerText('#title')) === 'spare' && /Security.*Keys.*spare/s.test(await pg.innerText('#crumbs')), await pg.innerText('#crumbs'));
  await pg.click('#key-back'); await pg.waitForTimeout(600);
  check('back from it returns to every key, with the vault that was selected put back', (await on('allkeys')) && (await pg.evaluate(() => vault.name)) === 'demo vault', await pg.evaluate(() => vault.name));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
