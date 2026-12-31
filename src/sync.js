// Any Two Keys — a profile kept the same on every device.
//
// Two places in the window: App settings › Sync (switch it on with a key, see which keys can bring the profile to
// a new device, add another), and the profile picker (bring a synced profile here with one of those keys and its
// PIN). Everything else is quiet: a tick every few seconds asks the backend whether there is anything to say or
// hear, and what arrives from another device is drawn without disturbing what is being typed.
let syncInfo = null;
const syncWhen = (t) => !t ? 'not yet' : new Date(t * 1000).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: 'numeric', minute: '2-digit' });
const syncPinOk = (inp) => { const pin = inp.value;
  if (OTP.test(pin)) { inp.value = ''; toast('That was the key typing a one-time code, not a PIN. Nothing was sent to the key.', 8000); return null; }
  if (pin.length < 6) { toast('A key PIN has at least 6 characters'); return null; }
  return pin; };

// ---------- a sync record set aside: what the host holds, read and nothing else ----------
async function syncCheckPaint() {
  const box = $('#sync-check'); if (!box) return;
  let files = []; try { files = await invoke('sync_check_files'); } catch {}
  // always there while this profile syncs: looking reads only, and is how to know before trusting a sync
  box.hidden = !files.length && !(syncInfo && syncInfo.on);
  const intro = box.querySelector('.muted'); if (intro) intro.textContent = files.length ? 'A sync record was set aside for this profile. Before sync is switched back on, look at what the sync host holds: this only reads, and changes nothing here or there.' : 'Look at what the sync host holds, beside what is here. This only reads: nothing is sent, taken or changed on either side.';
  const go = $('#sync-check-go'); if (!go || go.onclick) return;
  go.onclick = async () => {
    const out = $('#sync-check-out'); go.disabled = true; out.textContent = 'Reading the sync host…';
    try {
      const res = await invoke('sync_check');
      const list = (names) => names.length ? '<ul style="margin:4px 0 0 18px;padding:0">' + names.slice(0, 80).map(n => `<li>${esc(n || '(no name)')}</li>`).join('') + (names.length > 80 ? `<li>and ${names.length - 80} more</li>` : '') + '</ul>' : '';
      out.innerHTML = res.map(c => {
        let host = c.host; try { host = new URL(c.host).host; } catch {}
        const head = `<b>${esc(c.file === 'sync.enc' ? 'The record in use' : c.file)}</b>`;
        if (c.error && !c.id) return `<div style="margin-bottom:12px">${head}<br><span class="warn">It could not be read: ${esc(c.error)}</span></div>`;
        const lines = [
          `${c.matches_profile ? 'It is this profile’s record' : '<span class="warn">It is NOT this profile’s record</span>'} · key ${esc(c.key)} · host ${esc(host)} · last synced ${esc(c.last ? new Date(c.last * 1000).toLocaleString() : 'never')} · it remembers ${c.remembered} vault${c.remembered === 1 ? '' : 's'}`,
          c.error ? `<span class="warn">The host could not be read: ${esc(c.error)}</span>`
            : `The host holds <b>${c.on_host}</b> vault${c.on_host === 1 ? '' : 's'} in ${c.records} record${c.records === 1 ? '' : 's'}${c.rotated ? ' · <span class="warn">its key was replaced on another device</span>' : ''}. This computer has <b>${c.here}</b>. ${c.both} are in both.`,
          !c.error && c.only_here.length ? `<b>${c.only_here.length} here and not on the host</b> — a sync that takes the host’s word would remove them:${list(c.only_here)}` : '',
          !c.error && c.only_host.length ? `<b>${c.only_host.length} on the host and not here:</b>${list(c.only_host)}` : '',
          !c.error && !c.only_here.length && !c.only_host.length ? 'The host and this computer hold the same vaults. Nothing needs doing.' : '',
          !c.error && c.file === 'sync.enc' && c.only_here.length ? '<b>Next:</b> \u201cSync now\u201d. If the host has dropped these, the sync stops and asks before removing anything; keeping them sends them back.' : '',
          !c.error && c.file === 'sync.enc' && c.only_host.length && !c.only_here.length ? '<b>Next:</b> \u201cSync now\u201d brings them here.' : '',
          c.error && c.id ? '<b>Next:</b> check this computer is online and the host is reachable, then look again. Nothing was changed.' : '',
        ].filter(Boolean);
        return `<div style="margin-bottom:14px">${head}<div class="muted" style="margin-top:2px">${lines.join('</div><div class="muted" style="margin-top:6px">')}</div></div>`;
      }).join('') || 'There is no sync record to check.';
    } catch (e) { out.textContent = 'The check did not finish: ' + String(e); }
    go.disabled = false;
  };
}

