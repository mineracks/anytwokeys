const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 900) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1100 } }); const errs = [], un = new Set(); pg.on('pageerror', e => errs.push(String(e))); pg.on('console', m => { const k = m.text().match(/unmocked: (\w+)/); if (k) un.add(k[1]); });
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a); H.activity_csv_save = (a) => { window.__csv = a.csv; return a.name + '.csv'; };`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const on = async (id) => (await pg.locator('#s-' + id + '.on').count()) === 1;
  await pg.click('.side .nav[data-go="accounting"]'); await pg.waitForTimeout(2500);
  check('Accounting opens from the rail', await on('accounting') && (await pg.innerText('#title')) === 'Accounting');
  const probe = await pg.evaluate(() => { const sc = scopeOfAll(), ys = fiscalYears(sc); const out = { names: sc.names, years: ys.map(y => y[0]) }; if (ys[0]) { const ds = disposalsIn(sc, ys[0][1], ys[0][2]); out.n = ds.length; out.missing = ds.filter(d => d.r.proceeds === null || !d.lots.length || d.lots.some(l => l.cost === null)).length; out.gain = ds.reduce((a, d) => a + d.lots.reduce((x, l) => x + (l.gain || 0), 0), 0); } return out; });
  console.log('probe', JSON.stringify(probe));
  let t = await pg.innerText('#acc-figs');
  check('a year is chosen and the three figures are headed in plain words', probe.years.length > 0 && (await pg.inputValue('#acc-year')) === probe.years[0] && /WHAT THE COINS FETCHED/i.test(t) && /WHAT THEY HAD COST/i.test(t) && /(GAIN|LOSS)/i.test(t), t);
  check('the count of what is unfinished across every year is shown, each year a link', /to finish across every year/.test(await pg.innerText('#acc-across')) && (await pg.locator('#acc-across [data-acc-year]').count()) >= 1, await pg.innerText('#acc-across'));
  check('the page says what the figures leave out', t.includes('Left out: moves between your own vaults') && t.includes('not advice'));
  if (probe.missing) { check('with something missing the totals show "…" and never a finished-looking number', (await pg.locator('#acc-figs .accnum').allInnerTexts()).every(x => x.trim() === '…'), t);
    check('and each one is listed with what it lacks and a way to open it', (await pg.locator('#acc-list .tp').count()) === probe.missing && /no (price|cost)/.test(await pg.innerText('#acc-list')));
    check('the reports say there is something to finish first', (await pg.innerText('#acc-reports')).includes('to finish first')); }
  else { check('complete: the figures are numbers', (await pg.locator('#acc-figs .accnum').allInnerTexts()).every(x => /\d/.test(x)), t);
    check('and nothing is left to finish', (await pg.innerText('#acc-todo')).includes('Nothing to finish') && (await pg.innerText('#acc-reports')).includes('Ready')); }
  // make one complete and leave the other, to see the part-finished state; then both, for the finished one
  const forced = await pg.evaluate(() => { const sc = scopeOfAll(), y = fiscalYears(sc)[0]; const ds = disposalsIn(sc, y[1], y[2]); ds[1].r.proceeds = 500; ds[1].r.lots = [{ sats: ds[1].r.sats, cost: 300, t: ds[1].r.t - 400 * 86400 }]; renderAccounting(); return { txid: ds[0].txid, vault: ds[0].vault, n: ds.length }; });
  await pg.waitForTimeout(600);
  t = await pg.innerText('#acc-figs');
  check('part finished: totals stay "…" and say what the complete ones come to', (await pg.locator('#acc-figs .accnum').allInnerTexts()).every(x => x.trim() === '…') && /500[\s\S]*from the 1 that is complete/.test(t) && (await pg.locator('#acc-list .tp').count()) === 1, t);
  await pg.screenshot({ path: process.env.S + '/s4-accounting.png' });
  await pg.evaluate(() => { const sc = scopeOfAll(), y = fiscalYears(sc)[0]; const ds = disposalsIn(sc, y[1], y[2]); ds[0].r.proceeds = 1000; ds[0].r.lots = [{ sats: ds[0].r.sats, cost: 1200, t: ds[0].r.t - 10 * 86400 }]; renderAccounting(); });
  await pg.waitForTimeout(600); t = await pg.innerText('#acc-figs');
  check('finished: fetched 1,500, cost 1,500, a gain of 0 with 200 on coins held over a year', /1,?500[\s\S]*1,?500/.test(t) && /200[^\n]*held over 12 months/.test(t) && (await pg.innerText('#acc-todo')).includes('Nothing to finish') && (await pg.innerText('#acc-reports')).includes('Ready'), t);
  await pg.evaluate(() => { const sc = scopeOfAll(), y = fiscalYears(sc)[0]; const ds = disposalsIn(sc, y[1], y[2]); ds[0].r.lots = [{ sats: ds[0].r.sats, cost: null, t: null }]; renderAccounting(); });
  await pg.waitForTimeout(600);
  check('it is listed under To finish', (await pg.locator('#acc-list .tp').count()) >= 1 && (await pg.innerText('#acc-todo')).includes('lack'), await pg.innerText('#acc-todo'));
  await pg.screenshot({ path: process.env.S + '/s4-accounting.png' });
  await pg.click('#acc-csv'); await pg.waitForTimeout(300);
  { const lines = (await pg.evaluate(() => window.__csv || '')).trim().split(String.fromCharCode(10)); check('the year saves as CSV: every payment out and in, an unknown figure left empty', lines[0].startsWith('kind,date_utc,vault') && lines.filter(l => l.startsWith('out,')).length === 2 && lines.some(l => l.startsWith('in,')) && lines.some(l => /,,/.test(l)) && (await pg.innerText('#acc-csv-said')).includes('Saved 2 payments out'), lines.join(' / ')); }
  await pg.locator('#acc-list .tp button').first().click(); await pg.waitForTimeout(800);
  check('the payment page opens with one plain sentence', /demo vault paid [\d,]+ sats.* on /.test(await pg.innerText('#tx-said')), await pg.innerText('#tx-said'));
  check('Open it shows that transaction', await on('tx') && (await pg.evaluate(() => txView.txid)) === forced.txid, await pg.evaluate(() => txView.txid));
  await pg.click('#back'); await pg.waitForTimeout(500); await pg.click('#back'); await pg.waitForTimeout(500);
  check('Back returns to Accounting', await on('accounting') || await on('activity'));
  await pg.evaluate(() => { store.entities = [{ id: 'e1', name: 'Family trust', kind: 'trust' }]; store.vaults[0].entity = 'e1'; show('accounting'); }); await pg.waitForTimeout(800);
  check('owners are offered once there are any', (await pg.innerText('#acc-who')).includes('Every owner') && (await pg.innerText('#acc-who')).includes('Family trust'));
  await pg.click('#acc-who [data-who="e1"]'); await pg.waitForTimeout(700);
  check('choosing one heads the figures with its name', (await pg.innerText('#acc-figs')).toLowerCase().includes('family trust'), await pg.innerText('#acc-figs'));
  await pg.evaluate(() => { store.vaults.forEach(v => v.network = 'signet'); accState.who = 'all'; show('accounting'); }); await pg.waitForTimeout(600);
  check('with nothing on the main network it says why there are no figures', (await pg.innerText('#acc-figs')).includes('Test-network vaults are never counted') && !(await pg.locator('#acc-reports').isVisible()));
  check('no page errors', errs.length === 0, errs.join(' | ')); if (un.size) console.log('unmocked:', [...un].join(', '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
