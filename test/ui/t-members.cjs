const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
let fails = 0; const check = (n, ok, d = '') => { console.log((ok ? 'ok   ' : 'FAIL ') + n + (!ok && d ? ' — ' + String(d).slice(0, 900) : '')); if (!ok) fails++; };
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1500, height: 1300 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nconst base = H.store_get; H.store_get = () => { const s = base(); s.entities = [
    { id: 'p1', name: 'Ada Example', kind: 'person', note: '', added: 1, born: '1958-03-02', members: [] },
    { id: 'f1', name: 'Example Super Fund', kind: 'smsf', note: '', added: 1, born: '', members: [{ name: 'Ada Example', entity: 'p1', born: '', phase: 'retirement', share: 60 }, { name: 'Ben Example', born: '1975-06-01', phase: 'accumulation', share: 30 }] },
    { id: 't1', name: 'Example Family Trust', kind: 'trust', note: '', added: 1, born: '', members: [{ name: 'Cy Example', born: '2015-01-01', kind: 'person', share: 50 }, { name: 'Example Pty Ltd', born: '', kind: 'company', share: 50 }] },
    { id: 't2', name: 'Empty Trust', kind: 'trust', note: '', added: 1, born: '', members: [] }]; return s; };`);
  await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  const open = async (id) => { await pg.evaluate(async (id) => { store = await invoke('store_get'); openEntity(id); }, id); await pg.waitForTimeout(500); };
  await open('f1'); let t = await pg.innerText('#entity-card');
  const rows = await pg.evaluate(() => [...document.querySelectorAll('#ent-members tbody tr')].map(r => [...r.children].map(c => c.innerText.trim())));
  check('a fund lists its members in a table: name, age, phase, share', rows.length === 2 && rows[0][0].includes('Ada Example') && /^\d+$/.test(rows[0][1]) && rows[0][2] === 'retirement phase' && rows[0][3] === '60%' && rows[1][0] === 'Ben Example' && rows[1][2] === 'accumulation', JSON.stringify(rows));
  check('the shares are totalled, and a total that is not 100 is marked', (await pg.innerText('#ent-members tfoot')).includes('90%') && (await pg.evaluate(() => document.querySelector('#ent-members tfoot .num').classList.contains('warn'))) && t.includes('shares add to 90%'), await pg.innerText('#ent-members tfoot'));
  check('what the retirement share means is said under it', t.includes('Retirement-phase share: 60%'), t.slice(0, 900));
  await pg.screenshot({ path: process.env.S + '/members.png' });
  await pg.click('#ent-members a'); await pg.waitForTimeout(500);
  check('a member who is in the owners list opens their own page', (await pg.innerText('#entity-card')).includes('Ada Example') && !(await pg.locator('#ent-members').count()));
  await open('t1'); t = await pg.innerText('#entity-card');
  const tr = await pg.evaluate(() => [...document.querySelectorAll('#ent-members tbody tr')].map(r => [...r.children].map(c => c.innerText.trim())));
  check('a trust lists its beneficiaries with what they are and their share of the gain', tr.length === 2 && tr[1][0] === 'Example Pty Ltd' && tr[1][2] === 'company' && tr[1][3] === '50%' && (await pg.innerText('#ent-members thead')).toLowerCase().includes('share of the gain'), JSON.stringify(tr));
  check('a minor beneficiary is flagged once', (t.match(/a minor/g) || []).length === 1, t.slice(0, 1200));
  check('the total of 100 is not marked', !(await pg.evaluate(() => document.querySelector('#ent-members tfoot .num').classList.contains('warn'))));
  await open('t2');
  check('a trust with none says so and offers to add them', (await pg.innerText('#entity-card')).includes('No beneficiaries recorded yet') && (await pg.locator('#entity-card [data-ent-edit]').count()) === 1);
  await pg.click('#entity-card [data-ent-edit]'); await pg.waitForTimeout(400);
  check('"Add them" opens the edit form', (await pg.locator('#ent-form input').count()) > 0);
  check('no page errors', errs.length === 0, errs.join(' | '));
  await b.close(); process.exit(fails ? 1 : 0);
})();
