const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 900) : '')); if (!ok) fails++; };
const NOW = Math.floor(Date.now() / 1000), D = 86400;
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1500 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  // four parcels: one held 2 years (cost 50, worth 200), one 340 days (cost 150, worth 200: turns in 25 days),
  // one 30 days (cost 300, worth 200: a loss), and one with no price (left out)
  await pg.addInitScript(mock + `\nconst base = H.store_get; H.store_get = () => { const s = base(); s.settings.fiat = 'AUD'; s.settings.cost_method = window.__m || 'utxo'; return s; };
    const row=(id,time,net,price)=>({txid:id,time,net,fee:null,quote:price?{price,basis:'fixture'}:null,ins:[],outs:[[id+':0',net]]});
    H.vault_activity = () => ({ ccy:'AUD', now:{price:200000,basis:'fixture'}, note:null, transfers:{}, rows: [row('old', ${NOW - 730 * D}, 100000, 50000), row('mid', ${NOW - 340 * D}, 100000, 150000), row('new', ${NOW - 30 * D}, 100000, 300000), row('dark', ${NOW - 20 * D}, 5000, 0)] });`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const load = async (m) => { await pg.evaluate(async (m) => { window.__m = m; store = await invoke('store_get'); vault = store.vaults[0]; for (const k of Object.keys(txFacts)) delete txFacts[k]; vaultLedger.memo = {}; await sumInput(vault.name); show('accounting'); }, m); await pg.waitForTimeout(900); };
  await load('utxo');
  const P = await pg.evaluate(() => { const p = planFacts(scopeOfAll()); return { long: p.long, short: p.short, soon: p.soon.map(s => [s.sats, Math.round(s.gain)]), unknown: p.unknown, losses: Math.round(p.losses), n: p.lots.length }; });
  check('held over twelve months: one parcel, cost 50, worth 200, gain 150', P.long.n === 1 && Math.round(P.long.cost) === 50 && Math.round(P.long.value) === 200 && Math.round(P.long.gain) === 150, JSON.stringify(P));
  check('twelve months or less: two parcels, cost 450, worth 400, loss 50', P.short.n === 2 && Math.round(P.short.cost) === 450 && Math.round(P.short.gain) === -50, JSON.stringify(P.short));
  check('one parcel passes twelve months within 90 days, with its gain today', JSON.stringify(P.soon) === '[[100000,50]]', JSON.stringify(P.soon));
  check('the unpriced parcel is left out and counted as such; the loss is 100', P.unknown === 5000 && P.losses === 100, JSON.stringify(P));
  const t = await pg.innerText('#acc-plan');
  check('the card says nothing here has happened, and is not advice', t.includes('Nothing here has happened') && t.includes('not advice'), t.slice(0, 300));
  check('it shows both holding periods with cost, worth and result', /Over twelve months[\s\S]*100,000 sats[\s\S]*\$50[\s\S]*\$200[\s\S]*gain A?\$150/.test(t) && /Twelve months or less[\s\S]*200,000 sats[\s\S]*loss A?\$50/.test(t), t);
  check('it lists what crosses twelve months soon, with the day count', (await pg.innerText('#plan-soon')).includes('in 25 days') && (await pg.innerText('#plan-soon')).includes('100,000 sats'), await pg.innerText('#plan-soon'));
  check('it says how much is left out, and the unrealised loss', t.includes('5,000 sats more is held with no cost or no price') && (await pg.innerText('#plan-losses')).includes('$100'));
  await pg.locator('#acc-plan').screenshot({ path: process.env.S + '/plan.png' });
  await load('fifo');
  const F = await pg.evaluate(() => { const p = planFacts(scopeOfAll()); return [p.long.n, p.short.n, p.method]; });
  check('first in, first out gives the same parcels from its queue', JSON.stringify(F) === '[1,2,"fifo"]', JSON.stringify(F));
  await load('average');
  const A = await pg.evaluate(() => { const p = planFacts(scopeOfAll()); return [p.long.n, p.short.n, p.undated.n]; });
  check('average cost has no dates, and says so', JSON.stringify(A) === '[0,0,1]' && (await pg.innerText('#acc-plan')).includes('keeps no dates'), JSON.stringify(A));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
