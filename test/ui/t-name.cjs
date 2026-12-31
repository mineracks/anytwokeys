const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 600) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1300 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const r = await pg.evaluate(async () => { store = await invoke('store_get'); const have = store.vaults[0].name; const i = document.createElement('input');
    const out = {}; i.value = ''; out.blank = freeName(i, 'Muun'); i.value = '  Savings '; out.typed = freeName(i, 'Muun'); i.value = have.toUpperCase(); out.taken = freeName(i, 'x');
    store.vaults.push({ ...store.vaults[0], name: have + ' 2' }); i.value = have; out.taken2 = freeName(i, 'x'); out.have = have; out.toast = document.body.innerText.includes('There is already a holding called'); return out; });
  check('a blank name takes the usual one for its kind', r.blank === 'Muun');
  check('a typed name is kept, trimmed', r.typed === 'Savings');
  check('a taken name (whatever its capitals) gets the next free number', r.taken === r.have.toUpperCase() + ' 2' && r.taken2 === r.have + ' 3', JSON.stringify(r));
  check('and the person is told', r.toast);
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
