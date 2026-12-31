// The tests ask for 'playwright'; this hands them the one installed on this machine, driving the headless
// Chromium named by PW_EXE. Set A2K_PLAYWRIGHT to the module's folder if it is not Homebrew's global one.
const real = require(process.env.A2K_PLAYWRIGHT || '/opt/homebrew/lib/node_modules/playwright');
const exe = process.env.PW_EXE;
const wrap = { launch: (o = {}) => real.chromium.launch(exe ? { ...o, executablePath: exe } : o) };
module.exports = { ...real, webkit: wrap, chromium: wrap };
