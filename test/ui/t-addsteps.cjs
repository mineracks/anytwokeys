const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => show('add')); await pg.waitForTimeout(400);
  await pg.locator('#s-add button', { hasText: 'Watch it' }).click(); await pg.waitForTimeout(500);
  check('a way of adding opens with the step line: chosen, now its details', (await pg.evaluate(() => document.querySelector('#s-restore').classList.contains('on'))) && (await pg.evaluate(() => { const l = [...document.querySelectorAll('#steps-add-restore li')]; return l[0].classList.contains('done') && l[1].getAttribute('aria-current') === 'step' && l[0].offsetParent !== null; })));
  check('the breadcrumb reads Any Two Keys, Add a holding, then what is being added', (await pg.innerText('#crumbs')).replace(/\s+/g, ' ') === 'Any Two Keys › Add a holding › Watch a wallet', await pg.innerText('#crumbs'));
  await pg.locator('#s-restore [data-go="add"]').click(); await pg.waitForTimeout(400);
  check('"Choose something else" goes back to the chooser', await pg.evaluate(() => document.querySelector('#s-add').classList.contains('on')));
  await pg.locator('#s-add button', { hasText: 'Start' }).click(); await pg.waitForTimeout(500);
  check('a new vault has the same line', await pg.evaluate(() => document.querySelector('#s-setup').classList.contains('on') && document.querySelector('#steps-add-setup').offsetParent !== null));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
