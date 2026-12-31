const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 900) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1300 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const A = 'aa'.repeat(33), B = 'bb'.repeat(33), C = 'cc'.repeat(33);
  const r = await pg.evaluate(async ([A, B, C]) => { store = await invoke('store_get'); store.vaults[0].keys = [{ name: 'laptop', serial: 1, pubkey: A }, { name: 'keyring', serial: 2, pubkey: B }, { name: 'off-site', serial: 3, pubkey: C }];
    cards = [{ reader: 'r3', serial: 3, pubkey: C, form: 3, nfc: false, secrets: true }];
    lockInfo = { sealed: true, cards: [{ name: 'laptop', pubkey: A, added: 1750000000 }, { name: 'keyring', pubkey: B, added: 1750000000 }], idle_minutes: 5, touch: false, with_screen: true };
    syncInfo = { on: true, cards: [{ name: 'laptop', pubkey: A, added: 1751000000 }], last: 1751000000, host: 'https://sync.example' };
    show('settings'); await new Promise(r => setTimeout(r, 300)); lockInfo.sealed = true; renderLock(); document.querySelector('#sync-card').hidden = false; syncPaint.sig = null; try { syncPaint(); } catch (e) { return { err: String(e) }; }
    const rows = (sel) => [...document.querySelectorAll(sel + ' .slot')].map(s => ({ t: s.innerText.replace(/\s+/g, ' ').trim(), form: s.tagName === 'FORM', cls: s.className }));
    return { lock: rows('#lock-slots'), sync: rows('#sync-slots') }; }, [A, B, C]);
  check('no error painting', !r.err, r.err);
  const L = r.lock || [], S2 = r.sync || [];
  check('Lock lists its keys, and says which also bring the profile to a new device', L.length === 3 && /laptop.*added.*also brings this profile to a new device/.test(L[0].t) && /keyring.*added/.test(L[1].t) && !/also/.test(L[1].t), JSON.stringify(L));
  check('Sync lists its keys, and says which also open this app', /laptop.*added.*also opens this app/.test(S2[0].t), JSON.stringify(S2));
  check('a plugged-in key not yet on a list is offered in the same row, with a PIN box, in both', L[2].form && /off-site/.test(L[2].t) && /Let it open the app/.test(L[2].t) && S2.some(x => x.form && /off-site.*plugged in.*Add this key/.test(x.t)), JSON.stringify([L[2], S2]));
  check('both lists use the one row', L.every(x => /^slot/.test(x.cls)) && S2.every(x => /^slot/.test(x.cls)));
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
