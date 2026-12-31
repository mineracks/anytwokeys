# Window checks

Each `t-*.cjs` opens `src/index.html` in headless Chromium with the backend replaced by a stand-in (the mock in
`test/ui-home.py`, read by `t-home.cjs`, whose head every other file reuses) and clicks through one part of the
app. Nothing real is touched: no profile, no key, no network. A command a test did not stand in for throws
`unmocked: <name>`.

    test/ui/run.sh          # all of them
    test/ui/run.sh t-sp     # one, with every line

`phone.cjs` checks a list of screens for overflow at 390 px. What these cannot show: the real keys, Touch ID,
save dialogs, sync between two devices. The Rust side has its own tests (`cargo test --lib` in `src-tauri`).
