const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a); H.disposal_set = (a) => { window.__d = a; return store(); };`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => show('activity')); await pg.waitForTimeout(1500);
  const out = await pg.evaluate(() => Object.values(txFacts[vault.name].rows).find(r => r.net < 0).txid);
  await pg.evaluate((id) => openTx(id), out); await pg.waitForTimeout(1200);
  const kinds = await pg.evaluate(() => [...document.querySelector('#tx-dl [data-disposal-of]').querySelectorAll('.opt')].map(o => o.dataset.kind).join(','));
  check('the reasons for a payment no longer include Stolen or Lost', kinds === 'sold,spent,gift,self,', kinds);
  check('they sit apart, closed, behind their own line', (await pg.locator('#tx-dl details.adv summary', { hasText: 'report it as stolen or lost' }).count()) === 1 && !(await pg.locator('#tx-dl .opt[data-kind="stolen"]').isVisible()));
  await pg.locator('#tx-dl details.adv summary', { hasText: 'report it as stolen or lost' }).click(); await pg.click('#tx-dl .opt[data-kind="stolen"]'); await pg.waitForTimeout(500);
  check('reporting it is still one press once opened', (await pg.evaluate(() => window.__d && window.__d.kind)) === 'stolen');
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
