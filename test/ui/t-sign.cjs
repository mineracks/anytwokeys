const { chromium } = require('playwright'); const fs = require('fs'); const path = require('path');
const root = require('path').resolve(__dirname, '../..');
const py = fs.readFileSync(root + '/test/ui-sign.py', 'utf8');
const K = JSON.parse(py.match(/^K = (\[.*\])$/m)[1]);
const names = ['laptop', 'keyring', 'off-site'];
const vault = { name: 'family vault', network: 'signet', threshold: 2, keys: names.map((n, i) => ({ name: n, serial: i + 1, pubkey: K[i] })), descriptor: 'wsh(…)', address: 'tb1qexample', created: 0, chain_code: null, labels: {}, seal: { shares: [], sealed: [] } };
const vals = { vault: JSON.stringify(vault), keys: JSON.stringify(K), parts: '[]', single: '""' };
const mock = py.match(/MOCK = """([\s\S]*?)"""/)[1].replace(/%\((\w+)\)s/g, (_, k) => vals[k]) + `
H.spend_broadcast = () => { if (window.__bfail) throw 'the server refused it: min relay fee not met'; __state.psbt = false; return { txid: 'f'.repeat(64), link: '' }; };
H.spend_preview = (a) => ({ choice: { chosen: ['aa:0'], send: a.amount, spending: 9000, fee: Math.round(190 * a.rate / 2), vsize: 95, change: 9000 - a.amount - 190, leaving: a.amount + 190 }, to_ours: null });
H.spend_build = (a) => { __state.psbt = true; __state.signed = [0,0,0]; window.__builds = (window.__builds || 0) + 1; return { txid: 'bcd3fb3d', psbt: 'x' }; };
H.disposal_set = () => store();
`;
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + d : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1000 } }); const errs = [], un = [];
  pg.on('pageerror', e => errs.push(String(e))); pg.on('console', m => { if (/unmocked/.test(m.text())) un.push(m.text().slice(0, 80)); });
  await pg.addInitScript(mock); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(700);
  const card = i => ({ reader: 'Yubico YubiKey ' + i, serial: i + 1, version: 'OpenPGP 3.4', pubkey: K[i], touch: 'FIXED', form: 3 });
  await pg.evaluate(c => { __state.cards = c; show('sign'); }, [card(1)]); await pg.waitForTimeout(2500);
  const full = 'tb1qrecipient0000000000000000000000000000000000000000000dest';
  let t = await pg.innerText('#sign-summary');
  check('sign summary shows the address in full', t.includes(full) && t.includes('5,000 sats') && t.includes('4,810 back to this vault') && t.includes('fee 190'), t);
  // cancel: first press asks, second discards
  await pg.click('#sign-cancel'); await pg.waitForTimeout(200);
  check('cancel asks first', (await pg.evaluate(() => sessionStorage.getItem('discards'))) === null && (await pg.innerText('#sign-cancel')).includes('Yes, cancel'), await pg.innerText('#sign-cancel'));
  check('and says what is lost', (await pg.innerText('.asknote')).includes('signatures on it are lost'));
  await pg.click('.asknote button'); await pg.waitForTimeout(200);
  check('Keep it disarms', (await pg.innerText('#sign-cancel')) === 'Cancel this spend' && (await pg.evaluate(() => __state.psbt)) === true);
  // ready
  await pg.evaluate(() => { __state.signed = [2, 2, 0]; }); await pg.waitForTimeout(2600);
  t = await pg.innerText('#broadcast-card');
  check('beside Send it: amount, full address, fee, cannot be taken back', t.includes(full) && t.includes('5,000 sats') && t.includes('fee 190') && t.includes('cannot be taken back'), t);
  await pg.evaluate(() => { window.__bfail = true; }); await pg.click('#broadcast-btn'); await pg.waitForTimeout(400);
  t = await pg.innerText('#broadcast-card');
  check('a failed send is written on the card', t.includes('Not sent: the network refused it.') && t.includes('signed payment is kept') && t.includes('What the server said'), t);
  await pg.waitForTimeout(4500);
  check('and stays there across polls, button usable', (await pg.innerText('#broadcast-card')).includes('Not sent: the network refused it.') && !(await pg.isDisabled('#broadcast-btn')));
  await pg.evaluate(() => { window.__bfail = false; }); await pg.click('#broadcast-btn'); await pg.waitForTimeout(500);
  t = await pg.innerText('#nospend');
  check('a sent spend says Sent with its id and what went', t.includes('Sent') && t.includes('f'.repeat(64)) && t.includes(full) && t.includes('Back to the vault'), t);
  await pg.waitForTimeout(5000);
  check('and is still there 5 s later, on the Sign screen', (await pg.locator('#s-sign.on').count()) === 1 && (await pg.innerText('#nospend')).includes('f'.repeat(64)));
  await pg.click('#nospend .row button'); await pg.waitForTimeout(400);
  check('the button goes to the vault', (await pg.locator('#s-home.on').count()) === 1);
  await pg.evaluate(() => show('sign')); await pg.waitForTimeout(500);
  t = await pg.innerText('#nospend');
  check('coming back, it is the ordinary no-spend card', t.includes('No spend in progress') && t.includes('Go to Send') && !t.includes('ffff'), t);
  // ---- Send: the review is tied to what was built ----
  await pg.evaluate(() => { vault._coins = [{ txid: 'aa', vout: 0, value: 9000, height: 1, index: 0 }]; show('send'); }); await pg.waitForTimeout(600);
  await pg.fill('#send-to', full); await pg.fill('#send-amount', '5000'); await pg.waitForTimeout(700);
  t = await pg.innerText('#review');
  check('review before build', t.includes('Nothing is built yet') && !t.includes('Stolen') && !t.includes('Lost') && t.includes('Sold or converted'), t.slice(-300));
  await pg.click('#build-btn'); await pg.waitForTimeout(600);
  check('built: button goes on to sign', (await pg.innerText('#build-btn')) === 'Sign with keys' && (await pg.innerText('#review')).includes('Next: sign with'));
  await pg.evaluate(() => { show('home'); show('send'); }); await pg.waitForTimeout(700);
  check('leaving and coming back keeps it built', (await pg.innerText('#build-btn')) === 'Sign with keys');
  await pg.evaluate(() => { coinPick.add('aa:0'); sendPreview(); }); await pg.waitForTimeout(700);
  t = await pg.innerText('#review');
  check('a change that reaches a built form anyway (coins picked elsewhere): the button builds again, the review says so, the form opens', (await pg.innerText('#build-btn')) === 'Review this payment' && t.includes('form has changed') && t.includes('chosen by you') && !t.includes('Next: sign with') && !(await pg.isDisabled('#send-to')), t.slice(-400));
  await pg.click('#build-btn'); await pg.waitForTimeout(600);
  check('building again works', (await pg.evaluate(() => window.__builds)) === 2 && (await pg.innerText('#build-btn')) === 'Sign with keys' && !(await pg.innerText('#review')).includes('form has changed'));
  await pg.click('#build-btn'); await pg.waitForTimeout(400);
  check('Sign with keys opens Sign', (await pg.locator('#s-sign.on').count()) === 1);
  { const v = await pg.locator('#sign-check').isVisible(), tx = v ? await pg.innerText('#sign-check') : '', pin = await pg.locator('#pin-field').isVisible(), dev = await pg.locator('#dev-sign-row').isVisible(); console.log('probe', JSON.stringify([v, pin, dev, tx.slice(0,40)])); check('the Sign screen says what to check against, by kind of key', pin ? tx.includes('no screen') : dev ? tx.includes('has a screen') : !v, JSON.stringify([v, pin, dev, tx])); }
  check('no page errors', errs.length === 0, errs.join(' | ')); if (un.length) console.log('unmocked:', [...new Set(un)].join(', '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
