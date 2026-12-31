# Window checks

Each `t-*.cjs` opens `src/index.html` in headless Chromium with the backend replaced by a stand-in (the mock in
`test/ui-home.py`, read by `t-home.cjs`, whose head every other file reuses) and clicks through one part of the
app. Nothing real is touched: no profile, no key, no network. A command a test did not stand in for throws
`unmocked: <name>`.

    test/ui/run.sh          # all of them
    test/ui/run.sh t-sp     # one, with every line

`phone.cjs` checks a list of screens for overflow at 390 px. What these cannot show: the real keys, Touch ID,
save dialogs, sync between two devices. The Rust side has its own tests (`cargo test --lib` in `src-tauri`).

`shot.cjs` takes one screenshot, for looking at a screen while changing it:

    S=/tmp/shots NODE_PATH=test/ui/shim PW_EXE=<chrome-headless-shell> node test/ui/shot.cjs "show('receive')" recv

The older Python suites (`test/ui-*.py`, WebKit) need a Python with Playwright: `python3 -m venv test/.venv`,
`test/.venv/bin/pip install playwright`, `test/.venv/bin/playwright install webkit`, then
`test/.venv/bin/python test/ui-sign.py <outdir>`.
