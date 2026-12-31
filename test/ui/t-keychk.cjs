const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 900) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1500 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nconst base = H.store_get; H.store_get = () => { const s = base(); s.vaults[0].keys = [{ name: 'laptop', serial: 111, pubkey: 'aa'.repeat(33) }]; s.key_ready = { ['bb'.repeat(33)]: { at: 1750000000, name: 'spare' } }; return s; };
    H.cards_list = () => [
      { reader: 'r1', serial: 111, pubkey: 'aa'.repeat(33), firmware: '5.4.3', form: 3, nfc: true, touch: 'on' },
      { reader: 'r2', serial: 222, pubkey: 'bb'.repeat(33), firmware: '5.7.1', form: 3, nfc: false, touch: 'on' },
      { reader: 'r3', serial: 333, pubkey: 'cc'.repeat(33), firmware: '', form: 3, nfc: false, touch: 'on' }];`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(async () => { store = await invoke('store_get'); cards = await invoke('cards_list'); show('setup'); }); await pg.waitForTimeout(900);
  const panel = (serial) => pg.evaluate((s) => { const e = document.querySelector(`.enrol[data-serial="${s}"] .keychecks`); return e ? e.innerText : null; }, serial);
  const a = await panel(111), bb = await panel(222), c = await panel(333);
  check('an old firmware is flagged with the advisory, and that it can still be added', a && a.includes('5.4.3') && a.includes('known advisory') && a.includes('can still be added'), a);
  check('a key already guarding another vault says which, and what that means', a && a.includes('demo vault') && a.includes('weakens each of them'), a);
  check('a key set up here on current firmware passes all three', bb && bb.includes('No advisory known for firmware 5.7.1') && bb.includes('Set up in this app') && bb.includes('Not a key of any other vault'), bb);
  check('a key that reports no firmware says it cannot be checked, and that it was not set up here', c && c.includes('does not report a firmware version') && c.includes('Not set up in this app'), c);
  check('the checks sit above the button that adds the key', await pg.evaluate(() => { const e = document.querySelector('.enrol[data-serial="222"]'); return e.querySelector('.keychecks').compareDocumentPosition(e.querySelector('.use-btn')) & Node.DOCUMENT_POSITION_FOLLOWING ? true : false; }));
  await pg.locator('#setup-now').screenshot({ path: process.env.S + '/keychk.png' });
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