// ---------- App settings › Sync ----------
async function syncPaint(force) {
  const card = $('#sync-card'); if (!card || !store || !lockInfo || !lockInfo.sealed) { if (card) card.hidden = true; return; }
  if (force || !syncInfo) { try { syncInfo = await invoke('sync_status'); } catch { return; } }
  card.hidden = false;
  syncCheckPaint(); paintSyncRemoval();
  const on = syncInfo.on, enrolled = syncInfo.cards || [];
  const moved = /was replaced on another device/.test(syncPaint.err || '');   // this device must be shown a key again
  const rotating = on && !!syncPaint.rotating, removing = on ? syncPaint.removing : null;
  const here = (cards || []).filter(c => c.pubkey);
  // a key gets a PIN field when there is something to do with it: add it, give it the new key, carry on with it
  const asks = here.filter(c => { const k = enrolled.find(k => k.pubkey === c.pubkey); return rotating || moved || !k || k.stale; });
  // rebuilt only when what it shows changes: a poll must not wipe a PIN being typed
  const sig = [on, syncInfo.last, syncInfo.files_waiting, syncInfo.face_refresh, syncInfo.url, enrolled.map(k => k.pubkey + (k.stale ? '!' : '')).join(','), here.map(c => c.reader + c.pubkey).join(','), syncPaint.err || '', rotating, removing || ''].join('|');
  if (sig === syncPaint.sig) return; syncPaint.sig = sig;
  let host = ''; try { host = new URL(syncInfo.url).host; } catch {}
  $('#sync-state').innerHTML = !on
    ? 'This profile lives on this device only. Switch sync on with one of your keys and its vaults, labels, contacts, places and files follow you to your other devices: encrypted here, held by your sync host, opened only by your keys. Settings stay per device, and nothing that can spend ever leaves the keys.'
    : moved ? `<span class="warn">This profile’s key was replaced on another device, so this one has stopped syncing.</span> Plug in one of the profile’s keys and enter its PIN to carry on. Nothing here is lost: what changed on this device meanwhile goes across once it has the new key.`
    : rotating ? `<b>Replace this profile’s key.</b> Do this when a device or a key that could fetch the profile is lost. Everything is sealed again under a new key and the old copy on ${esc(host)} is emptied. The lost device keeps what it already had and gets nothing more. Afterwards each of your other devices asks for a key once, and each of your other keys must be added again here.`
    : `This profile is kept the same on every device you bring it to. It is encrypted before it leaves here; ${esc(host)} holds what it cannot read. Last synced ${esc(syncWhen(syncInfo.last))}.${syncInfo.files_waiting ? ` ${syncInfo.files_waiting} file${syncInfo.files_waiting === 1 ? ' is' : 's are'} still being sent.` : ''}${syncPaint.err && !syncRemoval() ? `<div class="warn" role="alert" style="margin-top:8px">${syncErrWords(syncPaint.err)}</div>` : ''}`;
  $('#sync-keys-cap').textContent = !on ? 'Switch it on with a key' : rotating ? 'Replace it with the key in your hand' : moved ? 'Carry on with a key' : 'Keys that can bring this profile to a new device';
  const nameOf = (c) => { for (const v of store.vaults) { const k = v.keys.find(k => k.pubkey === c.pubkey); if (k) return k.name; } const r = (store.key_ready || {})[c.pubkey]; return (r && r.name) || 'key ' + (c.serial || ''); };
  const date = (t) => new Date(t * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
  const act = rotating ? 'Replace the key' : moved ? 'Carry on with this key' : on ? 'Add this key' : 'Switch sync on';
  $('#sync-slots').innerHTML = (rotating || moved ? [] : enrolled).map(k => { const plug = here.find(c => c.pubkey === k.pubkey);
      if (removing === k.pubkey) return plug
        ? `<form class="slot add" data-remove="${esc(k.pubkey)}" data-reader="${esc(plug.reader)}"><span><b>${esc(k.name)}</b><small>its PIN takes this profile off the key itself</small></span><span class="row" style="gap:8px"><input type="password" autocomplete="off" placeholder="Key PIN" aria-label="PIN of ${esc(k.name)}"><button class="btn small" type="submit">Remove it</button><button class="linkish" type="button" data-sync-keep style="align-self:center">Keep it</button></span></form>`
        : `<div class="slot"><span><b>${esc(k.name)}</b><small>not plugged in: it leaves this list, but can still fetch the profile until the profile’s key is replaced</small></span><span class="row" style="gap:8px"><button class="btn small" type="button" data-sync-drop="${esc(k.pubkey)}">Take it off the list</button><button class="linkish" type="button" data-sync-keep style="align-self:center">Keep it</button></span></div>`;
      return `<div class="slot"><span><b>${esc(k.name)}</b><small>${k.stale ? 'still has the old key: plug it in and add it again' : 'added ' + date(k.added)}</small></span><button class="btn small" type="button" data-sync-x="${esc(k.pubkey)}">Remove</button></div>`; }).join('')
    + asks.map((c, i) => `<form class="slot add" data-reader="${esc(c.reader)}"><span><b>${esc(nameOf(c))}</b><small>plugged in</small></span><span class="row" style="gap:8px"><input type="password" autocomplete="off" placeholder="Key PIN" id="sync-pin-${i}" aria-label="PIN of ${esc(nameOf(c))}"><button class="btn small" type="submit">${act}</button></span></form>`).join('')
    + (!asks.length ? `<div class="muted" style="font-size:13px">${rotating || moved ? 'Plug in one of this profile’s keys.' : on ? 'Plug in another key to add it. Any one of them, with its PIN, brings the profile to a new device.' : 'Plug in a key that has a signing key on it.'}</div>` : '');
  $('#sync-acts').hidden = !on || moved;
  $('#sync-face-row').hidden = !on || moved || rotating; $('#sync-face').classList.toggle('on', syncInfo.face_refresh !== false); $('#sync-face').setAttribute('aria-checked', syncInfo.face_refresh !== false ? 'true' : 'false');
  $('#sync-now').hidden = rotating; $('#sync-off').hidden = rotating;
  $('#sync-rotate').textContent = rotating ? 'Leave the key as it is' : 'A device or a key was lost…';
  $$('#sync-slots [data-sync-x]').forEach(b => b.onclick = () => { syncPaint.removing = b.dataset.syncX; syncPaint.sig = null; syncPaint(); });
  $$('#sync-slots [data-sync-keep]').forEach(b => b.onclick = () => { syncPaint.removing = null; syncPaint.sig = null; syncPaint(); });
  $$('#sync-slots [data-sync-drop]').forEach(b => b.onclick = async () => { try { syncInfo = await invoke('sync_remove_card', { pubkey: b.dataset.syncDrop, reader: null, pin: null }); toast('Off the list. To stop that key fetching the profile, replace the profile’s key.', 9000); } catch (e) { fail(e); } syncPaint.removing = null; syncPaint.sig = null; syncPaint(true); });
  $$('#sync-slots form').forEach(f => { f.onsubmit = async (ev) => { ev.preventDefault(); const inp = f.querySelector('input'), pin = syncPinOk(inp); if (!pin) return;
    const b = f.querySelector('button'); b.disabled = true; b.textContent = 'Working…';
    try {
      if (f.dataset.remove) { syncInfo = await invoke('sync_remove_card', { pubkey: f.dataset.remove, reader: f.dataset.reader, pin }); syncPaint.removing = null; toast('That key can no longer fetch this profile'); }
      else if (rotating) { syncInfo = await invoke('sync_rotate', { reader: f.dataset.reader, pin }); syncPaint.rotating = false; syncPaint.err = ''; toast('The profile has a new key. Your other devices will ask for one of its keys; add your other keys again here.', 12000); }
      else { syncInfo = await invoke('sync_enable', { reader: f.dataset.reader, pin }); syncPaint.err = ''; toast(moved ? 'This device has the profile’s new key and is syncing again' : on ? 'That key can now bring this profile to a new device' : 'Sync is on. This profile now follows you to your other devices.', 7000); if (moved) await syncArrived(); }
    } catch (e) { inp.value = ''; fail(e); }
    syncPaint.sig = null; syncPaint(true); }; });
}
const syncFace = async () => { try { syncInfo = await invoke('sync_face_refresh', { on: syncInfo.face_refresh === false }); } catch (e) { fail(e); } syncPaint.sig = null; syncPaint(); };
$('#sync-face').onclick = syncFace; $('#sync-face').onkeydown = (e) => { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); syncFace(); } };
$('#sync-rotate').onclick = () => { syncPaint.rotating = !syncPaint.rotating; syncPaint.removing = null; syncPaint.sig = null; syncPaint(); };
// The last sync that did not go through, in words: what happened, what was kept, what to do.
function syncErrWords(raw) {
  const t = String(raw), low = t.toLowerCase();
  const [head, next] = /older copy/.test(low) ? ['The sync host offered an older copy of this profile than this device has already seen', 'Nothing was taken from it. Everything here is as it was. Try \u201cSync now\u201d later; if it keeps happening, look at what the host holds below before doing anything else.']
    : /no longer has a record/.test(low) ? ['The sync host is missing something this profile had there', 'Nothing was taken from it or sent to it, and everything here is as it was. Look at what the host holds below.']
    : /another profile was opened/.test(low) ? ['Another profile was opened while this one was syncing', 'That round was dropped: nothing more was sent, taken or written. It will sync again on its own.']
    : /kept changing/.test(low) ? ['Another device was syncing at the same moment', 'Nothing is wrong. It will be tried again on its own.']
    : /does not fit this build/.test(low) ? ['What arrived was made by a newer version of this app', 'Nothing was changed here. Update this app on this device, then sync again.']
    : /timed? ?out|timeout|connect|unreachable|offline|dns|network|socket|tls|certificate|eof|refused/.test(low) ? ['The sync host could not be reached', 'Everything here is as it was, and changes made here wait until it can be reached. Check this computer is online.']
    : ['The last sync did not go through', 'Everything here is as it was. It will be tried again on its own.'];
  return `<b>${esc(head)}.</b> ${esc(next)}<details class="why" style="margin-top:4px"><summary>What was reported</summary><span style="font-size:12.5px;word-break:break-word">${esc(t)}</span></details>`;
}
// A sync that would take holdings away from this device stops first. The holdings are named and the person says
// which it is: keep them (they go back to the host and the other devices), or remove them here too.
function syncRemoval() {
  const m = /would remove holdings from this device: (.*)\. Nothing has been changed here or on the host\. \[ids:([0-9a-f,]+)\]/.exec(syncPaint.err || '');
  return m ? { names: m[1].split(', '), ids: m[2].split(',') } : null;
}
function paintSyncRemoval() {
  const box = $('#sync-removal'), r = syncRemoval(); if (!box) return; box.hidden = !r; if (!r) { box._sig = null; return; }
  const sig = r.ids.join(','); if (box._sig === sig) return; box._sig = sig;
  box.innerHTML = `<div style="font-family:var(--display);font-weight:600">Sync has stopped: it would remove ${r.names.length === 1 ? 'a holding' : r.names.length + ' holdings'} from this device</div>
    <div style="font-size:14px">${r.names.map(n => `<b>${esc(n)}</b>`).join(', ')} ${r.names.length === 1 ? 'is' : 'are'} here but no longer on the sync host, as if removed on another device. Nothing has been changed, here or there, and nothing will be until you choose.</div>
    <div class="row" style="gap:8px;flex-wrap:wrap"><button type="button" class="btn primary" id="sync-keep">Keep ${r.names.length === 1 ? 'it' : 'them'}</button><button type="button" class="btn" id="sync-letgo">Remove ${r.names.length === 1 ? 'it' : 'them'} here too</button></div>
    <div class="muted" style="font-size:13px">Keeping puts ${r.names.length === 1 ? 'it' : 'them'} back on the host and on your other devices. Removing takes ${r.names.length === 1 ? 'it' : 'them'} off this device; the coins are not touched, but this app will no longer show ${r.names.length === 1 ? 'it' : 'them'}.</div>`;
  const decide = async (keep) => { try { const o = await invoke('sync_removal_decide', { ids: r.ids, keep }); syncPaint.err = ''; if (o.pulled) await syncArrived(); toast(keep ? 'Kept. Sync is running again.' : 'Removed here. Sync is running again.'); } catch (e) { syncPaint.err = String(e); if (!syncRemoval()) fail(e); } box._sig = null; syncPaint(true); };
  $('#sync-keep').onclick = () => decide(true);
  askTwice($('#sync-letgo'), `Remove ${r.names.join(', ')} from this device?`, 'Yes, remove here', () => decide(false));
}
$('#sync-now').onclick = async () => { const b = $('#sync-now'); b.disabled = true;
  try { const o = await invoke('sync_now'); syncPaint.err = ''; if (o.pulled) await syncArrived(); toast(o.pulled ? 'Synced: changes from another device are here' : o.pushed ? 'Synced: this device’s changes are on the host' : 'Already the same everywhere'); }
  catch (e) { syncPaint.err = String(e); if (!syncRemoval()) fail(e); }
  b.disabled = false; syncPaint(true); };
