const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1300 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nwindow.__rows = [];
    const base = H.store_get; H.store_get = () => { const s = base(); s.settings.fiat = 'AUD'; return s; };
    const row=(id,time,net,price,ins,outs)=>({txid:id,time,net,fee:null,quote:{price,basis:'fixture'},ins:ins||[],outs:outs||[]});
    H.vault_activity = () => ({ ccy:'AUD', now:{price:200000,basis:'fixture'}, note:null, transfers:{}, rows: window.__rows.map(r => row(...r)) });`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(async () => { store = await invoke('store_get'); vault = store.vaults[0]; show('vault'); }); await pg.waitForTimeout(600);
  check('with nothing gone out it says every method agrees so far', (await pg.innerText('#vs-method-preview')).includes('Nothing has left this vault yet'), await pg.innerText('#vs-method-preview'));
  // two buys (0.001 BTC at 50,000 and at 150,000), then half sold at 200,000
  await pg.evaluate(async () => { window.__rows = [['buy1', 1700000000, 100000, 50000], ['buy2', 1710000000, 100000, 150000], ['sell', 1720000000, -100000, 200000]];
    delete txFacts[vault.name]; await sumInput(vault.name); vaultLedger.memo = {}; renderVaultSettings(); }); await pg.waitForTimeout(500);
  const t = await pg.innerText('#vs-method-preview');
  const fig = await pg.evaluate(() => Object.fromEntries(['utxo', 'fifo', 'average'].map(m => { let g = 0; const seen = new Set(); for (const r of Object.values(vaultLedger(vault.name, m).realised)) { if (r.moved || seen.has(r)) continue; seen.add(r); g += r.gain || 0; } return [m, Math.round(g)]; })));
  check('first in first out sells the cheap coins: gain 150; average: gain 100', fig.fifo === 150 && fig.average === 100, JSON.stringify(fig));
  check('the card lists all three methods with their figures and marks the one in use', t.includes('First in, first out') && t.includes('Average cost') && t.includes('The coins actually spent') && /in use/.test(t) && t.includes('$150') && t.includes('$100') && t.includes('1 disposal'), t);
  check('it says it is a comparison and not advice', t.includes('not advice'));
  check('comparing does not change what the app reports from', await pg.evaluate(() => vaultLedger(vault.name).method === methodFor(vault)));
  await pg.locator('#vs-method-preview').screenshot({ path: process.env.S + '/method.png' });
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
