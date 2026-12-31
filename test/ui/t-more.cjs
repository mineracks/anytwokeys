const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 500) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1000 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_forget = (a) => { (window.__forgot = window.__forgot || []).push(a.name); return store(); }; H.transfer_unanswer = (a) => { window.__un = a.key; const s = store(); return s; };`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => { vault = store.vaults[0]; show('home'); }); await pg.waitForTimeout(600);
  // typed confirmation
  await pg.evaluate(() => { const r = document.createElement('div'); r.className = 'row'; r.innerHTML = '<button class="btn" id="t-typed">Delete everything</button>'; document.querySelector('#s-home').prepend(r); askTyped(document.querySelector('#t-typed'), 'Everything goes.', 'delete', 'Delete this profile', async () => { window.__did = (window.__did || 0) + 1; }); });
  await pg.click('#t-typed'); await pg.waitForTimeout(200);
  check('the typed confirmation opens with its button off', await pg.isDisabled('.asknote [data-yes]'), 'not disabled'); check('and names the word', /Type\s+delete/.test(await pg.innerText('.asknote')), await pg.innerText('.asknote'));
  await pg.fill('.asknote input', 'delet'); check('a wrong word keeps it off', await pg.isDisabled('.asknote [data-yes]'));
  await pg.keyboard.press('Enter'); await pg.waitForTimeout(100); check('Enter does nothing until the word is right', !(await pg.evaluate(() => window.__did)));
  await pg.fill('.asknote input', 'DELETE'); check('the right word, any case, turns it on', !(await pg.isDisabled('.asknote [data-yes]')));
  await pg.click('.asknote [data-keep]'); await pg.waitForTimeout(100); check('Keep it closes without acting', (await pg.locator('.asknote').count()) === 0 && !(await pg.evaluate(() => window.__did)));
  await pg.click('#t-typed'); await pg.fill('.asknote input', 'delete'); await pg.click('.asknote [data-yes]'); await pg.waitForTimeout(200);
  check('typed and pressed, it acts once', (await pg.evaluate(() => window.__did)) === 1 && (await pg.locator('.asknote').count()) === 0);
  // import said
  await pg.evaluate(() => { importSaid(['demo vault'], 'Watching demo vault at sp1example. Check the address.'); show('home'); }); await pg.waitForTimeout(300);
  check('an import is said on its Home', await pg.locator('#import-said').isVisible() && (await pg.innerText('#import-said')).includes('sp1example'));
  await pg.evaluate(() => { show('settings'); show('home'); }); await pg.waitForTimeout(300);
  check('and stays until answered', await pg.locator('#import-said').isVisible());
  await pg.click('#import-forget'); await pg.waitForTimeout(200);
  check('forgetting asks first', !(await pg.evaluate(() => window.__forgot)) && (await pg.innerText('#import-forget')).includes('Yes, forget it'));
  await pg.click('.asknote button'); await pg.waitForTimeout(100); await pg.click('#import-keep'); await pg.waitForTimeout(200);
  check('Keep it puts the card away', !(await pg.locator('#import-said').isVisible()));
  // answered transfers
  await pg.evaluate(() => { store.transfer_answers = { k1: { yes: true, pair: { from: 'demo vault', to: 'other', from_id: 'a'.repeat(64), to_id: 'b'.repeat(64), out: 60000, incoming: 59000, at: 1789640000, arrived: 1789640100 } } }; show('activity'); }); await pg.waitForTimeout(600);
  const t = await pg.innerText('#transfer-proposals');
  check('answered transfers are listed', t.includes('Answered: 1'), t);
  await pg.click('#transfer-answered summary'); await pg.waitForTimeout(200);
  check('with what was said', (await pg.innerText('#transfer-answered')).includes('yes, a move between my own wallets') && (await pg.innerText('#transfer-answered')).includes('60,000'));
  await pg.click('[data-transfer-unanswer]'); await pg.waitForTimeout(500);
  check('Ask again takes the answer back', (await pg.evaluate(() => window.__un)) === 'k1');
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