askTwice($('#sync-off'), 'Stop syncing this profile on this device? It stays here as it is, and stays on the host and your other devices. A key can bring it back.', 'Stop syncing here', async () => { syncInfo = await invoke('sync_disable'); syncPaint.sig = null; syncPaint(true); });

// ---------- what arrived from another device ----------
async function syncArrived() {
  const was = vault && vault.name;
  store = await invoke('store_get');
  vault = store.vaults.find(v => v.name === was) || store.vaults[0] || null;
  // the profile's own name and picture may be what arrived
  try { profilesView = await invoke('profiles_list'); if (profilesView && profilesView.current) { profile = profilesView.current; paintProfileChip(); if (typeof renderProfileCard === 'function' && $('#s-settings').classList.contains('on')) renderProfileCard(); } } catch {}
  if (typeof renderTabs === 'function') renderTabs();
  // a profile that was empty a moment ago now has vaults: leave the first-run screen for them
  if (!$('#welcome').hidden && store.vaults.length) { rememberVault(vault); return show('home'); }
  const on = $('.screen.on'); if (!on || $('#shell').hidden) return;
  // a screen with work in progress is left as it is; the others are drawn again with what came
  const name = on.id.slice(2), typing = document.activeElement && /^(INPUT|TEXTAREA)$/.test(document.activeElement.tagName);
  if (!typing && !['setup', 'restore', 'sign', 'send', 'own'].includes(name)) show(vault || ['overview', 'settings', 'places', 'entities', 'allkeys'].includes(name) ? name : 'overview');
}
async function syncTick() {
  if (!store || (lockInfo && lockInfo.sealed && !lockInfo.unlocked) || syncTick.busy) return;
  syncTick.busy = true;
  try { const o = await invoke('sync_tick'); if (o) { syncPaint.err = ''; syncInfo = null; if (o.pulled) await syncArrived(); } }
  catch (e) { syncPaint.err = String(e); syncInfo = null; }
  syncTick.busy = false;
  if ($('#s-settings').classList.contains('on')) syncPaint(!syncInfo);
}
setInterval(syncTick, 15000);
// A phone stops an app's clock while it is in the background. Coming back to the front asks at once, instead of
// leaving the person looking at yesterday's profile until the next tick comes round.
document.addEventListener('visibilitychange', () => { if (!document.hidden) syncTick(); });
window.addEventListener('focus', () => syncTick());
setInterval(() => { if ($('#s-settings').classList.contains('on')) syncPaint(); }, 2000);

