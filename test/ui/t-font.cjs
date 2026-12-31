const { chromium } = require('playwright');
(async () => { const b = await chromium.launch(); const pg = await b.newPage(); const ext = [];
  pg.on('request', r => { if (!r.url().startsWith('file:') && !r.url().startsWith('data:')) ext.push(r.url()); });
  await pg.goto('file://' + require('path').resolve(__dirname, '../../src/index.html')); await pg.waitForTimeout(1500);
  const ok = await pg.evaluate(async () => { const L = ['800 16px Archivo', '400 16px "Source Serif 4"', '600 16px "JetBrains Mono"']; for (const f of L) await document.fonts.load(f, 'Abc'); return ['800 16px Archivo', '400 16px "Source Serif 4"', '600 16px "JetBrains Mono"'].map(f => document.fonts.check(f)); });
  console.log('requests off this computer:', ext.length, ext.slice(0, 3)); console.log('fonts loaded:', ok, [...await pg.evaluate(() => [...document.fonts].filter(f => f.status === 'loaded').map(f => f.family + ' ' + f.weight))].length);
  await b.close(); })();
