// One screenshot: node test/ui/shot.cjs "<js to run in the page>" <name> [wait ms]   (via test/ui/run.sh's environment)
const { chromium } = require('playwright'); const fs = require('fs');
const src = fs.readFileSync(__dirname + '/t-home.cjs', 'utf8');
eval(src.slice(0, src.indexOf('let fails')).replace("const { chromium } = require('playwright'); const fs = require('fs');", '').replace(/^const /gm, 'var '));
(async () => { const b = await chromium.launch(); const pg = await b.newPage({ viewport: { width: 1400, height: 1000 } }); pg.on('pageerror', e => console.log('page error', String(e)));
  await pg.addInitScript(mock); await pg.goto('file://' + root + '/src/index.html'); await pg.waitForTimeout(1500);
  await pg.evaluate(async (js) => { store = await invoke('store_get'); vault = store.vaults[0]; await eval(js); }, process.argv[2]); await pg.waitForTimeout(+process.argv[4] || 900);
  const out = (process.env.S || require('os').tmpdir()) + '/' + process.argv[3] + '.png'; await pg.screenshot({ path: out }); console.log(out); await b.close(); })();