// ---------- the profile picker: bring one here ----------
function syncBringWire() {
  const start = $('#pb-start'); if (!start) return;
  const box = $('#profile-bring');
  const look = async () => {
    $('#pb-found').innerHTML = '';
    let list = []; try { list = await invoke('cards_list'); } catch {}
    const keys = list.filter(c => c.pubkey);
    $('#pb-keys').innerHTML = keys.map((c, i) => `<form class="slot add" data-reader="${esc(c.reader)}"><span><b>${esc(modelName(c.form, c.nfc))}</b><small>serial ${c.serial}</small></span><span class="row" style="gap:8px"><input type="password" autocomplete="off" placeholder="Key PIN" id="pb-pin-${i}" aria-label="PIN of the key with serial ${c.serial}"><button class="btn small" type="submit">Look on this key</button></span></form>`).join('')
      || '<div class="muted" style="font-size:13px">No key with a signing key is plugged in. Plug one in and look again.</div>';
    $$('#pb-keys form').forEach(f => { f.onsubmit = async (ev) => { ev.preventDefault(); const inp = f.querySelector('input'), pin = syncPinOk(inp); if (!pin) return;
      const b = f.querySelector('button'); b.disabled = true;
      let found; try { found = await invoke('sync_find', { reader: f.dataset.reader, pin, host: $('#pb-host').value.trim() || null }); } catch (e) { inp.value = ''; b.disabled = false; return fail(e); }
      b.disabled = false;
      $('#pb-found').innerHTML = found.length ? found.map(p => `<div class="slot"><span><b>${esc(p.name)}</b><small>${esc(PCLASS[p.class][0])} · this key was added ${new Date(p.added * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })}</small></span>${p.here ? '<span class="muted" style="font-size:13px">already on this device</span>' : `<button class="btn small primary" type="button" data-bring="${esc(p.id)}">Bring it here</button>`}</div>`).join('')
        : '<div class="muted" style="font-size:13px">This key has not been added to any synced profile.</div>';
      $$('#pb-found [data-bring]').forEach(g => g.onclick = async () => { g.disabled = true; g.textContent = 'Bringing…';
        try { const p = await invoke('sync_adopt', { reader: f.dataset.reader, pin, id: g.dataset.bring, host: $('#pb-host').value.trim() || null }); inp.value = ''; box.hidden = true; await openProfile(p.id); setTimeout(syncTick, 800); }
        catch (e) { g.disabled = false; g.textContent = 'Bring it here'; fail(e); } });
    }; });
  };
  start.onclick = () => { box.hidden = false; look(); };
  $('#pb-look').onclick = look;
  $('#pb-host-show').onclick = () => { $('#pb-host-field').hidden = false; $('#pb-host-show').hidden = true; $('#pb-host').focus(); };
  $('#pb-cancel').onclick = () => { box.hidden = true; $('#pb-keys').innerHTML = ''; $('#pb-found').innerHTML = ''; };
}
syncBringWire();
setTimeout(syncTick, 2500);
