#!/bin/zsh
# Every window check, against stand-in data (the mock in test/ui-home.py): no profile, key or network is touched.
#   test/ui/run.sh            run them all; one line per file that has a failure, then the total
#   test/ui/run.sh t-sp       run one and print every line
# Needs Node and Playwright (npm i -g playwright; npx playwright install chromium-headless-shell).
here=${0:A:h}; cd $here/../..
export S=${A2K_OUT:-$(mktemp -d)}   # screenshots and each file's output land here
export NODE_PATH=$here/shim
[[ -z $PW_EXE ]] && export PW_EXE=$(ls -d ~/Library/Caches/ms-playwright/chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell 2>/dev/null | tail -1)
if [[ -n $1 ]]; then node $here/$1.cjs; exit $?; fi
tot=0; failed=0
for f in $here/t-*.cjs; do t=${f:t:r}; [[ $t == t-font ]] && continue   # t-font prints what it finds; it has no checks
  node $f > $S/$t.out 2>&1; n=$(grep -c '^ok' $S/$t.out); tot=$((tot+n))
  bad=$(grep -v '^ok\|^probe\|^unmocked' $S/$t.out | head -1 | cut -c1-170); [[ -n $bad ]] && { echo "$t: $n ok; $bad"; failed=$((failed+1)); }; done
echo "total ok: $tot; files with a failure: $failed; output in $S"
node test/ui-transfers.cjs $S/out-tr 2>&1 | tail -1 | cut -c1-60
exit $failed
