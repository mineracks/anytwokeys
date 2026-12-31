const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => show('accounting')); await pg.waitForTimeout(2500);
  check('with no coins read there is no Privacy card', await pg.evaluate(() => document.querySelector('#acc-privacy').hidden));
  await pg.evaluate(() => { prov.at = prov.at || 1; prov.coins = { a: { vault: 'demo vault', status: 'kyc', sats: 60000 }, b: { vault: 'demo vault', status: 'unknown', sats: 20000 }, c: { vault: 'demo vault', status: 'private', sats: 20000 }, d: { vault: 'demo vault', status: 'kyc', sats: 999, spent: true } }; show('accounting'); });
  await pg.waitForTimeout(2000);
  const t = await pg.evaluate(() => document.querySelector('#acc-privacy').hidden ? '(hidden)' : document.querySelector('#acc-privacy').innerText);
  check('held coins are shown as shares by who can link them, spent ones left out', /60\.0%\s+60,000 sats/.test(t) && /20\.0%\s+20,000 sats/.test(t) && !t.includes('999'), t);
  check('what is unclassified is said, with where to fix it', t.includes('20% has not been classified') && t.includes('Coins tab'), t);
  check('the bar has a spoken description', (await pg.getAttribute('#acc-privacy [role="img"]', 'aria-label')).includes('60 percent'));
  await pg.locator('#acc-privacy').screenshot({ path: process.env.S + '/privacy.png' });
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
