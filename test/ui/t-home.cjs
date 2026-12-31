const { chromium } = require('playwright'); const fs = require('fs');
const root = require('path').resolve(__dirname, '../..');
const py = fs.readFileSync(root + '/test/ui-home.py', 'utf8');
const K = JSON.parse(py.match(/^K = (\[.*\])$/m)[1]);
const T = ['758adfd2a98e' + '0'.repeat(52), 'bcd3fb3da2e6' + '1'.repeat(52), '7dbcc8c5894e' + '2'.repeat(52), 'aaaa11112222' + '3'.repeat(52)];
const vault = { name: 'demo vault', network: 'mainnet', threshold: 2, keys: ['laptop', 'keyring', 'off-site'].map((n, i) => ({ name: n, serial: i + 1, pubkey: K[i] })), descriptor: 'wsh(…)', address: 'bc1qexample', created: 0, chain_code: null, labels: {}, seal: { shares: [], sealed: [] } };
const vals = { vault: JSON.stringify(vault), fiat: '""', os: '{"region":"AU","currency":"AUD"}', t0: T[0], t1: T[1], t2: T[2], t3: T[3] };
const mock = py.match(/MOCK = """([\s\S]*?)"""/)[1].replace(/%\((\w+)\)s/g, (_, k) => vals[k]) + `
{ const va = H.vault_addresses; H.vault_addresses = (a) => { if (window.__addrFail) throw 'electrum: connection refused'; return va(a); }; }
`;
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 400) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1000 } }); const errs = [];
  pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const on = async (id) => (await pg.locator('#s-' + id + '.on').count()) === 1;
  check('starts on a vault', await on('home') || await on('overview'));
  await pg.evaluate(() => { vault = store.vaults[0]; show('home'); }); await pg.waitForTimeout(800);
  // drill nudge target
  check('the drill reminder points at Backup, where the drill is', (await pg.getAttribute('#drill-nudge-go', 'data-go')) === 'backup');
  if (await pg.locator('#drill-nudge').isVisible()) { await pg.click('#drill-nudge-go'); await pg.waitForTimeout(400); check('pressing it opens Backup with the drill button', await on('backup') && await pg.locator('#vs-drill').isVisible()); }
  // switches
  await pg.evaluate(() => show('settings')); await pg.waitForTimeout(500);
  for (const id of ['coins-switch', 'records-switch', 'offline-switch', 'own-servers']) {
    const a = await pg.evaluate((id) => { const t = document.getElementById(id); return [t.getAttribute('role'), t.tabIndex, t.getAttribute('aria-checked'), t.classList.contains('on'), t.getAttribute('aria-label')]; }, id);
    check(id + ' is a labelled switch whose state matches', a[0] === 'switch' && a[1] === 0 && a[2] === String(a[3]) && !!a[4], JSON.stringify(a));
  }
  const before = await pg.evaluate(() => document.getElementById('coins-switch').classList.contains('on'));
  await pg.click('#set-secs [data-sec="show"]'); await pg.waitForTimeout(150);
  await pg.focus('#coins-switch'); await pg.keyboard.press('Space'); await pg.waitForTimeout(200);
  const after = await pg.evaluate(() => [document.getElementById('coins-switch').classList.contains('on'), document.getElementById('coins-switch').getAttribute('aria-checked')]);
  check('Space flips the Coins switch and what it says of itself', after[0] === !before && after[1] === String(after[0]), JSON.stringify(after));
  check('the settings screen stays up', await on('settings'));
  // coins tab off: a link to coins still opens
  await pg.evaluate(() => { try { localStorage.setItem('a2k-coins-tab', 'off'); } catch {} window.__rotating = true; vault._rotating = true; show('coins'); }); await pg.waitForTimeout(700);
  check('with the Coins tab off, the Coins screen still opens when linked to', await on('coins') && !(await pg.locator('#nav-coins').isVisible()));
  await pg.evaluate(() => { try { localStorage.setItem('a2k-coins-tab', 'on'); } catch {} });
  // addresses: loading, error, retry
  await pg.evaluate(() => { vault._rotating = undefined; window.__hold = 'demo vault'; show('addresses'); }); await pg.waitForTimeout(300);
  check('Addresses says it is reading rather than sit blank', (await pg.innerText('#addr-state')).includes('Reading') && !(await pg.locator('#addr-fixed').isVisible()), await pg.innerText('#s-addresses'));
  await pg.evaluate(() => { window.__hold = null; window.__release && window.__release(); }); await pg.waitForTimeout(900);
  check('then lists them', await pg.locator('#addr-card').isVisible() && !(await pg.locator('#addr-state').isVisible()), await pg.innerText('#s-addresses'));
  await pg.evaluate(() => { window.__addrFail = true; show('addresses'); }); await pg.waitForTimeout(500);
  check('a failure is said, with a way to try again', (await pg.innerText('#addr-state')).includes('could not be read') && (await pg.innerText('#addr-state')).includes('connection refused') && await pg.locator('#addr-retry').isVisible(), await pg.innerText('#s-addresses'));
  await pg.evaluate(() => { window.__addrFail = false; }); await pg.click('#addr-retry'); await pg.waitForTimeout(600);
  check('Try again lists them', await pg.locator('#addr-card').isVisible() && !(await pg.locator('#addr-state').isVisible()));
  // show it on receive keeps the chosen address
  await pg.locator('#addr-recv tbody tr').nth(0).click(); await pg.waitForTimeout(500);
  const chosen = await pg.evaluate(() => (document.querySelector('#addr-detail .mono') || {}).textContent);
  await pg.click('#addr-show'); await pg.waitForTimeout(900);
  check('Show it on Receive shows that address', await on('receive') && (await pg.innerText('#s-receive')).includes(chosen), chosen + ' / ' + (await pg.innerText('#s-receive')).slice(0, 300));
  // activity failure said on Activity; stepping follows the filtered list
  await pg.evaluate(() => { show('activity'); }); await pg.waitForTimeout(600);
  const total = await pg.evaluate(() => (txList[vault.name] || []).length);
  await pg.fill('#act-find', '758adfd2'); await pg.waitForTimeout(400);
  const hits = await pg.locator('#act-all tr').count();
  await pg.locator('#act-all tr td').first().click(); await pg.waitForTimeout(600);
  check('a transaction opened from a filtered Activity counts within that list', await on('tx') && (await pg.innerText('#tx-pos')) === '1 of 1' && total > 1 && hits === 1, (await pg.innerText('#tx-pos')) + ' total ' + total + ' hits ' + hits);
  await pg.evaluate(() => { show('home'); }); await pg.waitForTimeout(300); await pg.locator('#activity tr').first().click(); await pg.waitForTimeout(600);
  check('opened from Home it walks every transaction', (await pg.innerText('#tx-pos')).endsWith('of ' + total), await pg.innerText('#tx-pos'));
  await pg.evaluate(() => { document.querySelector('#act-find').value = ''; __state.fail = true; show('activity'); sync(); }); await pg.waitForTimeout(900);
  check('a fetch failure is said on Activity itself', (await pg.innerText('#act-foot')).includes('connection refused'), await pg.innerText('#act-foot'));
  await pg.evaluate(() => { __state.fail = false; sync(); }); await pg.waitForTimeout(900);
  check('and goes once it works again', !(await pg.innerText('#act-foot')).includes('connection refused'), await pg.innerText('#act-foot'));
  // proof gate
  await pg.evaluate(() => { show('places'); }); await pg.waitForTimeout(500);
  const g = await pg.innerText('#places-gate');
  check('the proof gate offers a way in or says what to do', /Show it|Plug in one of your keys/.test(g), g);
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
