const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);
    H.store_backups = () => [{ file: 'store-2026-12-31.enc', day: '2026-12-31', before_removal: false, bytes: 10, vaults: ['demo vault'], missing: [], unreadable: null },
      { file: 'store-2026-12-30-before-removal-1.enc', day: '2026-12-30', before_removal: true, bytes: 10, vaults: ['demo vault', 'Old savings'], missing: ['Old savings'], unreadable: null }];
    H.store_backup_bring = (a) => { window.__bring = a; return H.store_get(); };`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => { paintSetSections.cur = 'profile'; show('settings'); }); await pg.waitForTimeout(800);
  const t = await pg.innerText('#copies-card');
  check('the copies card is in Profile and names what is missing', (await pg.evaluate(() => !document.querySelector('#copies-card').classList.contains('sec-off'))) && t.includes('Not here now: Old savings') && t.includes('taken just before a vault was removed'), t);
  check('a copy with nothing missing is folded away and offers no button', (await pg.locator('#copies-list [data-bk]').count()) === 1 && t.includes('1 copy with nothing missing'), t);
  await pg.click('#copies-list [data-bk]'); await pg.waitForTimeout(200);
  check('bringing back takes a second press', !(await pg.evaluate(() => window.__bring)));
  await pg.locator('#copies-card button', { hasText: 'Yes, bring back' }).click(); await pg.waitForTimeout(500);
  check('it asks for only the missing vaults from that copy', JSON.stringify(await pg.evaluate(() => window.__bring)) === JSON.stringify({ file: 'store-2026-12-30-before-removal-1.enc', names: ['Old savings'] }) && (await pg.innerText('#copies-said')).includes('Brought back: Old savings'));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
