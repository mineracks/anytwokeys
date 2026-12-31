const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const pub = await pg.evaluate(() => { const v = JSON.parse(JSON.stringify(store.vaults[0])); v.name = 'Second vault'; v.descriptor += 'x'; v.keys = v.keys.map((k, i) => ({ ...k, name: 'Other key ' + i, pubkey: '03' + String(i).repeat(64).slice(0, 64) })); store.vaults.push(v); vault = store.vaults[0]; show('allkeys'); return v.keys[0].pubkey; });
  await pg.waitForTimeout(400);
  await pg.evaluate((p) => openKeyFromApp(p), pub); await pg.waitForTimeout(500);
  check('the key opens on its own card', !(await pg.evaluate(() => document.querySelector('#key-detail').hidden)) && (await pg.innerText('#key-detail')).includes('Other key 0'));
  await pg.evaluate(() => show('overview')); await pg.waitForTimeout(500);
  check('going on to Overview leaves the vault that was selected selected', (await pg.evaluate(() => vault.name)) === 'demo vault', await pg.evaluate(() => vault.name));
  await pg.evaluate((p) => { show('allkeys'); openKeyFromApp(p); }, pub); await pg.waitForTimeout(400);
  await pg.evaluate(() => show('home')); await pg.waitForTimeout(500);
  check('going into that vault from the key keeps it', (await pg.evaluate(() => vault.name)) === 'Second vault', await pg.evaluate(() => vault.name));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
