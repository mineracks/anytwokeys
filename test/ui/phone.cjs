const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
(async () => {
  const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 390, height: 844 } }); const errs = []; pg.on('pageerror', e => errs.push(String(e)));
  await pg.addInitScript(mock + `\nH.vault_last = (a) => H.vault_sync(a);`); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(() => { store.entities = [{ id: 'e1', name: 'Family trust', kind: 'trust' }]; store.vaults[0].entity = 'e1'; keyCardOpenUntil = Date.now() + 600000; });
  for (const name of ['overview', 'allact', 'security', 'allkeys', 'recovery', 'accounting', 'add', 'settings', 'home', 'send', 'receive', 'activity', 'coins', 'engrave', 'metal', 'backup', 'vault', 'entities']) {
    await pg.evaluate((n) => show(n), name); await pg.waitForTimeout(name === 'allact' || name === 'accounting' ? 2500 : 700);
    const o = await pg.evaluate(() => { const c = document.querySelector('.content') || document.body, wide = []; const vw = document.documentElement.clientWidth;
      for (const el of document.querySelectorAll('.screen.on *, #vtabs *, .top *')) { if (!el.offsetParent) continue; const r = el.getBoundingClientRect(); if (r.right > vw + 2 && !el.closest('.vt-tabs, table, .tabs')) { wide.push((el.id ? '#' + el.id : el.className ? '.' + String(el.className).split(' ')[0] : el.tagName) + ':' + Math.round(r.right)); if (wide.length > 4) break; } }
      return { page: document.documentElement.scrollWidth - vw, wide, tables: [...document.querySelectorAll('.screen.on table')].filter(t => t.offsetParent && t.getBoundingClientRect().right > vw + 2).map(t => t.id || 'table') }; });
    console.log(name.padEnd(11), 'page overflow', o.page, '| wide:', o.wide.join(' ') || '-', '| tables:', o.tables.join(',') || '-');
    if (['allact', 'security', 'accounting', 'add'].includes(name)) await pg.screenshot({ path: process.env.S + '/ph-' + name + '.png' });
  }
  console.log('errors', errs.length, errs.join(' | ').slice(0, 300));
  await b.close();
})();
