const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 700) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1200 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + "\n{ const vs = H.vault_sync; H.vault_sync = (a) => { if (window.__syncFail) throw 'electrum: connection refused'; return vs(a); }; }"); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  // Receive for one kind of vault: the store's first vault, changed as given, read afresh
  const recv = async (js) => { await pg.evaluate(async (js) => { store = await invoke('store_get'); window.__v0 = window.__v0 || JSON.stringify(store.vaults[0], (k, v) => k[0] === '_' ? undefined : v); vault = store.vaults[0] = JSON.parse(window.__v0); window.__rotating = false; eval(js); await sync(); show('receive'); }, js); await pg.waitForTimeout(700);
    return { note: await pg.innerText('#addr-note'), label: await pg.innerText('#addr-label'), mark: await pg.isVisible('#addr-note-ic'), when: await pg.isVisible('#recv-when') ? await pg.innerText('#recv-when') : '' }; };
  let r = await recv('');
  check('a vault with one address says so, with the caution mark', /one address/.test(r.note) && r.mark, r.note);
  check('it is titled as the vault\'s address', /your vault address/i.test(r.label), r.label);
  check('deposits are said to show on Summary, unconfirmed first', /Summary as unconfirmed/.test(r.when) && !/Home/.test(r.when), r.when);
  r = await recv("window.__rotating = true; vault.chain_code = 'ab'.repeat(32)");
  check('a card vault\'s fresh address names its own keys and threshold, not "two cards"', /Fresh address/.test(r.note) && /Any 2 of its 3 keys/.test(r.note) && /chain code/.test(r.note) && !/cards/.test(r.note), r.note);
  check('a fresh address carries no caution mark', !r.mark);
  r = await recv("window.__rotating = true; vault.chain_code = 'ab'.repeat(32); vault.threshold = 3; vault.keys = vault.keys.concat([{ name: 'd', serial: 4, pubkey: vault.keys[0].pubkey }, { name: 'e', serial: 5, pubkey: vault.keys[1].pubkey }])");
  check('a 3 of 5 vault says 3 of 5', /Any 3 of its 5 keys/.test(r.note), r.note);
  r = await recv("window.__rotating = true; vault.chain_code = 'ab'.repeat(32); vault.threshold = 1; vault.keys = vault.keys.slice(0, 1)");
  check('a vault of one key says its one key', /Its one key can still spend/.test(r.note) && /from the key and/.test(r.note), r.note);
  r = await recv("window.__rotating = true; vault.ext = [{}]");
  check('a vault of signing devices speaks of extended keys and the descriptor, not a chain code', /Any 2 of its 3 keys/.test(r.note) && /BIP 32/.test(r.note) && /descriptor/.test(r.note) && !/chain code|recovery line/.test(r.note), r.note);
  r = await recv("window.__rotating = true; vault.ext = [{}]; vault.threshold = 1; vault.keys = vault.keys.slice(0, 1)");
  check('one signing device is spoken of as one', /Its one key/.test(r.note) && /the signing device derives/.test(r.note), r.note);
  r = await recv("window.__rotating = true; vault.watch = { kinds: ['wpkh'] }; vault.keys = []");
  check('a watched wallet is titled as the wallet\'s address', /this wallet.s address/i.test(r.label), r.label);
  check('its note speaks of the wallet that holds the keys, with no mark', /wallet that holds the keys/.test(r.note) && !r.mark, r.note);
  // an address that cannot be read
  await pg.evaluate(async () => { store = await invoke('store_get'); vault = store.vaults[0] = JSON.parse(window.__v0); vault.chain_code = 'ab'.repeat(32); window.__syncFail = true; show('home'); await new Promise(r => setTimeout(r, 300)); for (const k of Object.keys(vault)) if (k[0] === '_') delete vault[k]; show('receive'); }); await pg.waitForTimeout(900);
  check('an address that could not be read is a caution', /not known/.test(await pg.innerText('#addr-note')) && await pg.isVisible('#addr-note-ic'), await pg.innerText('#addr-note'));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
