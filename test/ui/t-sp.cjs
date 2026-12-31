const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
const WORDS = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';
const SP = 'sp1qqgste7k9hx0qftg6qmwlkqtwuy6cycyavzmzj85c6qdfhjdpdjtdgqjuexzk6murw56suy3e0rd2cgqvycxttddwsvgxe2usfpxumr70xc9pkqwv';
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1300 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);
    window.__sp = null; window.__calls = [];
    const base = H.store_get; H.store_get = () => { const s = base(); s.settings.sp_oracle = 'https://sp.mineracks.com'; s.vaults[0].watch = { key: 'xpub6Cat', kinds: ['wpkh'], said: 'zpub', sp: window.__sp }; return s; };
    H.sp_watch = (a) => { window.__calls.push(['watch', a]); if (!a.words.startsWith('abandon')) throw 'those words are not this wallet\\'s: the BIP 84 account key they give (fingerprint aaaa1111) is not the key this vault watches (fingerprint bbbb2222). Nothing was kept.'; window.__sp = { spend: '02aa', scan_pub: '02bb', from: 800000, scanned: 799999, found: [] }; return H.store_get().vaults[0]; };
    H.sp_address = (a) => { if (window.__addrfail) throw 'key is damaged'; return '${SP}'; };
    H.sp_rescan = (a) => { window.__calls.push(['rescan', a]); window.__sp = { ...window.__sp, from: 790000, scanned: 789999 }; return H.store_get().vaults[0]; };
    H.sp_forget = (a) => { window.__calls.push(['forget', a]); window.__sp = null; return H.store_get().vaults[0]; };
    const vs = H.vault_sync; H.vault_sync = (a) => { window.__calls.push(['sync', a]); if (window.__sp && window.__scanTo) { window.__sp = { ...window.__sp, scanned: window.__scanTo, found: window.__found || [] }; } return vs(a); };
    H.vault_address_kind = () => 'bc1qkind';`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const emit = (p) => pg.evaluate((p) => window.__listeners['sp-scan']({ payload: p }), p);
  await pg.evaluate(async () => { store = await invoke('store_get'); vault = store.vaults[0]; show('vault'); }); await pg.waitForTimeout(700);

  // ---- before it is switched on ----
  let t = await pg.innerText('#vs-sp-card');
  check('a watched wallet offers silent payments, says what the scan key can and cannot do, and names the oracle', !(await pg.evaluate(() => document.querySelector('#vs-sp-card').hidden)) && t.includes('cannot spend one') && t.includes('sp.mineracks.com') && (await pg.evaluate(() => document.querySelector('#vs-sp-on').hidden)), t);
  check('the words are warned about before they are asked for', t.includes('Seed words unlock everything that wallet can spend'));
  check('a day to read from is already filled in', /^\d{4}-\d\d-\d\d$/.test(await pg.inputValue('#vs-sp-made')));
  await pg.click('#vs-sp-watch'); await pg.waitForTimeout(200);
  check('with no words nothing is sent', (await pg.evaluate(() => window.__calls.filter(c => c[0] === 'watch').length)) === 0);
  const fill = (w) => pg.evaluate((w) => { const ins = [...document.querySelectorAll('#vs-sp-off .seed-grid input')]; w.split(' ').forEach((x, i) => { ins[i].value = x; ins[i].dispatchEvent(new Event('input', { bubbles: true })); }); }, w);
  check('twelve boxes for the words', (await pg.locator('#vs-sp-off .seed-grid input').count()) === 12);

  // ---- the wrong words ----
  await fill('zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong'); await pg.click('#vs-sp-watch'); await pg.waitForTimeout(500);
  t = await pg.innerText('#vs-sp-note-off');
  check('words of another wallet are refused in place, saying nothing was kept', t.includes('not this wallet') && t.includes('Nothing was kept') && (await pg.evaluate(() => document.querySelector('#s-vault').classList.contains('on'))), t);
  check('and the words are cleared from the screen either way', (await pg.evaluate(() => [...document.querySelectorAll('#vs-sp-off .seed-grid input')].every(i => !i.value))));

  // ---- the right words ----
  await fill(WORDS); await pg.fill('#vs-sp-made', '2025-03-01'); await pg.click('#vs-sp-watch'); await pg.waitForTimeout(900);
  const call = await pg.evaluate(() => window.__calls.filter(c => c[0] === 'watch').pop()[1]);
  check('the words go once, with the vault and the day', call.words === WORDS && call.from === '2025-03-01' && call.name === 'demo vault', JSON.stringify(call));
  check('it lands on the vault and says the words were cleared', (await pg.evaluate(() => document.querySelector('#s-home').classList.contains('on'))) && (await pg.evaluate(() => document.body.innerText)).includes('the words were cleared'));
  check('no word is left anywhere in the page', !(await pg.evaluate(() => [...document.querySelectorAll('input,textarea')].some(i => /abandon/.test(i.value)))) );

  // ---- reading: progress on the vault, then on the card ----
  await emit({ vault: 'demo vault', at: 800095, from: 800000, to: 800300, found: 0 }); await pg.waitForTimeout(200);
  check('the vault says blocks are being read, and how far', (await pg.innerText('#balance-sub')).includes('reading blocks for silent payments') && (await pg.innerText('#balance-sub')).includes('96 of 301'), await pg.innerText('#balance-sub'));
  await emit({ vault: 'another vault', at: 5, from: 1, to: 9, found: 3 }); await pg.waitForTimeout(100);
  check('another vault\'s read does not write on this one', (await pg.innerText('#balance-sub')).includes('96 of 301'));
  await pg.evaluate(() => show('vault')); await pg.waitForTimeout(600);
  t = await pg.innerText('#vs-sp-on');
  check('the card shows it is on: its address, where it reads from, nothing found yet', t.includes('sp1qqgste7k9') && t.includes('starts at block 800,000') && t.includes('none yet') && t.includes('Reading now: 96 of 301 blocks'), t);

  // ---- a failure stays written ----
  await emit({ vault: 'demo vault', error: 'block 800,250: the oracle answered HTTP 500 for compute-index/800250' }); await pg.waitForTimeout(200);
  t = await pg.innerText('#vs-sp-state');
  check('an oracle error stays on the card in words, says what is kept, raw text folded', t.includes('answered with an error') && t.includes('Everything read so far is kept') && (await pg.evaluate(() => !document.querySelector('#vs-sp-state details').open)), t);
  await emit({ vault: 'demo vault', error: 'the oracle could not be reached (timed out)' }); await pg.waitForTimeout(100);
  check('unreachable is said as unreachable', (await pg.innerText('#vs-sp-state')).includes('could not be reached'));
  await emit({ vault: 'demo vault', error: 'the oracle indexes test, not this vault\'s network' }); await pg.waitForTimeout(100);
  check('the wrong network is said as that', (await pg.innerText('#vs-sp-state')).includes('different network'));

  // ---- read now: it finishes and finds two, one of them change ----
  await pg.evaluate(() => { window.__scanTo = 800300; window.__found = [{ key: 'k1', height: 800120, txid: 'a'.repeat(64), vout: 1, value: 25000, label: null }, { key: 'k2', height: 800200, txid: 'b'.repeat(64), vout: 0, value: 4000, label: 0 }]; });
  await pg.click('#vs-sp-now'); await pg.waitForTimeout(300);
  await emit({ vault: 'demo vault', at: 800300, from: 800000, to: 800300, found: 2 }); await pg.waitForTimeout(600);
  t = await pg.innerText('#vs-sp-on');
  check('"Read the new blocks now" refreshes the vault', (await pg.evaluate(() => window.__calls.some(c => c[0] === 'sync'))));
  check('what was found is listed with amount, block and which is change', t.includes('2 silent payment outputs') && t.includes('25,000 sats') && t.includes('block 800,120') && /4,000 sats · block 800,200 · change/.test(t) && t.includes('blocks 800,000 to 800,300'), t);
  check('and the state says it is read up to date', (await pg.innerText('#vs-sp-state')).includes('Read up to block 800,300'), await pg.innerText('#vs-sp-state'));
  await pg.screenshot({ path: process.env.S + '/sp-card.png', fullPage: true });

  // ---- Receive ----
  await pg.evaluate(() => show('receive')); await pg.waitForTimeout(700);
  t = await pg.innerText('#s-receive');
  check('Receive offers the silent payment address beside the ordinary kind', t.includes('Silent payment') && t.includes('Native segwit'), t.slice(0, 400));
  await pg.locator('#s-receive [data-kind="sp"], #s-receive .opt', { hasText: 'Silent payment' }).first().click(); await pg.waitForTimeout(600);
  check('choosing it shows the sp1 address in full, a code, and what it means', (await pg.innerText('#addr-text')) === SP && (await pg.locator('#addr-qr svg').count()) === 1 && (await pg.innerText('#addr-note')).includes('silent payment address'), await pg.innerText('#addr-text'));
  await pg.screenshot({ path: process.env.S + '/sp-receive.png' });
  await pg.evaluate(() => { window.__addrfail = true; drawAddress(); }); await pg.waitForTimeout(500);
  check('if it cannot be worked out, no address is shown and it says so', (await pg.innerText('#addr-text')) === '' && (await pg.innerText('#addr-note')).includes('could not be worked out') && (await pg.isDisabled('#copy-addr')));
  await pg.evaluate(() => { window.__addrfail = false; }); await pg.click('#recv-retry'); await pg.waitForTimeout(500);
  check('Try again brings it back', (await pg.innerText('#addr-text')) === SP);

  // ---- read again from a day; stop watching ----
  await pg.evaluate(() => show('vault')); await pg.waitForTimeout(600);
  await pg.fill('#vs-sp-from', '2024-11-05'); await pg.click('#vs-sp-rescan'); await pg.waitForTimeout(700);
  check('Read again sends the day, says what was found stays, and starts at once', JSON.stringify(await pg.evaluate(() => window.__calls.filter(c => c[0] === 'rescan').pop()[1])) === JSON.stringify({ name: 'demo vault', from: '2024-11-05' }) && (await pg.evaluate(() => window.__calls.filter(c => c[0] === 'sync').length)) >= 2);
  await pg.click('#vs-sp-forget'); await pg.waitForTimeout(200);
  check('stopping takes a second press', !(await pg.evaluate(() => window.__calls.some(c => c[0] === 'forget'))));
  await pg.locator('#vs-sp-card button', { hasText: 'Yes, stop' }).click(); await pg.waitForTimeout(600);
  check('then the scan key is forgotten and the card offers to start again', (await pg.evaluate(() => window.__calls.some(c => c[0] === 'forget'))) && !(await pg.evaluate(() => document.querySelector('#vs-sp-off').hidden)) && (await pg.evaluate(() => document.querySelector('#vs-sp-on').hidden)));
  await pg.evaluate(() => show('receive')); await pg.waitForTimeout(600);
  check('and Receive no longer offers the silent payment address', !(await pg.innerText('#s-receive')).includes('Silent payment'));

  // ---- a vault that is not a watched wallet has no such card ----
  await pg.evaluate(() => { delete store.vaults[0].watch; vault = store.vaults[0]; show('vault'); }); await pg.waitForTimeout(500);
  check('a vault of keys has no silent payments card', await pg.evaluate(() => document.querySelector('#vs-sp-card').hidden));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
