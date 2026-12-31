mod spark;
mod sp;
mod statement;
mod exchange;
mod node;
mod spark_auth;
mod spark_ssp;
mod sync;
mod muun;
mod liquid;
mod activity;
mod provenance;
mod quantum;
mod records;
mod cycle;
mod transfers;
mod net;
mod signers;
mod attach;
mod canokey;
mod cards;
mod chain;
mod db;
mod urdesc;
mod sskrdesc;
mod context;
mod export;
mod files;
mod hd;
mod keyinit;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod nkfw;   // Nitrokey firmware over USB HID: a desktop thing
#[cfg(any(target_os = "ios", target_os = "android"))]
mod nkfw { /// a phone never reads a Nitrokey's firmware, so there is nothing cached to say
    pub fn firmware_cached(_serial: u32) -> Option<String> { None } }
mod secret;
mod labels;
mod location;
mod lockbox;
mod profiles;
mod bundle;
mod persona;
mod map;
mod message;
mod places;
mod seal;
mod transport;
mod wallet;
mod search;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod engraver;

use serde::{Deserialize, Serialize};
use tauri::async_runtime::spawn_blocking;
use wallet::{Store, Vault};

type R<T> = Result<T, String>;

async fn block<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    spawn_blocking(f).await.map_err(|e| e.to_string())?
}

// ---------- the engraver: SeedHammer v1 over USB serial, desktop only ----------
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod engrave_cmds {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    static CANCEL: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    static BUSY: AtomicBool = AtomicBool::new(false);
    fn cancel_flag() -> Arc<AtomicBool> { CANCEL.get_or_init(|| Arc::new(AtomicBool::new(false))).clone() }

    #[tauri::command]
    pub async fn engraver_find() -> R<Vec<engraver::Port>> { block(|| Ok(engraver::find())).await }

    #[tauri::command]
    pub async fn engraver_jog(port: String) -> R<String> {
        if BUSY.swap(true, Ordering::SeqCst) { return Err("the engraver is busy".into()); }
        let r = block(move || engraver::jog(&port)).await;
        BUSY.store(false, Ordering::SeqCst);
        r
    }

    /// Stream a program. `commands` are 10-byte records in plate steps from the composer;
    /// progress goes out as `engrave-progress` events; `dry` keeps the pen up throughout.
    #[tauri::command]
    pub async fn engraver_run(port: String, plate: u8, commands: Vec<u8>, dry: bool) -> R<String> {
        if BUSY.swap(true, Ordering::SeqCst) { return Err("the engraver is busy".into()); }
        let cancel = cancel_flag();
        cancel.store(false, Ordering::SeqCst);
        let job = engraver::Job { plate, commands, dry };
        let r = block(move || {
            let mut last = std::time::Instant::now();
            engraver::run(&port, &job, cancel, |p| {
                if p.done == p.total || last.elapsed().as_millis() > 150 {
                    last = std::time::Instant::now();
                    net::emit("engrave-progress", serde_json::json!({ "done": p.done, "total": p.total, "dry": dry }));
                }
            })?;
            Ok(if dry { format!("traced {} commands with the pen up", job.commands.len() / 10) } else { format!("engraved {} commands", job.commands.len() / 10) })
        }).await;
        BUSY.store(false, Ordering::SeqCst);
        r
    }

    #[tauri::command]
    pub async fn engraver_cancel() -> R<()> { cancel_flag().store(true, Ordering::SeqCst); Ok(()) }
}
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use engrave_cmds::*;

#[cfg(any(target_os = "ios", target_os = "android"))]
mod engrave_cmds {
    use super::*;
    #[tauri::command] pub async fn engraver_find() -> R<Vec<serde_json::Value>> { Ok(Vec::new()) }
    #[tauri::command] pub async fn engraver_jog(port: String) -> R<String> { let _ = port; Err("engraving needs a computer or an Android phone with a USB cable".into()) }
    #[tauri::command] pub async fn engraver_run(port: String, plate: u8, commands: Vec<u8>, dry: bool) -> R<String> { let _ = (port, plate, commands, dry); Err("engraving needs a computer or an Android phone with a USB cable".into()) }
    #[tauri::command] pub async fn engraver_cancel() -> R<()> { Ok(()) }
}
#[cfg(any(target_os = "ios", target_os = "android"))]
use engrave_cmds::*;

/// The recovery line split into shares, as the engraving engine wants them: the raw UR payload
/// bytes of each share (what goes in the plate's QR and, as base32, its text side). The set id is
/// printed on the plate so shares of the same split can be told apart from another vault's.
#[derive(serde::Serialize)]
struct SharePlate { index: usize, set: String, ur_type: String, payload: Vec<u8>, ur: String }
#[tauri::command]
async fn vault_shares_plates(name: String, k: usize, n: usize) -> R<Vec<SharePlate>> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
        let shares = sskrdesc::split(&wallet::recovery_line(v), k, n)?;
        shares.iter().enumerate().map(|(i, sh)| {
            let (_, payload) = ur::ur::decode(&sh.to_lowercase()).map_err(|e| format!("share {}: {e}", i + 1))?;
            Ok(SharePlate { index: i + 1, set: sskrdesc::set_of(sh).unwrap_or_default(), ur_type: "envelope".into(), payload, ur: sh.clone() })
        }).collect()
    }).await
}

/// A share read off a plate - the QR's raw bytes, or the text side's base32 - back into the
/// `ur:envelope/...` form the Restore screen joins.
#[tauri::command]
async fn share_rewrap(bytes: Option<Vec<u8>>, text: Option<String>) -> R<String> {
    let payload = match (bytes, text) {
        (Some(b), _) if !b.is_empty() => b,
        (_, Some(t)) => {
            let clean: String = t.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
            base32_decode(&clean).ok_or("that is not the text of a share plate (base32 letters A-Z and digits 2-7)")?
        }
        _ => return Err("nothing to read".into()),
    };
    let ur = ur::ur::encode(&payload, &ur::Type::Custom("envelope"));
    if sskrdesc::set_of(&ur).is_none() { return Err("those bytes are not a share of a recovery line".into()); }
    Ok(ur)
}

fn base32_decode(s: &str) -> Option<Vec<u8>> {
    const A: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Vec::with_capacity(s.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = A.iter().position(|&a| a == c)? as u32;
        acc = (acc << 5) | v; bits += 5;
        if bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); acc &= (1 << bits) - 1; }
    }
    Some(out)
}

#[tauri::command]
async fn cards_list() -> R<Vec<cards::CardInfo>> {
    block(|| cards::list().map_err(|e| e.to_string())).await
}

/// A run of daily prices for the value-over-time charts: one request to the price service's `series` question, cached
/// for good in `activity::price_series`. Answers the step it used, so the window can say exactly what it drew.
#[derive(serde::Serialize)]
struct PriceRun { every: u32, points: Vec<(String, Option<activity::Quote>)> }
#[tauri::command]
async fn prices_series(ccy: String, from: String, to: String, unit: Option<String>) -> R<PriceRun> {
    block(move || {
        if !(ccy.len() == 3 && ccy.chars().all(|c| c.is_ascii_uppercase())) { return Err("the currency is a three-letter code".into()); }
        let well_formed = |d: &str| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-' && d.chars().filter(|c| c.is_ascii_digit()).count() == 8;
        if !(well_formed(&from) && well_formed(&to)) || from > to { return Err("a range is two days, YYYY-MM-DD, in order".into()); }
        // no coin and no price before the genesis block: an undated row (1970) must not turn into a 20,000-day question
        let from = if from.as_str() < "2009-01-03" { "2009-01-03".to_string() } else { from };
        let s = wallet::load()?;
        let prices = if s.settings.custom { s.settings.prices.clone() } else { activity::PRICES.to_string() };
        let every = activity::series_every(&from, &to);
        if prices.is_empty() { return Ok(PriceRun { every, points: vec![] }); }
        Ok(PriceRun { every, points: activity::price_series(&prices, activity::Unit::parse(unit.as_deref()), &ccy, &from, &to, every)? })
    }).await
}

// ---------- where the price sat on the long cycle (cycle.rs) ----------
fn prices_base() -> R<String> { let s = wallet::load()?; Ok(if s.settings.custom { s.settings.prices.clone() } else { activity::PRICES.to_string() }) }

/// The 200-week curve itself, for the picture on Home: one point a week, with the average and the multiple.
#[tauri::command]
async fn cycle_curve() -> R<cycle::Curve> {
    block(|| { let p = prices_base()?; if p.is_empty() { return Err("no price service is set".into()); } cycle::curve(&p) }).await
}

/// Where the price sits now against its 200-week average, for the line on Send.
#[tauri::command]
async fn cycle_now() -> R<Option<cycle::Mark>> {
    block(|| { let p = prices_base()?; if p.is_empty() { return Ok(None); } cycle::now(&p) }).await
}

/// Where the price sat at each of these moments: one answer per time asked, `null` where no price or no average exists.
#[tauri::command]
async fn cycle_marks(times: Vec<u32>) -> R<Vec<Option<cycle::Mark>>> {
    block(move || { let p = prices_base()?; if p.is_empty() { return Ok(times.iter().map(|_| None).collect()); } cycle::marks(&p, &times) }).await
}

/// Yubico devices that are plugged in but cannot hold a key for this app — shown so a person who plugs one in is
/// told what it is and why it will not do, rather than seeing nothing happen.
#[tauri::command]
async fn cards_other() -> R<Vec<cards::OtherDevice>> {
    block(|| Ok(cards::others())).await
}

#[tauri::command]
async fn card_generate(reader: String, admin_pin: String) -> R<String> {
    block(move || cards::generate(&reader, &admin_pin).map_err(|e| e.to_string())).await
}

// ---------- a profile kept the same on every device (sync.rs) ----------

#[derive(Serialize)]
struct SyncStatus { on: bool, url: String, last: u64, cards: Vec<sync::CardRef>, waiting: bool, files_waiting: usize, face_refresh: bool }

/// A profile fetched with a key on this device, waiting for its first unlock to be written down (the sealed files
/// of a new profile cannot be written before it has a store key). Lost if the app quits first: nothing is harmed,
/// the profile is simply brought again.
static ADOPTING: std::sync::Mutex<Option<(String, sync::Pointed, sync::CardRef)>> = std::sync::Mutex::new(None);

fn sync_status_now() -> R<SyncStatus> {
    let st = if lockbox::unlocked() { sync::state()? } else { None };
    let face_refresh = profiles::current().map(|p| p.face_refresh).unwrap_or(true);
    Ok(match st {
        Some(s) => SyncStatus { on: true, url: s.url, last: s.last, cards: s.cards, waiting: sync::DIRTY.load(std::sync::atomic::Ordering::Relaxed), files_waiting: s.files_waiting, face_refresh },
        None => SyncStatus { on: false, url: String::new(), last: 0, cards: vec![], waiting: false, files_waiting: 0, face_refresh },
    })
}
fn sync_host() -> String { wallet::load().ok().map(|s| s.settings.vss).filter(|u| !u.is_empty()).unwrap_or_else(|| labels::DEFAULT_VSS.to_string()) }

/// A plugged-in key's name, public key and the secret it gives up after its PIN. `create`: make the secret if the
/// key has none yet (only ever for a key the person is adding on purpose).
fn sync_card(reader: &str, pin: &str, create: bool) -> R<(sync::CardRef, [u8; 32])> {
    let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
    let pubkey = card.pubkey.clone().ok_or("that key has no signing key on it yet: set it up first")?;
    if !card.secrets { return Err(cards::CardError::NoPrivate.to_string()); }   // said before its PIN is asked for
    let secret = cards::seal_key(reader, pin, create).map_err(|e| e.to_string())?.ok_or("this key carries no profiles: it has never been added to one")?;
    Ok((sync::CardRef { name: card_name(&pubkey, card.serial), pubkey, added: now(), stale: false }, secret))
}

async fn sync_once() -> R<sync::Outcome> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut st = sync::state()?.ok_or("sync is not on for this profile")?;
    // a key replaced here whose old store was not emptied yet (the app quit, the host was away): finish that first
    if let Some(old) = st.retiring.clone() {
        if let Some(root) = hex::decode(&old).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()) { sync::retire(&st.url, &root).await?; let _ = sync::face_forget(&st.url, &sync::face_secret(&root)).await; }
        st.retiring = None; sync::save_state(&st)?;
    }
    // the profile's own name and picture live outside the store (the picker shows them before anything is opened);
    // they ride along as one more field, and are put back where they live when a merge changes them
    let face = || profiles::current().map(|p| serde_json::json!({ "name": p.name, "picture": p.picture })).unwrap_or(serde_json::Value::Null);
    // A round talks to the host for seconds, and the person can open another profile meanwhile. Every read and
    // write below is of "the profile that is open", so each is refused once that is no longer the one this round
    // began in: otherwise one profile's vaults are read as the other's, sent as the other's, or merged over them.
    let who = profiles::current().map(|p| p.id);
    let same = || if profiles::current().map(|p| p.id) == who { Ok(()) } else { Err(sync::SWITCHED.to_string()) };
    let out = sync::run(&mut st, now(),
        || { same()?; let mut j = serde_json::to_value(wallet::load()?).map_err(|e| e.to_string())?; same()?; j["profile"] = face(); Ok(j) },
        |f| {
            same()?;
            let mut out: R<bool> = Ok(false);
            let mut arrived: Option<serde_json::Value> = None;
            wallet::update(|s| {
                if let Err(e) = same() { out = Err(e); return; }
                let Ok(mut j) = serde_json::to_value(&*s) else { out = Err("the store could not be read for merging".into()); return };
                j["profile"] = face();
                if !f(&mut j) { return; }
                let after = j.get("profile").cloned();
                // what comes back must still be a store: nothing that does not parse is ever saved over a real one
                match serde_json::from_value::<Store>(j) { Ok(n) => { *s = n; out = Ok(true); arrived = after; } Err(e) => out = Err(format!("what arrived from the sync host does not fit this build ({e}); nothing was changed here")) }
            })?;
            if let (Some(a), Some(p)) = (arrived, profiles::current()) {
                if a != face() && a.is_object() {
                    // a name another profile here already has is left as it is: two profiles are never called the same
                    let _ = profiles::update(&p.id, profiles::Changes { name: a["name"].as_str().map(String::from), picture: Some(a["picture"].as_str().map(String::from)), start: None, discreet: None, persona_seed: None })
                        .or_else(|_| { profiles::update(&p.id, profiles::Changes { name: None, picture: Some(a["picture"].as_str().map(String::from)), start: None, discreet: None, persona_seed: None }) });
                }
            }
            out
        }).await?;
    same()?;
    sync::DIRTY.store(false, Relaxed);
    // the picker shows this profile's name and picture without opening it: leave the current ones where it can
    // ask for them, and note what they were, so a face read later is never mistaken for older than this device's
    if let (Some(p), Ok(root)) = (profiles::current(), st.root()) {
        let (f, secret) = (face(), sync::face_secret(&root));
        if sync::face_put(&st.url, &secret, &f).await.is_ok() {
            let _ = profiles::set_face(&p.id, Some(profiles::Face { url: st.url.clone(), secret: hex::encode(secret), synced: sync::face_hash(&f) }));
        }
    }
    // then the files the records name. A computer keeps every file; a phone takes thumbnails, and a whole file when
    // it is opened (attach_fetch). Forty pieces a round is ten megabytes: a long upload carries on at the next tick.
    let mut out = out;
    match sync::files(&st, cfg!(not(any(target_os = "ios", target_os = "android"))), 40, attach::have, attach::read, attach::keep).await {
        Ok(f) => { if st.files_waiting != f.waiting { st.files_waiting = f.waiting; sync::save_state(&st)?; } if f.waiting > 0 { sync::DIRTY.store(true, Relaxed); } out.files = f; }
        Err(e) => return Err(format!("the records are synced; their files are not yet ({e})")),
    }
    Ok(out)
}

#[tauri::command]
fn sync_status() -> R<SyncStatus> { sync_status_now() }

/// Switch sync on for the open profile with this key, or add this key to a profile that already syncs. Either way
/// the key can afterwards bring the profile to a new device, with its PIN.
#[tauri::command]
async fn sync_enable(reader: String, pin: String) -> R<SyncStatus> {
    lockbox::key()?;
    let prof = profiles::current().ok_or("open a profile first")?;
    let pin = zeroize::Zeroizing::new(pin);
    let (card, secret) = block(move || sync_card(&reader, &pin, true)).await?;
    let mut st = match sync::state()? { Some(s) => s, None => sync::State { v: 1, id: hex::encode(lockbox::random::<16>()), root: hex::encode(lockbox::random::<32>()), url: sync_host(), ..Default::default() } };
    sync::save_state(&st)?;
    // What does this key already say about this profile? A NEWER key for it (the profile's key was replaced on
    // another device) is taken up here; anything older, or nothing, is written over with what this device holds.
    let theirs = sync::pointed(&st.url, &secret).await?.into_iter().find(|p| p.id == st.id);
    match theirs {
        Some(p) if p.gen > st.gen => { st.rekey(p.root, p.gen); }
        _ => sync::point(&st.url, &secret, &st.id, Some(sync::Pointed { id: st.id.clone(), root: st.root.clone(), url: st.url.clone(), name: prof.name.clone(), class: prof.class, added: now(), gen: st.gen })).await?,
    }
    st.cards.retain(|c| c.pubkey != card.pubkey); st.cards.push(card);
    sync::save_state(&st)?;
    profiles::set_sync_id(&prof.id, Some(st.id.clone()))?;
    sync_once().await?;
    sync_status_now()
}

/// One sync record on this computer, held against the host it names and the vaults that are here. See `sync_check`.
#[derive(Serialize, Default)]
struct SyncCheck {
    file: String, id: String, matches_profile: bool, host: String,
    /// the first bytes of a hash of the profile's key: enough to tell two records' keys apart, nothing more
    key: String, last: u64, remembered: usize,
    records: usize, rotated: bool, on_host: usize, here: usize, both: usize, only_here: Vec<String>, only_host: Vec<String>, error: String,
}
/// The sync records there are to check in the open profile's folder: the one in use, and any put beside it as
/// `sync-check-<name>.enc` (a record set aside after a restore).
fn sync_check_paths() -> Vec<std::path::PathBuf> {
    let d = lockbox::dir();
    let mut out: Vec<std::path::PathBuf> = std::fs::read_dir(&d).map(|r| r.flatten().map(|e| e.path()).filter(|p| { let n = p.file_name().and_then(|n| n.to_str()).unwrap_or(""); n == "sync.enc" || (n.starts_with("sync-check-") && n.ends_with(".enc")) }).collect()).unwrap_or_default();
    out.sort(); out
}
#[tauri::command]
fn sync_check_files() -> R<Vec<String>> { Ok(sync_check_paths().iter().filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from)).filter(|n| n != "sync.enc").collect()) }
/// What the sync host holds for this profile, beside what is here. It READS: nothing is merged, sent, deleted or
/// written on either side. For deciding, after a restore, whether a sync can be let run again.
#[tauri::command]
async fn sync_check() -> R<Vec<SyncCheck>> {
    lockbox::key()?;
    let who = profiles::current();
    let local = sync::vaults_of(&sync::view(&serde_json::to_value(wallet::load()?).map_err(|e| e.to_string())?));
    let mut out = Vec::new();
    for p in sync_check_paths() {
        let mut c = SyncCheck { file: p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(), here: local.len(), ..Default::default() };
        let st: sync::State = match lockbox::read_sealed(&p, "sync").and_then(|b| b.ok_or_else(|| "it is no longer there".to_string())).and_then(|b| serde_json::from_slice(&b).map_err(|e| format!("it is damaged: {e}"))) {
            Ok(s) => s, Err(e) => { c.error = e; out.push(c); continue }
        };
        c.id = st.id.clone(); c.matches_profile = who.as_ref().and_then(|p| p.sync_id.clone()).map(|i| i == st.id).unwrap_or(false);
        c.host = st.url.clone(); c.last = st.last; c.remembered = sync::vaults_of(&st.base).len();
        c.key = st.root().map(|r| { use bitcoin::hashes::{sha256, Hash}; hex::encode(&sha256::Hash::hash(&r).to_byte_array()[..4]) }).unwrap_or_default();
        match sync::held(&st).await {
            Ok(h) => {
                c.records = h.records; c.rotated = h.rotated; c.on_host = h.vaults.len();
                c.both = local.iter().filter(|(id, _)| h.vaults.iter().any(|(i, _)| i == id)).count();
                c.only_here = local.iter().filter(|(id, _)| !h.vaults.iter().any(|(i, _)| i == id)).map(|(_, n)| n.clone()).collect();
                c.only_host = h.vaults.iter().filter(|(id, _)| !local.iter().any(|(i, _)| i == id)).map(|(_, n)| n.clone()).collect();
            }
            Err(e) => c.error = e,
        }
        out.push(c);
    }
    Ok(out)
}

#[tauri::command]
async fn sync_now() -> R<sync::Outcome> { lockbox::key()?; sync_once().await }

/// The copies of this profile's store kept on this device, and bringing vaults back from one. Bringing back adds the
/// vaults that are missing; it never puts a copy over what is here.
#[tauri::command]
fn store_backups() -> R<Vec<wallet::BackupInfo>> { lockbox::key()?; wallet::backups() }
#[tauri::command]
fn store_backup_bring(file: String, names: Vec<String>) -> R<Store> { lockbox::key()?; wallet::bring_back(&file, &names) }

/// The person's answer when a sync stopped because it would remove vaults from this device. Keep: this device's
/// record of the last sync forgets them, so they count as new here and go back to the host. Otherwise they are let go,
/// for the next sync only.
#[tauri::command]
async fn sync_removal_decide(ids: Vec<String>, keep: bool) -> R<sync::Outcome> {
    lockbox::key()?;
    let mut st = sync::state()?.ok_or("this profile is not syncing on this device")?;
    if keep { sync::forget_in_base(&mut st.base, &ids); st.let_go.retain(|x| !ids.contains(x)); } else { for id in ids { if !st.let_go.contains(&id) { st.let_go.push(id); } } }
    sync::save_state(&st)?;
    sync_once().await
}

/// Called by the window every so often: finish bringing a profile that was fetched with a key, and sync when this
/// device has something to say or has not listened for five minutes. `None`: nothing to do.
#[tauri::command]
async fn sync_tick() -> R<Option<sync::Outcome>> {
    if !lockbox::unlocked() { return Ok(None); }
    let Some(prof) = profiles::current() else { return Ok(None) };
    let adopting = ADOPTING.lock().map_err(|_| "sync lock poisoned".to_string())?.take_if(|(id, _, _)| *id == prof.id);
    if let Some((_, p, card)) = adopting {
        if sync::state()?.is_none() { sync::save_state(&sync::State { v: 1, id: p.id.clone(), root: p.root.clone(), url: p.url.clone(), gen: p.gen, cards: vec![card], ..Default::default() })?; }
        return sync_once().await.map(Some);
    }
    let Some(st) = sync::state()? else { return Ok(None) };
    // the first tick after the app opens always syncs: whatever changed while it was closed, here or elsewhere
    static OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    if OPENED.swap(false, std::sync::atomic::Ordering::Relaxed) { return sync_once().await.map(Some); }
    // nothing to say here and heard from the host recently: one cheap listing says whether another device has written
    if !sync::DIRTY.load(std::sync::atomic::Ordering::Relaxed) && now().saturating_sub(st.last) < 300 && !sync::changed(&st).await? { return Ok(None); }
    sync_once().await.map(Some)
}

/// A device or a key is lost: give the profile a new key. Everything is sealed again under it in a new store, this
/// YubiKey is told the new key, and the old store is emptied. A device that still holds the old key keeps what it
/// already had and gets nothing more. Every other device, and every other key, must be shown one another once:
/// the devices ask for a key, and the keys are added again from a device that has the new one.
#[tauri::command]
async fn sync_rotate(reader: String, pin: String) -> R<SyncStatus> {
    lockbox::key()?;
    let prof = profiles::current().ok_or("open a profile first")?;
    let pin = zeroize::Zeroizing::new(pin);
    let (card, secret) = block(move || sync_card(&reader, &pin, true)).await?;
    // be whole first: everything other devices have said, and every file the host holds that this device lacks
    sync_once().await?;
    let mut st = sync::state()?.ok_or("sync is not on for this profile")?;
    sync::files(&st, true, usize::MAX, attach::have, attach::read, attach::keep).await?;
    let old = st.root.clone();
    let gen = st.gen + 1;
    st.rekey(hex::encode(lockbox::random::<32>()), gen);
    st.retiring = Some(old);
    for c in st.cards.iter_mut() { c.stale = c.pubkey != card.pubkey; }
    if !st.cards.iter().any(|c| c.pubkey == card.pubkey) { st.cards.push(card); }
    sync::save_state(&st)?;
    // the key in hand learns the new one before the old store goes, so there is always a way back in
    sync::point(&st.url, &secret, &st.id, Some(sync::Pointed { id: st.id.clone(), root: st.root.clone(), url: st.url.clone(), name: prof.name.clone(), class: prof.class, added: now(), gen })).await?;
    sync::DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    sync_once().await?;   // empties the old store, fills the new one, starts sending the files
    sync_status_now()
}

/// Take a key off this profile. With the key plugged in and its PIN, the profile is taken out of the key's own
/// pointer, so it can no longer fetch it. Without the key it only leaves this list: a lost key can still fetch
/// the profile until the profile's key is replaced.
#[tauri::command]
async fn sync_remove_card(pubkey: String, reader: Option<String>, pin: Option<String>) -> R<SyncStatus> {
    lockbox::key()?;
    let mut st = sync::state()?.ok_or("sync is not on for this profile")?;
    if let (Some(reader), Some(pin)) = (reader, pin) {
        let pin = zeroize::Zeroizing::new(pin);
        let (card, secret) = block(move || sync_card(&reader, &pin, false)).await?;
        if card.pubkey != pubkey { return Err("that is a different key".into()); }
        sync::point(&st.url, &secret, &st.id, None).await?;
    }
    st.cards.retain(|c| c.pubkey != pubkey);
    sync::save_state(&st)?;
    sync_status_now()
}

/// The picker's question while no profile is open: have the names and pictures of the synced profiles changed on
/// another device? Each is read with its face key alone. A profile whose face was changed HERE and not yet synced
/// is left as it is.
#[tauri::command]
async fn profiles_refresh() -> R<ProfilesView> {
    for p in profiles::index()?.profiles {
        if !p.face_refresh { continue; }   // the person said this profile is not to be asked after while it is closed
        let Some(f) = p.face.clone() else { continue };
        let Some(secret) = hex::decode(&f.secret).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()) else { continue };
        let mine = serde_json::json!({ "name": p.name, "picture": p.picture });
        if sync::face_hash(&mine) != f.synced { continue; }
        let Ok(Some(theirs)) = sync::face_get(&f.url, &secret).await else { continue };
        if theirs == mine || !theirs.is_object() { continue; }
        let pic = Some(theirs["picture"].as_str().map(String::from));
        let done = profiles::update(&p.id, profiles::Changes { name: theirs["name"].as_str().map(String::from), picture: pic.clone(), start: None, discreet: None, persona_seed: None })
            .or_else(|_| profiles::update(&p.id, profiles::Changes { name: None, picture: pic, start: None, discreet: None, persona_seed: None }));
        if let Ok(now) = done { let _ = profiles::set_face(&p.id, Some(profiles::Face { synced: sync::face_hash(&serde_json::json!({ "name": now.name, "picture": now.picture })), ..f })); }
    }
    profiles_view(profiles::Moved::default())
}

/// May the picker ask the host for this profile's name and picture while it is closed? Kept per profile, per device.
#[tauri::command]
fn sync_face_refresh(on: bool) -> R<SyncStatus> {
    let p = profiles::current().ok_or("open a profile first")?;
    profiles::set_face_refresh(&p.id, on)?;
    sync_status_now()
}

/// Stop syncing on THIS device. What is on the host and on other devices stays; the keys can still bring it back.
#[tauri::command]
fn sync_disable() -> R<SyncStatus> {
    lockbox::key()?;
    sync::forget_state()?;
    if let Some(p) = profiles::current() { profiles::set_sync_id(&p.id, None)?; }
    sync_status_now()
}

/// Where a key's pointer is looked for on a device that knows nothing yet: the host the person names, or the usual one.
fn sync_host_or(host: Option<String>) -> R<String> {
    match host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty()) {
        None => Ok(labels::DEFAULT_VSS.to_string()),
        Some(h) if h.starts_with("https://") => Ok(h),
        Some(_) => Err("a sync host is an https:// address".into()),
    }
}

#[derive(Serialize)]
struct SyncFound { id: String, name: String, class: profiles::Class, added: u64, here: bool }

/// The profiles a plugged-in key can bring to this device. No profile needs to be open.
#[tauri::command]
async fn sync_find(reader: String, pin: String, host: Option<String>) -> R<Vec<SyncFound>> {
    let host = sync_host_or(host)?;
    let pin = zeroize::Zeroizing::new(pin);
    let (_, secret) = block(move || sync_card(&reader, &pin, false)).await?;
    let here: Vec<String> = profiles::index()?.profiles.into_iter().filter_map(|p| p.sync_id).collect();
    Ok(sync::pointed(&host, &secret).await?.into_iter().map(|p| SyncFound { here: here.contains(&p.id), id: p.id, name: p.name, class: p.class, added: p.added }).collect())
}

/// Bring one of them here: a new, empty profile under the same name, which fills from the host once it is opened.
#[tauri::command]
async fn sync_adopt(reader: String, pin: String, id: String, host: Option<String>) -> R<profiles::Profile> {
    let host = sync_host_or(host)?;
    let pin = zeroize::Zeroizing::new(pin);
    let (card, secret) = block(move || sync_card(&reader, &pin, false)).await?;
    let p = sync::pointed(&host, &secret).await?.into_iter().find(|p| p.id == id).ok_or("that key no longer carries that profile")?;
    if profiles::index()?.profiles.iter().any(|x| x.sync_id.as_deref() == Some(&p.id)) { return Err("that profile is already on this device".into()); }
    let (name, class) = (p.name.clone(), p.class);
    let made = block(move || {
        if class == profiles::Class::Private { lockbox::mac::presence("bring a private profile to this device")?; }
        profiles::create(&name, class, None, now())
    }).await?;
    profiles::set_sync_id(&made.id, Some(p.id.clone()))?;
    *ADOPTING.lock().map_err(|_| "sync lock poisoned".to_string())? = Some((made.id.clone(), p, card));
    Ok(made)
}

// ---------- setting up a brand-new key ----------

/// Every plugged-in key, looked at with no PIN and nothing written: what state its OpenPGP part is in, and what
/// else the key holds that setting it up will leave alone.
/// Wipe a key's signing part (its OpenPGP applet) under its admin PIN. The vaults keep their record of the key it
/// was — they have lost that cosigner — and this computer forgets the key as set up here.
/// Change one of a card's PINs on its reader's keypad (a class-3 reader): the digits never reach this computer.
#[tauri::command]
async fn card_pin_change_pad(reader: String, serial: u32, admin: bool) -> R<()> {
    block(move || cards::pinpad_change(&reader, serial, if admin { 0x83 } else { 0x81 }).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn card_reset(reader: String, admin_pin: String, serial: u32) -> R<Store> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    block(move || {
        cards::reset_openpgp(&reader, &admin, serial).map_err(|e| e.to_string())?;
        wallet::update(move |s| { s.key_begun.retain(|b| *b != serial); s.key_ready.retain(|_, r| r.serial != serial); })
    }).await
}

/// Is a key this computer remembers as "setup begun" still that way? Its FACTORY key PIN is tried once: if it
/// opens, the key was reset since (fresh again); if not, the key keeps the PINs it was given (begun). A missed try
/// is repaired by the next right PIN, and the verification is forgotten either way.
#[tauri::command]
async fn card_init_resume_check(serial: u32) -> R<String> {
    block(move || keyinit::resume_check(serial)).await
}
/// Forget that a key's setup was begun here: it is to be set up from the start.
#[tauri::command]
async fn key_setup_restart(serial: u32) -> R<Store> {
    block(move || wallet::update(move |s| { s.key_begun.retain(|b| *b != serial); })).await
}

/// What a secret made outside the key looks like before it is written: its words (to record) and its public key.
#[derive(serde::Serialize)]
struct SecretView { words: Option<String>, pubkey: String, endings: Option<Vec<String>> }
#[derive(serde::Deserialize)]
struct SecretSource { kind: String, text: Option<String>, #[serde(default)] words: Option<usize> }
fn entropy_from(src: &SecretSource) -> R<secret::Entropy> {
    let text = src.text.as_deref().unwrap_or("");
    match src.kind.as_str() { "app" => secret::from_app(src.words.unwrap_or(24)), "words" => secret::from_words(text), "dice" => secret::from_dice(text), "hex" => secret::from_hex(text), k => Err(format!("unknown secret source {k}")) }
}
fn secret_from(src: &SecretSource) -> R<secret::Secret> { secret::secret_of(&entropy_from(src)?) }
/// Look at a secret source without touching any key: the words that carry it (so they can be written down first)
/// and the public key the card will have to report. A phrase drawn one word short comes back with its endings.
#[tauri::command]
async fn secret_preview(source: SecretSource) -> R<SecretView> {
    block(move || {
        let text = source.text.as_deref().unwrap_or("");
        if source.kind == "words" && secret::LENGTHS.iter().any(|n| n - 1 == text.split_whitespace().count()) {
            return Ok(SecretView { words: None, pubkey: String::new(), endings: Some(secret::completions(text)?) });
        }
        let e = entropy_from(&source)?;
        let s = secret::secret_of(&e)?;
        Ok(SecretView { words: (source.kind != "words").then(|| secret::words_of(&e)), pubkey: secret::pubkey_of(&s), endings: None })
    }).await
}
/// Write a secret made outside the key into a new key's empty signature slot (the setup walk). Returns the public key.
#[tauri::command]
async fn card_init_key_from(serial: u32, admin_pin: String, source: SecretSource, touch: Option<bool>) -> R<String> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    block(move || { let s = secret_from(&source)?; keyinit::make_key_from(serial, &admin, &s, touch) }).await
}
/// Write a key's words onto ANOTHER card (a spare, or a replacement): the words must reproduce the vault's key, and
/// the card's slot must be empty. Returns the public key, which equals `expect`.
#[tauri::command]
async fn card_import(reader: String, admin_pin: String, words: String, expect: String) -> R<String> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    let words = zeroize::Zeroizing::new(words);
    block(move || {
        let s = secret::secret_of(&secret::from_words(&words)?)?;
        if secret::pubkey_of(&s) != expect.to_lowercase() { return Err("those words are not this key's: the key they carry is a different one. Check them against the page".into()); }
        let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that card is no longer plugged in")?;
        cards::import_empty(&reader, &admin, card.serial, &s, &secret::point_of(&s), None, cards::Slot::Sig).map_err(|e| e.to_string())
    }).await
}

/// What a Nitrokey 3 runs, against the newest release known when this build was made. No network.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[tauri::command]
async fn nk_firmware(serial: u32) -> R<nkfw::Firmware> {
    block(move || nkfw::firmware(serial)).await
}

/// Update a Nitrokey 3's firmware the way Nitrokey's own tool does: fetch the signed release, one touch, flash, back.
/// Progress goes out as `nk-firmware` events; the answer is what the key runs afterwards.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[tauri::command]
async fn nk_firmware_update(app: tauri::AppHandle, serial: u32) -> R<nkfw::Firmware> {
    block(move || { use tauri::Emitter; nkfw::update(serial, &|p| { let _ = app.emit("nk-firmware", &p); }) }).await
}

// A phone has no USB HID path to a Nitrokey's bootloader: the window is told so, in the same words it would say elsewhere.
#[cfg(any(target_os = "ios", target_os = "android"))]
#[tauri::command]
async fn nk_firmware(serial: u32) -> R<serde_json::Value> { let _ = serial; Err("checking a Nitrokey's firmware needs a computer with a USB port".into()) }
#[cfg(any(target_os = "ios", target_os = "android"))]
#[tauri::command]
async fn nk_firmware_update(serial: u32) -> R<serde_json::Value> { let _ = serial; Err("updating a Nitrokey's firmware needs a computer with a USB port".into()) }

#[tauri::command]
async fn card_survey() -> R<Vec<keyinit::Survey>> {
    block(|| keyinit::survey().map_err(|e| e.to_string())).await
}

/// A key held to the phone, read by NFC: the same look as `card_survey`, for a key that is never "plugged in".
#[tauri::command]
async fn card_tap() -> R<keyinit::Survey> {
    if !cfg!(any(target_os = "ios", target_os = "android")) { return Err("a key is read by NFC on the phone; on a computer, plug it in".into()); }
    let r = block(|| keyinit::survey_nfc().map_err(|e| e.to_string())).await;
    if let Err(e) = &r { eprintln!("card_tap: {e}"); }
    r
}

/// A line from the window into the device log (diagnostics on a phone, where the console cannot be seen).
#[tauri::command]
fn ui_note(msg: String) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    { std::thread::spawn(move || { let _ = tauri_plugin_keylink::call::<serde_json::Value>("note", serde_json::json!({ "msg": msg })); }); }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    eprintln!("ui: {msg}");
}

/// Which kind of device this is: the window draws and words itself differently on a phone.
#[tauri::command]
fn platform() -> &'static str { if cfg!(target_os = "ios") { "ios" } else if cfg!(target_os = "android") { "android" } else if cfg!(target_os = "macos") { "macos" } else if cfg!(target_os = "linux") { "linux" } else if cfg!(target_os = "windows") { "windows" } else { "other" } }

/// Why each PIN will not do (or null), said while it is being typed. The same rules are applied again before a write.
#[tauri::command]
fn card_pin_judge(user: String, admin: String, serial: u32) -> (Option<String>, Option<String>) {
    let (user, admin) = (zeroize::Zeroizing::new(user), zeroize::Zeroizing::new(admin));
    (if user.is_empty() { None } else { keyinit::refuse(&user, false, serial) }, if admin.is_empty() { None } else { keyinit::refuse_pair(&user, &admin, serial).1 })
}

#[tauri::command]
async fn card_init_pins(serial: u32, user_pin: String, admin_pin: String, user_done: bool) -> R<keyinit::PinsSet> {
    let (user, admin) = (zeroize::Zeroizing::new(user_pin), zeroize::Zeroizing::new(admin_pin));
    block(move || {
        let done = keyinit::set_pins(serial, &user, &admin, user_done)?;
        if done.admin_done { wallet::update(move |s| { if !s.key_begun.contains(&serial) { s.key_begun.push(serial); } })?; }
        Ok(done)
    }).await
}

#[tauri::command]
async fn card_init_check(serial: u32, user_pin: String, admin_pin: String) -> R<()> {
    let (user, admin) = (zeroize::Zeroizing::new(user_pin), zeroize::Zeroizing::new(admin_pin));
    block(move || keyinit::check_pins(serial, &user, &admin)).await
}

#[tauri::command]
async fn card_init_harden(serial: u32, admin_pin: String, sig_pin_each: bool, otp_off: bool) -> R<keyinit::Hardened> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    block(move || keyinit::harden(serial, &admin, sig_pin_each, otp_off)).await
}

#[tauri::command]
async fn card_init_key(serial: u32, admin_pin: String, touch: Option<bool>) -> R<String> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    block(move || keyinit::make_key(serial, &admin, touch)).await
}

/// The key's first signature, checked. Only then is it remembered as ready, under the name it was given.
#[tauri::command]
async fn card_init_prove(serial: u32, user_pin: String, pubkey: String, name: String, offkey: Option<bool>) -> R<Store> {
    let user = zeroize::Zeroizing::new(user_pin);
    block(move || {
        keyinit::prove(serial, &user, &pubkey)?;
        let t = now();
        wallet::update(move |s| { s.key_begun.retain(|b| *b != serial); s.key_ready.insert(pubkey, wallet::KeyReady { name: name.trim().to_string(), serial, at: t, offkey: offkey.unwrap_or(false) }); })
    }).await
}

#[tauri::command]
fn key_setup_skip(serial: u32) -> R<Store> {
    wallet::update(move |s| { if !s.key_skip.contains(&serial) { s.key_skip.push(serial); } })
}

#[tauri::command]
fn open_url(url: String) -> R<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) { return Err("only web links can be opened".into()); }
    open::that(&url).map_err(|e| format!("could not open the browser: {e}"))?;
    Ok(())
}

#[tauri::command]
fn vault_key_seen(name: String, pubkey: String, serial: u32) -> R<Store> {
    // a restored vault knows its keys only by public key; the first time that card is plugged in, remember its serial
    let mut s = wallet::load()?;
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    let mut changed = false;
    for k in v.keys.iter_mut() { if k.pubkey == pubkey && k.serial == 0 && serial != 0 { k.serial = serial; changed = true; } }
    if changed { wallet::save(&s)?; }
    Ok(s)
}

#[tauri::command]
fn key_form_seen(pubkey: String, form: u8, nfc: bool, firmware: Option<String>) -> R<Store> {
    // one byte per key: the form factor, 0x40 = NFC was asked, 0x80 = the key has NFC
    let t = now();
    wallet::update(move |s| {
        s.forms.insert(pubkey.clone(), (form & 0x0F) | 0x40 | if nfc { 0x80 } else { 0 });
        s.key_first.entry(pubkey.clone()).or_insert(t);   // written ONCE: the first time is the only one that means anything
        match firmware.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) => { s.key_fw.insert(pubkey, f.to_string()); }
            None => {}   // a key that would not say keeps whatever it said last time; it cannot have changed
        }
    })
}

/// When each transaction happened, what it moved, and what that was worth. Separate from the sync so the balance never waits on it.
#[tauri::command]
async fn vault_activity(name: String, history: Vec<(String, i32)>, ccy: String) -> R<activity::Activity> {
    block(move || {
        let started = std::time::Instant::now();
        let idx = wallet::load().ok().and_then(|s| s.vaults.iter().position(|v| v.name == name)).map(|i| i + 1).unwrap_or(0);
        let r = vault_activity_inner(name, history, ccy, &started);
        if let Ok(a) = &r { watch::log(&format!("activity vault {idx}: {} ms, {} rows", started.elapsed().as_millis(), a.rows.len())); }
        r
    }).await
}
/// A timing line for the screen's own phases (numbers and a phase name, nothing of the person's), so a slow overview
/// can be read off the same log as the syncs.
#[tauri::command]
fn perf_log(phase: String, ms: u64, n: u64) -> R<()> {
    let phase: String = phase.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ' ').take(40).collect();
    watch::log(&format!("ui {phase}: {ms} ms, n={n}")); Ok(())
}
fn vault_activity_inner(name: String, history: Vec<(String, i32)>, ccy: String, _started: &std::time::Instant) -> R<activity::Activity> {
    {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let servers = wallet::servers_for(&s, &v.network);
        // our price service goes with our servers; someone running their own names their own, or has none
        let prices = if s.settings.custom { s.settings.prices.clone() } else { activity::PRICES.to_string() };
        // `ccy` is what the screen resolved the setting to ("auto" is worked out from the device there); empty = no fiat
        if !(ccy.is_empty() || (ccy.len() == 3 && ccy.chars().all(|c| c.is_ascii_uppercase()))) { return Err("the currency is a three-letter code".into()); }
        // A node's history is its bookkeeper's ledger, read at the last sync: rows that are facts, priced like every other
        if let Some(n) = &v.node {
            let rows: Vec<activity::Row> = n.events.iter().map(|e| activity::Row { txid: e.id.clone(), time: Some(e.time), net: Some(e.net), fee: if e.fee > 0 { Some(e.fee) } else { None }, quote: None, ins: Vec::new(), outs: Vec::new() }).collect();
            let mut a = activity::priced(&v, rows, activity::Unit::Btc, &ccy, &prices)?;
            // an on-chain event another vault's record also holds is a move between them: the same rule as everywhere
            for e in n.events.iter().filter(|e| !e.txid.is_empty()) {
                let peers: Vec<String> = s.seen.iter().filter(|(nm, seen)| *nm != &v.name && seen.txs.contains_key(&e.txid) && s.vaults.iter().any(|o| &o.name == *nm && o.network == v.network)).map(|(nm, _)| nm.clone()).collect();
                if !peers.is_empty() { a.transfers.insert(e.id.clone(), peers); }
            }
            transfers::record(&v, &mut a, &s);
            return Ok(a);
        }
        // An exchange account's history is its statements: sats in and out, and a buy priced at what it really cost,
        // fee included, rather than at the feed — the one place the app has a true cost basis.
        if let Some(ex) = &v.exchange {
            let mut a = activity::priced(&v, exchange::activity_rows(ex), activity::Unit::Btc, &ccy, &prices)?;
            if !ccy.is_empty() && ccy == ex.ccy {
                let by: std::collections::HashMap<&str, &exchange::ExRow> = ex.rows.iter().map(|r| (r.id.as_str(), r)).collect();
                for r in a.rows.iter_mut() { if let Some(p) = by.get(r.txid.as_str()).and_then(|x| exchange::real_price(x)) { r.quote = Some(activity::Quote { price: p, basis: format!("paid at {}", ex.provider) }); } }
            }
            transfers::record(&v, &mut a, &s);
            return Ok(a);
        }
        // A closed custodial wallet's history is its statement: rows that are facts, priced like every other row.
        if let Some(st) = &v.statement {
            let rows: Vec<activity::Row> = st.rows.iter().map(|r| activity::Row { txid: r.id.clone(), time: Some(r.time), net: Some(r.net), fee: if r.fee > 0 { Some(r.fee) } else { None }, quote: None, ins: Vec::new(), outs: Vec::new() }).collect();
            let mut a = activity::priced(&v, rows, activity::Unit::Btc, &ccy, &prices)?;
            transfers::record(&v, &mut a, &s);
            return Ok(a);
        }
        // A Liquid wallet's history is what the last sync read and unblinded, one vault per asset: L-BTC in sats at
        // bitcoin's price; USDt in its own units at the dollar's rate (one USDt taken as one dollar); any other asset
        // in its units, unpriced. The rows are this asset's alone — the account's other assets have vaults of their own.
        if let Some(l) = &v.liquid {
            let rows: Vec<activity::Row> = l.txs.values().filter(|t| t.moves.contains_key(&l.asset) || (l.is_lbtc() && t.paid_fee)).map(|t| activity::Row {
                txid: t.id.clone(), time: if t.time > 0 { Some(t.time) } else { None },
                net: Some(t.moves.get(&l.asset).copied().unwrap_or(0)), fee: if l.is_lbtc() && t.paid_fee && t.fee > 0 { Some(t.fee) } else { None },
                quote: None, ins: Vec::new(), outs: Vec::new(),
            }).collect();
            let unit = liquid::unit_of(&l.asset);
            let mut a = activity::priced(&v, rows, unit.unwrap_or(activity::Unit::Btc), if unit.is_some() { &ccy } else { "" }, &prices)?;
            a.liquid = liquid::rows(l);
            if !l.server.is_empty() && l.server != liquid::servers().electrum { a.note = Some(format!("Read from {} because our own Liquid node did not answer.", l.server.trim_start_matches("ssl://"))); }
            // only the sats vault goes to the transfer matcher: another asset's units are not sats, and must never be
            // paired with anyone's
            if l.is_lbtc() { transfers::record(&v, &mut a, &s); }
            return Ok(a);
        }
        // A Spark wallet's history comes from an operator, in whole transfers: no inputs, no outputs, no fee of its
        // own, and an id that is Spark's rather than a txid. Priced the same way every other row is.
        if let Some(sp) = &v.spark {
            let id = hex::decode(&sp.identity).map_err(|_| "this vault's Spark key is damaged")?;
            let session = spark_auth::session(sp, &v.network)?;
            let list = spark_auth::read_result(sp, &v.network, spark::history_with(&id, &v.network, session.as_deref()))?;
            let rows: Vec<activity::Row> = list.iter().map(|t| activity::Row {
                txid: t.id.clone(),
                time: if t.at > 0 { Some(t.at as u32) } else { None },
                net: if spark::settled(t.status) { Some(if t.sender.eq_ignore_ascii_case(&sp.identity) && t.receiver.eq_ignore_ascii_case(&sp.identity) { 0 } else if t.direction == "out" { -(t.sats as i64) } else { t.sats as i64 }) } else { None },
                fee: None, quote: None, ins: Vec::new(), outs: Vec::new(),
            }).collect();
            let mut a = activity::priced(&v, rows, activity::Unit::Btc, &ccy, &prices)?;
            // A wallet that holds sats but shows no transfers is not an empty wallet: it is one whose history Spark
            // is withholding (its owner turned on private mode). Said plainly rather than drawn as "nothing here".
            // With the wallet's own key on the card, the session reaches the Lightning service provider too: every
            // transfer still without its description is asked about now, and what comes back is kept with the vault.
            let mut memos = sp.memos.clone();
            // memos kept by an earlier read may be the provider's base64 form: show the words, and file them so once
            let fixed: Vec<(String, String)> = memos.iter().filter_map(|(id, m)| { let p = spark_ssp::plain(m); (p != *m).then(|| (id.clone(), p)) }).collect();
            if !fixed.is_empty() {
                for (id, p) in &fixed { memos.insert(id.clone(), p.clone()); }
                if let Ok(mut fresh) = wallet::load() {
                    if let Some(fsp) = fresh.vaults.iter_mut().find(|x| x.name == v.name).and_then(|x| x.spark.as_mut()) { for (id, p) in &fixed { fsp.memos.insert(id.clone(), p.clone()); } let _ = wallet::save(&fresh); }
                }
            }
            if let Some(token) = session.as_ref().and_then(|s| s.lightning.as_ref()) {
                let want: Vec<String> = list.iter().filter(|t| !memos.contains_key(&t.id)).map(|t| t.id.clone()).collect();
                if !want.is_empty() {
                    match spark_ssp::memos(token, &want) {
                        Ok(found) if !found.is_empty() => {
                            for m in &found { memos.insert(m.id.clone(), m.text.clone()); }
                            if let Ok(mut fresh) = wallet::load() {   // fresh: do not overwrite concurrent edits
                                if let Some(fsp) = fresh.vaults.iter_mut().find(|x| x.name == v.name).and_then(|x| x.spark.as_mut()) { for m in &found { fsp.memos.insert(m.id.clone(), m.text.clone()); } let _ = wallet::save(&fresh); }
                            }
                        }
                        Ok(_) => {}
                        Err(e) => { a.note = Some(format!("The Lightning descriptions could not be read this time: {e}")); }
                    }
                }
            }
            a.spark = list.into_iter().map(|mut t| { if let Some(m) = memos.get(&t.id) { t.memo = m.clone(); } t }).collect();
            if a.rows.is_empty() { a.note = Some("Spark returned no transfers. This can mean no history, or that read access is unavailable; an empty response alone does not distinguish them.".into()); }
            // The rows are what the operator lists; the balance is what it holds. The two must agree, and when they do
            // not the difference is said as a number to trace — never drawn as a holding below zero, never rounded
            // away. Sats the operator holds with no transfer bringing them in are most often an on-chain deposit
            // claimed the older way, as a tree cut straight from the coin, which Spark keeps as leaves but not as a
            // transfer. Sats gone with no transfer taking them out have no honest story at all, and are said so.
            else if let Ok(held) = spark::balance_with(&id, &v.network, session.as_deref()) {
                let listed: i64 = a.rows.iter().filter_map(|r| r.net).sum();
                let gap = held as i64 - listed;
                if gap != 0 {
                    let line = format!("Spark holds {} sats for this wallet; the completed transfers it lists sum to {}{} sats. {} sats {} — a row the operator does not have.",
                        sats_text(held), if listed < 0 { "\u{2212}" } else { "" }, sats_text(listed.unsigned_abs()), sats_text(gap.unsigned_abs()),
                        if gap > 0 { "are in the wallet without a transfer that brought them in (most often an on-chain deposit claimed as a new tree, which Spark records as leaves, not as a transfer)" } else { "left the wallet without a transfer that took them out" });
                    a.note = Some(match a.note.take() { Some(n) => format!("{n} {line}"), None => line });
                }
            }
            transfers::record(&v, &mut a, &s);
            return Ok(a);
        }
        let mut a = activity::build(&v, &servers, &history, &ccy, &prices)?;
        // a transaction this person's other vault also holds is a transfer between the two (the watcher records every
        // vault's transactions each minute, so this needs no request of its own)
        for (txid, _) in &history {
            let peers: Vec<String> = s.seen.iter().filter(|(n, seen)| *n != &v.name && seen.txs.contains_key(txid) && s.vaults.iter().any(|o| &o.name == *n && o.network == v.network)).map(|(n, _)| n.clone()).collect();
            if !peers.is_empty() { a.transfers.insert(txid.clone(), peers); }
        }
        let t = std::time::Instant::now();
        transfers::record(&v, &mut a, &s);
        if t.elapsed().as_millis() > 200 { watch::log(&format!("activity: transfer matching {} ms for {} rows", t.elapsed().as_millis(), a.rows.len())); }
        Ok(a)
    }
}

#[tauri::command]
fn transfer_links() -> R<transfers::View> { Ok(transfers::view(&wallet::load()?)) }
#[tauri::command]
fn transfer_answer(key:String, yes:bool) -> R<Store> { transfers::answer(&key,yes) }
#[tauri::command]
fn transfer_unanswer(key:String) -> R<Store> { transfers::unanswer(&key) }

// ---------- the address book ----------
/// Save a destination, or rename the one already saved for that address. The address is checked against the network first.
#[tauri::command]
fn contact_save(name: String, address: String, network: String) -> R<Store> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 { return Err("give it a name of up to 60 characters".into()); }
    let address = wallet::checked_address(&address, &network)?;
    wallet::update(move |s| match s.contacts.iter_mut().find(|c| c.address == address && c.network == network) {
        Some(c) => c.name = name,
        None => s.contacts.push(wallet::Contact { name, address, network, added: now(), used: 0, last_used: 0 }),
    })
}

#[tauri::command]
fn contact_delete(address: String, network: String) -> R<Store> {
    wallet::update(move |s| s.contacts.retain(|c| !(c.address == address && c.network == network)))
}

/// A payment to a saved address went out: count it, so the book can say how often that address has been used.
#[tauri::command]
fn contact_used(address: String, network: String) -> R<Store> {
    wallet::update(move |s| if let Some(c) = s.contacts.iter_mut().find(|c| c.address == address && c.network == network) { c.used += 1; c.last_used = now(); })
}

/// A fresh address of one of this person's OWN vaults: the way to pay yourself without ever reusing an address.
#[tauri::command]
fn vault_receive_address(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    wallet::address_at(v, if wallet::rotates(v) { v.next } else { 0 })
}

#[derive(Serialize)]
struct NodeStatus { electrum: String, height: u32, ms: u128, ours: bool }

/// Does the Electrum server for this network answer right now, and how fast? Opens a fresh connection on purpose:
/// a light that stays green on a cached answer is worse than no light.
#[tauri::command]
async fn node_status(network: String) -> R<NodeStatus> {
    block(move || {
        let s = wallet::load()?;
        let servers = wallet::servers_for(&s, &network);
        let ours = servers.electrum == chain::defaults(wallet::network_of(&network)).electrum;
        let t = std::time::Instant::now();
        let height = chain::height_fresh(&servers)?;
        Ok(NodeStatus { electrum: servers.electrum, height, ms: t.elapsed().as_millis(), ours })
    }).await
}

#[tauri::command]
fn device_locale() -> activity::Device { activity::device() }

/// One transaction in full: decoded inputs and outputs, which are this vault's, which keys signed, the fee, and whether the
/// node PROVED it is in its block. `height` is what the history said (0 = unconfirmed).
#[tauri::command]
async fn tx_detail(name: String, txid: String, height: i32) -> R<activity::Detail> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        if v.spark.is_some() { return Err("Spark transfers are off-chain; their details come from the Spark activity list".into()); }
        if v.liquid.is_some() { return Err("a Liquid transaction's details come from the Liquid activity list".into()); }
        let mut d = activity::detail(&v, &wallet::servers_for(&s, &v.network), &txid, height)?;
        mark_peers(&s, &v, &mut d);
        Ok(d)
    }).await
}

/// This person's OTHER vaults on the same network, by name: an address of theirs → (vault, position there).
/// Used to say that a transaction is a transfer between two of their vaults, and to link each end to the other.
fn peer_tables(s: &wallet::Store, v: &Vault) -> Vec<(String, Box<dyn Fn(&bitcoin::ScriptBuf) -> Option<u32>>)> {
    s.vaults.iter().filter(|o| o.name != v.name && o.network == v.network)
        .filter_map(|o| wallet::ours_table(o).ok().map(|f| (o.name.clone(), Box::new(f) as Box<dyn Fn(&bitcoin::ScriptBuf) -> Option<u32>>))).collect()
}
fn mark_peers(s: &wallet::Store, v: &Vault, d: &mut activity::Detail) {
    use std::str::FromStr;
    let tables = peer_tables(s, v);
    let owner = |a: &Option<String>| -> Option<(String, u32)> {
        let spk = bitcoin::Address::from_str(a.as_deref()?).ok()?.assume_checked().script_pubkey();
        tables.iter().find_map(|(n, f)| f(&spk).map(|i| (n.clone(), i)))
    };
    for i in d.inputs.iter_mut().filter(|i| i.ours.is_none()) { i.peer = owner(&i.address); }
    for o in d.outputs.iter_mut().filter(|o| o.ours.is_none()) { o.peer = owner(&o.address); }
    let mut peers: Vec<String> = d.inputs.iter().filter_map(|i| i.peer.as_ref().map(|p| p.0.clone())).chain(d.outputs.iter().filter_map(|o| o.peer.as_ref().map(|p| p.0.clone()))).collect();
    // and any other vault whose own record already holds this transaction
    for (n, seen) in &s.seen { if n != &v.name && seen.txs.contains_key(&d.txid) && s.vaults.iter().any(|o| &o.name == n && o.network == v.network) { peers.push(n.clone()); } }
    peers.sort(); peers.dedup(); d.peers = peers;
}

#[tauri::command]
fn store_get() -> Result<Store, String> {
    let s = wallet::load()?;
    net::seed(s.settings.offline);   // the window asks for the store on every start and after every unlock
    Ok(s)
}

const COST_METHODS: [&str; 3] = ["utxo", "fifo", "average"];

/// How the cost of what leaves a vault is found. It belongs to the TAXPAYER, so it is set once for the app.
#[tauri::command]
fn cost_method_set(method: String) -> R<Store> {
    if !COST_METHODS.contains(&method.as_str()) { return Err(format!("{method:?} is not a method this app computes")); }
    wallet::update(|s| s.settings.cost_method = method)
}

/// A vault that belongs to a different taxpayer — a company's, a client's — may follow that taxpayer's method.
/// None puts it back on the app's.
#[tauri::command]
fn vault_cost_method(name: String, method: Option<String>) -> R<Store> {
    if let Some(m) = &method { if !COST_METHODS.contains(&m.as_str()) { return Err(format!("{m:?} is not a method this app computes")); } }
    let mut s = wallet::load()?;
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    v.cost_method = method;
    wallet::save(&s)?;
    Ok(s)
}

/// How often each vault should be proved recoverable from its cards. 0 means never ask.
#[tauri::command]
fn drill_every(days: u32) -> R<Store> {
    if days > 3650 { return Err("that is longer than ten years".into()); }
    wallet::update(|s| s.settings.drill_days = days)
}

/// Work offline, or stop. Everything the app would send is refused while this is on (net.rs is the one gate), and the
/// setting is written down so quitting and opening again does not quietly put the app back on the network.
#[tauri::command]
fn net_offline(on: bool) -> R<Store> {
    let s = wallet::update(|s| s.settings.offline = on)?;
    net::seed(on);
    Ok(s)
}

#[derive(Deserialize)]
struct NewKey { name: String, serial: u32, pubkey: String }

fn fresh_chain_code() -> String {
    use bitcoin::secp256k1::rand::RngCore;
    let mut cc = [0u8; 32];
    bitcoin::secp256k1::rand::rngs::OsRng.fill_bytes(&mut cc);
    hex::encode(cc)
}

#[tauri::command]
fn vault_create(name: String, threshold: usize, keys: Vec<NewKey>, rotating: Option<bool>, network: Option<String>) -> R<Vault> {
    let mut s = wallet::load()?;
    if let Some(n) = network { if n != "mainnet" && n != "signet" { return Err("network must be mainnet or signet".into()); } s.settings.network = n; }
    if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
    if threshold < 1 || threshold > keys.len() || keys.len() > 15 { return Err("threshold must be between 1 and the number of keys, and at most 15 keys".into()); }
    let pubs: Vec<String> = keys.iter().map(|k| k.pubkey.to_lowercase()).collect();
    let descriptor = wallet::descriptor_for(threshold, &pubs)?;
    let network = wallet::network_of(&s.settings.network);
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name, network: s.settings.network.clone(), threshold,
        keys: keys.into_iter().map(|k| wallet::KeyRef { name: k.name, serial: k.serial, pubkey: k.pubkey.to_lowercase(), device: None }).collect(),
        descriptor, address: String::new(), created: now(),
        chain_code: if rotating.unwrap_or(true) { Some(fresh_chain_code()) } else { None }, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
    v.address = wallet::address_at(&v, 0)?;
    let _ = network;
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

#[derive(Serialize)]
struct Parsed { threshold: usize, keys: Vec<String>, descriptor: String, address: String, rotating: bool,
    /// extended keys held by other signers: each with the fingerprint and path a hardware signer matches on
    #[serde(default)] ext: Option<Vec<wallet::ExtKey>>, #[serde(default)] kind: String , #[serde(default)] name: Option<String>}

/// Text that names extended keys goes the faithful way (miniscript, as written); anything else is a card vault's own
/// line. Decided by what is IN the text, because a card vault's recovery line ends in ` cc=…`, which is not
/// descriptor syntax and must not be sent where it would be refused.
fn names_extended_keys(text: &str) -> bool {
    let t = text.split(" cc=").next().unwrap_or(text);
    ["xpub", "tpub", "ypub", "zpub", "Ypub", "Zpub", "vpub", "upub"].iter().any(|p| t.contains(p)) || t.contains('[')
}
fn ext_for_this_network(text: &str, network: &str) -> R<wallet::ExtInfo> {
    let info = wallet::ext_parse(text)?.ok_or("that descriptor names no extended keys")?;
    if info.network != network {
        return Err(format!("this is a {} descriptor and the app is on {} just now: each network keeps its own vaults. Switch networks in App settings, then paste it again", info.network, network));
    }
    Ok(info)
}

#[tauri::command]
fn descriptor_parse(text: String) -> R<Parsed> {
    let s = wallet::load()?;
    // a descriptor backed up as UR (Sparrow's QR, a metal plate): decoded to its text, then checked like any other
    // shares of a split recovery line (SSKR): rebuilt first, when enough are in; what they rebuild is then read as any line is
    let text = if sskrdesc::is_share(&text) { sskrdesc::join(&text)?.text } else { text };
    let (text, ur_name) = if urdesc::is_ur(&text) { let d = urdesc::decode(&text)?; (urdesc::as_wallet(&d.descriptor), d.name) } else { (text, None) };
    if names_extended_keys(&text) {
        // what a wallet exported, read as the descriptor it means: a Coldcard multisig file, a JSON, two chains, one key
        let text = wallet::normalise_import(&text)?;
        let info = ext_for_this_network(&text, &s.settings.network)?;
        let mut v = ext_vault(String::new(), &info, &[]);
        v.address = wallet::address_at(&v, 0)?;
        return Ok(Parsed { threshold: info.threshold, keys: info.keys.iter().map(|k| format!("[{}/{}]{}", k.fingerprint, k.path.trim_start_matches("m/"), k.xpub)).collect(),
            descriptor: info.descriptor.clone(), address: v.address, rotating: true, ext: Some(info.keys.clone()), kind: info.kind.clone(), name: ur_name });
    }
    let (desc_text, cc) = wallet::split_recovery(&text);
    let (threshold, keys) = wallet::keys_of(&desc_text)?;
    let descriptor = wallet::descriptor_for(threshold, &keys)?;
    let tmp = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name: String::new(), network: s.settings.network.clone(), threshold, keys: keys.iter().map(|k| wallet::KeyRef { name: String::new(), serial: 0, pubkey: k.clone(), device: None }).collect(),
        descriptor: descriptor.clone(), address: String::new(), created: 0, chain_code: cc.clone(), next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
    let address = wallet::address_at(&tmp, 0)?;
    Ok(Parsed { threshold, keys, descriptor: wallet::recovery_line(&tmp), address, rotating: cc.is_some(), ext: None, kind: "cards".into(), name: ur_name })
}

/// A Muun wallet, WATCHED. The kit's two keys are decrypted here, the account xpubs at `m/1h/1h` are taken from
/// them, and the private halves go out of scope with this function: what the vault keeps cannot spend a satoshi.
///
/// The salt always comes from the SECOND key — the same salt was used for both, but Muun's older format left it out
/// of the first one (their `keys_generator.go` says exactly this).
#[tauri::command]
fn muun_restore(name: String, key1: String, key2: String, code: String, expect: Option<String>, names: Vec<String>) -> R<Vault> {
    use bitcoin::bip32::{ChildNumber, Xpub};
    let _ = names;
    let mut s = wallet::load()?;
    if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
    let net = wallet::network_of(&s.settings.network);
    let (k1, k2) = (muun::decode(&key1)?, muun::decode(&key2)?);
    let unlock = muun::code_key(&code, k2.salt.or(k1.salt))?;
    let secp = bitcoin::secp256k1::Secp256k1::new();
    // Muun's two keys do NOT arrive at the same depth. Their own tool says so in one line:
    //     decryptedKeys[0].Key.Path = "m/1'/1'"   // a little adjustment for legacy users
    // The owner's key is ALREADY the account key; Muun's is a master that still needs m/1h/1h. Deriving both the
    // same way sends one of them a level too deep, and the wallet then watches addresses that do not exist —
    // which is exactly what happened on Piers's kit (2026-09-24): no transactions, and a fingerprint that missed.
    //
    // So the kit's own descriptors decide it. Each key is taken both ways, and the reading whose fingerprint the kit
    // names is the right one. That check IS the proof the recovery code was right, so it is not guesswork either way.
    let both = |k: &muun::KitKey| -> Result<[(String, String); 2], String> {
        use bitcoin::bip32::{ChildNumber, Xpub};
        let (xpriv, _) = muun::decrypt(k, unlock, net)?;
        let path = [ChildNumber::from_hardened_idx(1).map_err(|e| e.to_string())?, ChildNumber::from_hardened_idx(1).map_err(|e| e.to_string())?];
        let lower = xpriv.derive_priv(&secp, &path).map_err(|e| e.to_string())?;
        Ok([(Xpub::from_priv(&secp, &xpriv).to_string(), xpriv.fingerprint(&secp).to_string()),
            (Xpub::from_priv(&secp, &lower).to_string(), lower.fingerprint(&secp).to_string())])
    };
    let (a, b) = (both(&k1)?, both(&k2)?);
    let named: Vec<String> = expect.as_deref().map(str::trim).filter(|l| !l.is_empty())
        .map(|line| line.to_lowercase().as_bytes().windows(8)
            .filter(|w| w.iter().all(|c| c.is_ascii_hexdigit()))
            .map(|w| String::from_utf8_lossy(w).to_string()).collect())
        .unwrap_or_default();
    let pick = |v: &[(String, String); 2], fallback: usize| -> Result<(String, String), String> {
        if named.is_empty() { return Ok(v[fallback].clone()); }
        v.iter().find(|(_, fp)| named.contains(fp)).cloned()
            .ok_or_else(|| format!("that recovery code does not match this kit: it unlocked a key whose fingerprint is {} (or {} one level down), and the line you pasted names neither. Check the code character by character. Nothing was saved.", v[0].1, v[1].1))
    };
    // without a line to check against, fall back to what Muun's own tool assumes: the owner's key is the account
    // key already, Muun's is a master
    let (user, fp_user) = pick(&a, 0)?;
    let (cosign, fp_cosign) = pick(&b, 1)?;
    let m = wallet::Muun { user, cosign, birthday: k2.birthday.max(k1.birthday), fp_user, fp_cosign };
    if m.user == m.cosign { return Err("both of those are the same key — a kit has two different ones".into()); }
    if let Some(v) = s.vaults.iter().find(|v| v.muun.as_ref().map(|o| o.user == m.user).unwrap_or(false)) {
        return Err(format!("this Muun wallet is already here, as '{}'", v.name));
    }
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: Some(m), liquid: None, statement: None, node: None, name, network: s.settings.network.clone(), threshold: 2,
        keys: Vec::new(), descriptor: String::new(), address: String::new(), created: now(), chain_code: None,
        next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(),
        notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0,
        seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
    v.address = wallet::address_at(&v, 0)?;
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

/// A wallet watched from ONE extended key — what most wallets offer when they say "export xpub".
///
/// An account key does not say which kind of address it is for. `ypub`/`zpub` do (SLIP-132) and are believed; a
/// plain `xpub` does not, and wallets export a plain one for legacy, wrapped segwit, native segwit and taproot
/// alike. Guessing one would show a confidently wrong balance, so a plain key is watched for ALL FOUR at once —
/// the same answer a Muun wallet needed. Nothing here can spend it.
#[tauri::command]
fn xpub_restore(name: String, text: String, names: Vec<String>) -> R<Vault> {
    let _ = names;
    let mut s = wallet::load()?;
    if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
    let raw = text.trim();
    let key = signers::standard_xpub(raw)?;
    let said = match &raw[..4.min(raw.len())] {
        "zpub" | "vpub" => "zpub", "ypub" | "upub" => "ypub", _ => "",
    }.to_string();
    let kinds: Vec<String> = match said.as_str() {
        "zpub" => vec!["wpkh".into()],
        "ypub" => vec!["shwpkh".into()],
        _ => vec!["pkh".into(), "shwpkh".into(), "wpkh".into(), "tr".into()],
    };
    use std::str::FromStr;
    let x = bitcoin::bip32::Xpub::from_str(&key).map_err(|e| e.to_string())?;
    let network = if x.network == bitcoin::NetworkKind::Main { "mainnet" } else { "signet" };
    if network != s.settings.network { return Err(format!("that key is for {network}, and this app is set to {}", s.settings.network)); }
    if let Some(v) = s.vaults.iter().find(|v| v.watch.as_ref().map(|w| w.key == key).unwrap_or(false)) {
        return Err(format!("this key is already here, as '{}'", v.name));
    }
    // What the key IS, said back: a wallet that exports the wrong node is the commonest way this ends in silence.
    // depth 3 is an account key (m/purpose'/coin'/account'), which is what a watch-only export should be; depth 0 is
    // a master, whose only reachable addresses are m/0/i and m/1/i.
    if x.depth == 0 {
        return Err("that is a MASTER key, not an account key. Hardened levels cannot be derived from a public key, so this app could only watch m/0/i — almost certainly not where your wallet keeps its coins. Export the account key (what a wallet calls its watch-only or xpub export).".into());
    }
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: Some(wallet::Watch { key, kinds, said, sp: None }), spark: None, muun: None, liquid: None, statement: None, node: None, name,
        network: network.to_string(), threshold: 1, keys: Vec::new(), descriptor: String::new(), address: String::new(),
        created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
        labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
        more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
    v.address = wallet::address_at(&v, 0)?;
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

/// A Spark wallet, WATCHED — Wallet of Satoshi's self-custody mode and anything else built on Spark. All it takes is
/// the wallet's own `spark1…` address: its figures are then Spark's word, not the chain's, which the screens say.
#[tauri::command]
async fn spark_restore(name: String, address: String) -> R<Vault> {
    block(move || {
        let mut s = wallet::load()?;
        if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
        let (id, network) = spark::identity_of(&address)?;
        if network != s.settings.network { return Err(format!("that address is a {network} Spark wallet, and this app is set to {}", s.settings.network)); }
        let identity = hex::encode(&id);
        if let Some(v) = s.vaults.iter().find(|v| v.spark.as_ref().map(|x| x.identity == identity).unwrap_or(false)) {
            return Err(format!("this Spark wallet is already here, as '{}'", v.name));
        }
        // Asked once here so a wallet that cannot be read says so now, rather than looking empty later. A wallet with
        // privacy on answers EMPTY to both questions, not with an error — the operators gate the balance (query_nodes)
        // and the transfers alike on HasReadAccessToWallet — so "nothing" cannot be told from "withheld" by asking.
        // Proved 2026-09-25: a Wallet of Satoshi wallet holding 6.86M sats, and having just SENT a transfer we could
        // see from the other end, read as 0 sats and no transfers. So an empty answer is refused with both readings.
        let balance = spark::balance(&id, &network)?;
        let (list, _) = spark::transfers(&id, &network, 1, 0)?;
        if list.is_empty() {
            return Err(if balance > 0 { "Spark will not list this wallet's transfers — its privacy setting is on. The balance can be read but the history cannot, so there is nothing here to account with.".into() }
                else { "Spark shows nothing under this address: no balance and no transfers. That is what an EMPTY wallet looks like — and also exactly what a wallet with its privacy setting on looks like, since a private wallet answers with nothing rather than with a refusal. If you know this wallet holds sats, its privacy setting is on (Wallet of Satoshi's wallets are), and authenticated reader enrolment can grant access without turning privacy off.".into() });
        }
        let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: Some(wallet::Spark { address: address.trim().to_string(), identity, reader_pubkey: String::new(), reader_card: String::new(), authenticated: false, memos: Default::default(), owner_card: String::new(), owner_slot: None }), muun: None, liquid: None, statement: None, node: None,
            name, network, threshold: 1, keys: Vec::new(), descriptor: String::new(), address: address.trim().to_string(),
            created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
            labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
            more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None,
            // a Spark wallet has no coins to identify, so the method that counts the coins actually spent cannot
            // apply to it; it counts first in, first out, and the screen says which
            cost_method: Some("fifo".into()), entity: None, exchange: None };
        v.address = v.spark.as_ref().unwrap().address.clone();
        s.vaults.push(v.clone());
        wallet::save(&s)?;
        Ok(v)
    }).await
}

/// A Spark wallet watched from its SEED WORDS, for an app that shows no Spark code (Wallet of Satoshi shows only
/// Lightning and on-chain). The words are used for one derivation and dropped; the vault keeps the identity public
/// key and the address made from it — the same rule as a Muun recovery code. Mainnet wallets default to account 1,
/// older SDK builds to 0, so both are tried and Spark itself says which one is a wallet with anything in it.
#[tauri::command]
async fn spark_restore_words(name: String, words: String) -> R<Vault> {
    let words = zeroize::Zeroizing::new(words);
    block(move || {
        let s = wallet::load()?;
        if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
        let network = s.settings.network.clone();
        // Balances first, for both accounts: they are quick from every operator, and a wallet holding sats is decided
        // by that alone. Only a wallet that is empty on both is asked for its transfers — a slow question — and a
        // failure to answer THAT is reported as not knowing, never as the wallet not being there.
        // 1 then 0 are the defaults (mainnet and the SDK's own); a few more cost one quick balance question each,
        // and a wallet that chose its own account number is found rather than declared absent
        let ids: Vec<(u32, Vec<u8>)> = [1u32, 0, 2, 3, 4, 5].iter().map(|&a| spark::identity_from_words(&words, a).map(|id| (a, id))).collect::<Result<_, _>>()?;
        let mut chosen: Option<(u32, Vec<u8>)> = None;
        let mut seen = Vec::new();
        for (account, id) in &ids {
            let balance = spark::balance(id, &network)?;
            seen.push(format!("account {account}: {balance} sats"));
            if balance > 0 { chosen = Some((*account, id.clone())); break; }
        }
        if chosen.is_none() {
            for (account, id) in ids.iter().take(2) {   // transfers are slow: only the two defaults are asked
                match spark::transfers(id, &network, 1, 0) {
                    Ok((list, _)) if !list.is_empty() => { chosen = Some((*account, id.clone())); break; }
                    Ok(_) => seen.push(format!("account {account}: no transfers")),
                    Err(e) => seen.push(format!("account {account}: transfers could not be read ({e})")),
                }
            }
        }
        drop(words);
        let (account, id) = chosen.ok_or_else(|| format!("those words derive a Spark identity, but Spark has nothing under it on either account ({}). The wallet may be private, empty, or use another derivation scheme. Use “Gate this wallet with a YubiKey” for authenticated discovery.", seen.join("; ")))?;
        let _ = account;
        let address = spark::address_of(&id, &network)?;
        spark_vault(s, name, address, hex::encode(&id), network)
    }).await
}

#[tauri::command]
fn seed_wordlist() -> Vec<&'static str> { spark::wordlist() }
#[tauri::command]
fn seed_check(words: String) -> R<usize> { use zeroize::Zeroize; let r = spark::words_check(&words); let mut w = words; w.zeroize(); r }

/// The vault a Spark identity makes, whichever way the identity was found.
fn spark_vault(mut s: Store, name: String, address: String, identity: String, network: String) -> R<Vault> {
    if let Some(v) = s.vaults.iter().find(|v| v.spark.as_ref().map(|x| x.identity == identity).unwrap_or(false)) {
        return Err(format!("this Spark wallet is already here, as '{}'", v.name));
    }
    let v = new_spark_vault(name, wallet::Spark { address, identity, reader_pubkey: String::new(), reader_card: String::new(), authenticated: false, memos: Default::default(), owner_card: String::new(), owner_slot: None }, network);
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

// ---------- a key's card: shown after the person proves presence ----------

/// What a key's card holds — where it is kept, photos of it, notes on who knows — is a map to the custody, so it is
/// shown only after Touch ID (or the Mac's password), or after one of this vault's keys signs a fresh random digest
/// with its PIN and touch: proof the key is in hand, not just its name known. Everything is sealed on disk already;
/// this is about the screen, in a room. Returns when the proof lapses (ten minutes), for the window's own clock.
#[tauri::command]
async fn key_card_open(name: Option<String>, reader: Option<String>, pin: Option<String>) -> R<u64> {
    let pin = pin.map(zeroize::Zeroizing::new);
    block(move || {
        let s = wallet::load()?;
        // a vault's card asks for one of ITS keys; the Locations screen, which spans vaults, for any key kept here
        let mine: Vec<&wallet::Vault> = match &name { Some(n) => vec![s.vaults.iter().find(|v| &v.name == n).ok_or("no such vault")?], None => s.vaults.iter().collect() };
        match (reader, pin) {
            (Some(reader), Some(pin)) => {
                use std::str::FromStr;
                let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
                let pub_hex = card.pubkey.ok_or("this key has no signing key")?;
                if !mine.iter().any(|v| v.keys.iter().any(|k| k.pubkey == pub_hex)) { return Err(if name.is_some() { "that is not one of this vault's keys" } else { "that key is not in any vault here" }.into()); }
                let digest: [u8; 32] = lockbox::random();
                let (r, sg) = cards::sign_digest(&reader, &pin, &digest).map_err(|e| e.to_string())?;
                let mut compact = [0u8; 64]; compact[..32].copy_from_slice(&r); compact[32..].copy_from_slice(&sg);
                let secp = bitcoin::secp256k1::Secp256k1::verification_only();
                let sig = bitcoin::secp256k1::ecdsa::Signature::from_compact(&compact).map_err(|_| "the key's signature could not be read")?;
                let pk = bitcoin::secp256k1::PublicKey::from_str(&pub_hex).map_err(|_| "this key's public key is damaged")?;
                secp.verify_ecdsa(&bitcoin::secp256k1::Message::from_digest(digest), &sig, &pk).map_err(|_| "the key did not prove itself: its signature does not match its public key")?;
            }
            _ => { if lockbox::mac::PRESENCE.is_none() { return Err("nothing on this computer can vouch for you: use one of the keys, its PIN and a touch".into()); } lockbox::mac::presence("show this key's card")? }
        }
        Ok(now() + 600)
    }).await
}

// ---------- places keys are kept ----------

/// Save a place: new when `id` is empty, else the one it names. Words are the person's; the position is optional.
#[tauri::command]
fn place_save(id: String, name: String, note: String, place: String, lat: Option<f64>, lon: Option<f64>) -> R<Store> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 { return Err("give the place a name of up to 60 characters".into()); }
    if let (Some(a), Some(o)) = (lat, lon) { if !(-90.0..=90.0).contains(&a) || !(-180.0..=180.0).contains(&o) { return Err("that is not a position on Earth".into()); } }
    let t = now();
    wallet::update(|s| {
        if let Some(p) = s.places.iter_mut().find(|p| p.id == id) { p.name = name.clone(); p.note = note.chars().take(2000).collect(); p.place = place.chars().take(200).collect(); p.lat = lat; p.lon = lon; }
        else { s.places.push(wallet::Place { id: hex::encode(&lockbox::random::<8>()), name: name.clone(), note: note.chars().take(2000).collect(), place: place.chars().take(200).collect(), lat, lon, added: t }); }
    })
}
/// Forget a place. The keys kept there are not touched; they simply have no place recorded any more.
#[tauri::command]
fn place_delete(id: String) -> R<Store> {
    wallet::update(|s| { s.places.retain(|p| p.id != id); s.key_place.retain(|_, v| v != &id); })
}
/// Where a key is kept — by public key, since one key may sign for several vaults and is kept in one place.
#[tauri::command]
fn key_place_set(pubkey: String, place: Option<String>) -> R<Store> {
    wallet::update(|s| match place { Some(id) if s.places.iter().any(|p| p.id == id) => { s.key_place.insert(pubkey, id); } _ => { s.key_place.remove(&pubkey); } })
}

// ---------- an exchange account, from the statements the exchange gives (exchange.rs) ----------

static EX_PENDING: std::sync::Mutex<Option<exchange::Exchange>> = std::sync::Mutex::new(None);
/// The files are chosen here and read here — CSVs, or the zips an exchange hands out — and the reading is held for
/// the import that follows; nothing is kept until then. Against a vault already here (`existing`), the preview says
/// how many rows are new.
#[tauri::command]
fn exchange_pick_preview(existing: Option<String>) -> R<exchange::Preview> {
    let paths = files::FileDialog::new().set_title("Choose the exchange's export (CSV, or the zip it gave)").add_filter("Statements", &["csv", "zip", "txt"]).pick_files().ok_or("cancelled")?;
    let mut files = Vec::new();
    for p in paths {
        let bytes = std::fs::read(&p).map_err(|e| format!("{} could not be read: {e}", p.display()))?;
        if bytes.len() > 64 << 20 { return Err(format!("{} is too large to be a statement", p.display())); }
        files.push((p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), bytes));
    }
    let s = wallet::load()?;
    let have = existing.and_then(|n| s.vaults.iter().find(|v| v.name == n).and_then(|v| v.exchange.clone()));
    // an account read by a mapping reads its later exports by the same mapping
    let ex = match have.as_ref().and_then(|h| h.mapping.clone()) { Some(m) => exchange::mapped(&files, &m)?, None => exchange::parse(&files)? };
    let p = exchange::preview(&ex, have.as_ref());
    *EX_PENDING.lock().map_err(|_| "busy")? = Some(ex);
    Ok(p)
}
static EX_RAW: std::sync::Mutex<Vec<(String, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());
/// Another exchange's CSV: the files are chosen and held, and their header and a few rows go back so the person can
/// say which column is what.
#[tauri::command]
fn exchange_pick_raw() -> R<exchange::Raw> {
    let paths = files::FileDialog::new().set_title("Choose the exchange's CSV (or a zip of them)").add_filter("Statements", &["csv", "zip", "txt"]).pick_files().ok_or("cancelled")?;
    let mut files = Vec::new();
    for p in paths {
        let bytes = std::fs::read(&p).map_err(|e| format!("{} could not be read: {e}", p.display()))?;
        if bytes.len() > 64 << 20 { return Err(format!("{} is too large to be a statement", p.display())); }
        files.push((p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), bytes));
    }
    let r = exchange::raw(&files)?;
    *EX_RAW.lock().map_err(|_| "busy")? = files;
    Ok(r)
}
/// The held files read by the mapping: the same preview as a known exchange's, and the reading held for the import.
#[tauri::command]
fn exchange_map_preview(mapping: exchange::Mapping, existing: Option<String>) -> R<exchange::Preview> {
    let files = EX_RAW.lock().map_err(|_| "busy")?.clone();
    if files.is_empty() { return Err("choose the files first".into()); }
    let ex = exchange::mapped(&files, &mapping)?;
    let s = wallet::load()?;
    let have = existing.and_then(|n| s.vaults.iter().find(|v| v.name == n).and_then(|v| v.exchange.clone()));
    let p = exchange::preview(&ex, have.as_ref());
    *EX_PENDING.lock().map_err(|_| "busy")? = Some(ex);
    Ok(p)
}
/// A new vault from the reading held, or a later export merged into the exchange vault of that name.
#[tauri::command]
fn exchange_import(name: String, entity: Option<String>) -> R<(Vault, usize)> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 { return Err("give the account a name of up to 60 characters".into()); }
    let mut ex = EX_PENDING.lock().map_err(|_| "busy")?.take().ok_or("choose the export first")?;
    let t = now();
    if let Some(i) = ex.imports.last_mut() { i.at = t; i.added = ex.rows.len(); }
    let mut s = wallet::load()?;
    if let Some(v) = s.vaults.iter_mut().find(|v| v.name == name) {
        let have = v.exchange.as_mut().ok_or(format!("a vault called '{name}' already exists, and it is not an exchange account"))?;
        if have.provider != ex.provider { return Err(format!("'{name}' is a {} account; this export is from {}", have.provider, ex.provider)); }
        let n = exchange::merge(have, ex, t);
        let out = v.clone(); wallet::save(&s)?; return Ok((out, n));
    }
    let n = ex.rows.len();
    let entity = entity.filter(|id| s.entities.iter().any(|e| &e.id == id));
    let v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, exchange: Some(ex),
        name, network: "mainnet".into(), threshold: 1, keys: Vec::new(), descriptor: String::new(), address: String::new(),
        created: t, chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
        labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
        more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: Some("fifo".into()), entity };
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok((v, n))
}

/// A picture for an entity, a place or a key: chosen here, sealed through the attachment store (metadata stripped,
/// a small copy made), and kept by the small copy's hash. Nothing about the person is sent anywhere.
#[tauri::command]
async fn icon_pick(kind: String, id: String) -> R<Store> {
    if !["entity", "place", "key"].contains(&kind.as_str()) { return Err("an icon belongs to an entity, a place or a key".into()); }
    let p = files::FileDialog::new().set_title("Choose a picture").add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp", "heic", "bmp"]).pick_file().ok_or("cancelled")?;
    let bytes = std::fs::read(&p).map_err(|e| format!("the picture could not be read: {e}"))?;
    if bytes.len() > 25 << 20 { return Err("that picture is over 25 MB".into()); }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "icon".into());
    let t = now();
    let added = block(move || attach::add(&name, &bytes, false, t)).await?;
    let thumb = added.entry.get("thumb").and_then(|v| v.as_str()).map(String::from).ok_or("that file is not a picture this app can read")?;
    wallet::update(|s| { s.icons.insert(format!("{kind}:{id}"), format!("img:{thumb}")); })
}

// ---------- entities: who owns what ----------

const ENTITY_KINDS: [&str; 5] = ["person", "company", "trust", "smsf", "other"];
/// Save an entity: new when `id` is empty, else the one it names.
#[tauri::command]
fn entity_save(id: String, name: String, kind: String, note: String, members: Option<Vec<wallet::Member>>, born: Option<String>) -> R<Store> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 { return Err("give the entity a name of up to 80 characters".into()); }
    let kind = if ENTITY_KINDS.contains(&kind.as_str()) { kind } else { "other".into() };
    let ymd = |d: &str| d.is_empty() || (d.len() == 10 && d.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() }));
    let born: String = if kind == "person" { born.unwrap_or_default().trim().to_string() } else { String::new() };
    if !ymd(&born) { return Err("the date of birth should be YYYY-MM-DD".into()); }
    let known: std::collections::HashMap<String, (String, String)> = wallet::load()?.entities.iter().map(|e| (e.id.clone(), (e.name.clone(), e.born.clone()))).collect();
    // members belong to a super fund; each needs a name, a phase the app knows, a date (if given) that parses, a share 0–100
    // a member linked to an entity takes that entity's name and date of birth (a link to itself, or to nothing known, is dropped)
    let members: Vec<wallet::Member> = if kind == "smsf" || kind == "trust" { members.unwrap_or_default().into_iter().map(|m| { let ent = if m.entity != id { known.get(&m.entity).cloned() } else { None }; wallet::Member { entity: if ent.is_some() { m.entity.clone() } else { String::new() }, name: ent.as_ref().map(|e| e.0.clone()).unwrap_or(m.name), born: ent.as_ref().map(|e| e.1.clone()).unwrap_or(m.born), ..m } }).filter(|m| !m.name.trim().is_empty()).map(|m| wallet::Member {
        entity: m.entity, name: m.name.trim().chars().take(80).collect(), born: m.born.trim().to_string(),
        phase: if kind == "smsf" { if ["accumulation", "ttr", "retirement"].contains(&m.phase.as_str()) { m.phase } else { "accumulation".into() } } else { String::new() },
        kind: if kind == "trust" { if ["person", "company", "trust", "smsf"].contains(&m.kind.as_str()) { m.kind } else { "person".into() } } else { String::new() },
        share: if m.share.is_finite() { m.share.clamp(0.0, 100.0) } else { 0.0 } }).collect() } else { Vec::new() };
    for m in &members { if !ymd(&m.born) { return Err(format!("{}'s date of birth should be YYYY-MM-DD", m.name)); } }
    if members.iter().map(|m| m.share).sum::<f64>() > 100.0 + 1e-9 { return Err("the members' shares add up to more than 100%".into()); }
    let t = now();
    wallet::update(|s| {
        if let Some(e) = s.entities.iter_mut().find(|e| e.id == id) { e.name = name.clone(); e.kind = kind.clone(); e.note = note.chars().take(2000).collect(); e.members = members.clone(); e.born = born.clone(); }
        else { s.entities.push(wallet::Entity { id: hex::encode(&lockbox::random::<8>()), name: name.clone(), kind: kind.clone(), note: note.chars().take(2000).collect(), added: t, born: born.clone(), members: members.clone() }); }
        // a person's name or date of birth changed: every fund or trust that links to them follows
        let me = (id.clone(), name.clone(), born.clone());
        for e in s.entities.iter_mut() { for m in e.members.iter_mut() { if !m.entity.is_empty() && m.entity == me.0 { m.name = me.1.clone(); m.born = me.2.clone(); } } }
    })
}
/// Forget an entity. Its vaults stay; they are simply unassigned again.
#[tauri::command]
fn entity_delete(id: String) -> R<Store> {
    wallet::update(|s| { s.entities.retain(|e| e.id != id); for v in s.vaults.iter_mut() { if v.entity.as_deref() == Some(id.as_str()) { v.entity = None; } } s.icons.remove(&format!("entity:{id}")); })
}
/// Which entity a vault belongs to.
#[tauri::command]
fn vault_entity_set(name: String, entity: Option<String>) -> R<Store> {
    wallet::update(|s| { let ok = entity.as_ref().map(|id| s.entities.iter().any(|e| &e.id == id)).unwrap_or(false); if let Some(v) = s.vaults.iter_mut().find(|v| v.name == name) { v.entity = if ok { entity } else { None }; } })
}
/// An icon for an entity, a place or a key: `glyph:<name>` from the house set, or `img:<sha256>` of an attachment
/// already sealed on this computer; None takes it away.
#[tauri::command]
fn icon_set(kind: String, id: String, icon: Option<String>) -> R<Store> {
    if !["entity", "place", "key"].contains(&kind.as_str()) { return Err("an icon belongs to an entity, a place or a key".into()); }
    if let Some(i) = &icon { if !(i.starts_with("glyph:") && i.len() <= 40 || (i.starts_with("img:") && i.len() == 68 && i[4..].chars().all(|c| c.is_ascii_hexdigit()))) { return Err("that is not an icon".into()); } }
    wallet::update(|s| { let k = format!("{kind}:{id}"); match icon { Some(i) => { s.icons.insert(k, i); } None => { s.icons.remove(&k); } } })
}

// ---------- a Lightning node the person runs (node.rs) ----------

/// Open the node with a credential, prove the credential read-only, and read it. Nothing is kept.
thread_local! { static LND_MARKS: std::cell::RefCell<std::collections::BTreeMap<String, u64>> = std::cell::RefCell::new(Default::default()); }
fn node_check_with(kind: &str, url: &str, cred: &str, pin: &str) -> R<(node::Check, node::Node)> {
    let (refused, (alias, pubkey, version, network, height), (onchain, channels, pending, channel_count), events, pin_seen, url) = match kind {
        "cln" => { let c = node::Cln::open(url, cred, pin)?; (c.prove_read_only(cred.trim())?, c.info()?, c.funds()?, c.events()?, c.seen_pin(), url.trim().trim_end_matches('/').to_string()) }
        "lnd" => {
            let lc = node::lnd_cred(cred)?;
            let url = lc.url.clone().unwrap_or_else(|| url.trim().to_string());
            let pin = if !pin.is_empty() { pin.to_string() } else { lc.pin.clone().unwrap_or_default() };
            let c = node::Lnd::open(&url, &lc.macaroon_hex, &pin)?;
            let (ev, marks) = c.events_since(&Default::default())?;
            let out = (c.prove_read_only()?, c.info()?, c.funds()?, ev, c.seen_pin(), url.trim_end_matches('/').to_string());
            LND_MARKS.with(|m| *m.borrow_mut() = marks);
            out
        }
        _ => return Err("the node is Core Lightning or LND".into()),
    };
    if network != "bitcoin" && network != "mainnet" { return Err(format!("this node is on {network}, not mainnet")); }
    let marks = if kind == "lnd" { LND_MARKS.with(|m| std::mem::take(&mut *m.borrow_mut())) } else { Default::default() };
    let n = node::Node { kind: kind.into(), url: url.clone(), pin: if pin.is_empty() { pin_seen.clone() } else { pin.replace(':', "").to_lowercase() }, alias: alias.clone(), pubkey: pubkey.clone(), version: version.clone(), onchain, channels, pending, read_at: now(), events: events.clone(), marks, retired: false, retired_why: String::new() };
    Ok((node::Check { kind: kind.into(), alias, pubkey, version, network, height, onchain, channels, pending, channel_count, refused, pin: pin_seen, events: events.len() }, n))
}
#[tauri::command]
async fn node_check(kind: String, url: String, cred: String, pin: String) -> R<node::Check> {
    let cred = zeroize::Zeroizing::new(cred);
    block(move || node_check_with(&kind, &url, &cred, &pin).map(|(c, _)| c)).await
}
/// Keep the node as a vault: the credential sealed in its own file, everything else in the store.
#[tauri::command]
async fn node_add(name: String, kind: String, url: String, cred: String, pin: String) -> R<Vault> {
    let cred = zeroize::Zeroizing::new(cred);
    block(move || {
        let name = name.trim().to_string();
        if name.is_empty() || name.chars().count() > 60 { return Err("give the node a name of up to 60 characters".into()); }
        let mut s = wallet::load()?;
        if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
        let (_, n) = node_check_with(&kind, &url, &cred, &pin)?;
        if s.vaults.iter().any(|v| v.node.as_ref().map(|x| x.pubkey == n.pubkey).unwrap_or(false)) { return Err("this node is already here".into()); }
        let keep: zeroize::Zeroizing<String> = if kind == "lnd" { zeroize::Zeroizing::new(node::lnd_cred(&cred)?.macaroon_hex) } else { cred.clone() };
        node::keep_cred(&node::id_of(&n.url, &n.pubkey), &keep)?;
        let txs: std::collections::HashMap<String, i32> = n.events.iter().filter(|e| !e.txid.is_empty()).map(|e| (e.txid.clone(), 0)).collect();
        let v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: Some(n),
            name: name.clone(), network: "mainnet".into(), threshold: 1, keys: Vec::new(), descriptor: String::new(), address: String::new(),
            created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
            labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
            more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: Some("fifo".into()), entity: None, exchange: None };
        s.vaults.push(v.clone());
        let e = s.seen.entry(name).or_default(); e.txs = txs; e.primed = true;
        wallet::save(&s)?;
        Ok(v)
    }).await
}
/// Where the money went, from the chain itself: for every row that left on the chain or closed a channel and does not
/// yet say where, the transaction is fetched (and kept in the chain cache) and its outputs listed — address and sats.
/// A close the node never saw gets its time from the block it named. Failures leave the row as it was: this is
/// evidence added when the chain answers, never a reason to lose a row.
fn node_destinations(events: &mut [node::Event], servers: &chain::Servers, network: &str) {
    use std::str::FromStr;
    let net = wallet::network_of(network);
    let want: Vec<usize> = events.iter().enumerate().filter(|(_, e)| !e.txid.is_empty() && e.to.is_empty() && !e.phantom && (e.net < 0 || e.kind == "close")).map(|(i, _)| i).collect();
    // nothing to fetch and nothing to date: done (a row with only a block height still gets its time below)
    if want.is_empty() && !events.iter().any(|e| e.time == 0 && e.height > 0) { return; }
    let ids: Vec<bitcoin::Txid> = want.iter().filter_map(|&i| bitcoin::Txid::from_str(&events[i].txid).ok()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    // the batch, or — when it fails on one unknown id — each on its own, so that a transaction NO server has is told
    // apart from a server that could not be asked: the first is a phantom row, the second leaves the row as it was
    let mut by_id: std::collections::HashMap<bitcoin::Txid, bitcoin::Transaction> = std::collections::HashMap::new();
    let mut phantoms: std::collections::HashSet<bitcoin::Txid> = std::collections::HashSet::new();
    if !ids.is_empty() { match chain::transactions_kept(servers, network, &ids, &|_| true) {
        Ok(txs) => { for t in txs { by_id.insert(t.compute_txid(), t); } }
        Err(_) => { for (id, r) in ids.iter().zip(chain::transactions_each(servers, &ids)) { match r { Ok(Some(t)) => { by_id.insert(*id, t); } Ok(None) => { phantoms.insert(*id); } Err(_) => {} } } }
    } }
    for &i in &want {
        let Ok(id) = bitcoin::Txid::from_str(&events[i].txid) else { continue };
        if let Some(t) = by_id.get(&id) {
            events[i].to = t.output.iter().map(|o| (bitcoin::Address::from_script(&o.script_pubkey, net).map(|a| a.to_string()).unwrap_or_else(|_| format!("script {}", hex::encode(o.script_pubkey.as_bytes()))), o.value.to_sat())).collect();
        } else if phantoms.contains(&id) && !events[i].phantom {
            // a row about a transaction that does not exist: kept as the record of what the bookkeeper said, counted as nothing
            let e = &mut events[i];
            e.memo = format!("NOT ON THE CHAIN: no server has a transaction with this id. The node's bookkeeper recorded {} sats leaving{}, but the transaction never happened — a stale view (a copy restored from a backup) or something never broadcast. Counted as zero.{}", -e.net, if e.fee > 0 { format!(" (fee {})", e.fee) } else { String::new() }, if e.memo.is_empty() { String::new() } else { format!(" Its memo was: {}", e.memo) });
            e.net = 0; e.fee = 0; e.phantom = true;
        }
    }
    let heights: Vec<u32> = events.iter().filter(|e| e.time == 0 && e.height > 0).map(|e| e.height).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if heights.is_empty() { return; }
    if let Ok(times) = chain::header_times(servers, &heights) {
        let at: std::collections::HashMap<u32, u32> = heights.iter().copied().zip(times).collect();
        for e in events.iter_mut() { if e.time == 0 && e.height > 0 { if let Some(t) = at.get(&e.height) { e.time = *t; } } }
    }
    events.sort_by_key(|e| (e.time, e.id.clone()));
}

/// The memo on a row the node's balance forces into its ledger (node.rs reconcile).
const UNACCOUNTED: &str = "Unaccounted: the node holds less (or more) than its ledger explains. Money can leave a node without a row here — a channel closed with the funds delivered to another address, a payment made from another copy of its keys. Booked so the ledger sums to what the node holds.";
/// A fresh read of a node already here, with its sealed credential and its pinned certificate.
fn node_read(n: &node::Node, servers: &chain::Servers, network: &str) -> R<node::Node> {
    let cred = node::cred(&node::id_of(&n.url, &n.pubkey))?;
    let mut fresh = n.clone();
    match n.kind.as_str() {
        "lnd" => {
            // only what is new since the marks: the whole ledger is read once, at Watch, and grown from then on
            let c = node::Lnd::open(&n.url, &cred, &n.pin)?;
            let (_, pubkey, version, _, _) = c.info()?;
            if pubkey != n.pubkey { return Err(format!("the node at {} is not the one this vault watches (a different identity answered)", n.url)); }
            let (onchain, channels, pending, _) = c.funds()?;
            let (new, marks) = c.events_since(&n.marks)?;
            fresh.events = node::merge_events(&n.events, new); fresh.marks = marks;
            fresh.onchain = onchain; fresh.channels = channels; fresh.pending = pending; fresh.version = version; fresh.read_at = now();
            // the chain over the node's word, the same three steps a file import runs (node_import_at): a close whose
            // output came home through a transaction this ledger holds, a channel the node abandoned that is still
            // on the chain, and the wallet's own change listed as paid away. A live node that was emptied by
            // someone holding its keys is read with the same detail as a backup of one. Failures leave the rows as
            // they were; the log names counts, never a transaction or an amount.
            match (c.get("/v1/channels/closed"), c.get("/v1/transactions")) {
                (Ok(closed), Ok(txns)) => {
                    let facts = node::lnd_close_facts(&serde_json::json!({ "closedchannels": closed, "listchaintxns": txns }).to_string());
                    node::lnd_returned(&mut fresh.events, &facts, servers, network);
                    node::lnd_abandoned(&mut fresh.events, &facts, servers, network);
                }
                (a, b) => crate::watch::log(&format!("lnd chain steps skipped: {}", a.err().or(b.err()).unwrap_or_default())),
            }
            node::lnd_own_change(&mut fresh.events, servers, network);
            node_destinations(&mut fresh.events, servers, network);
            fresh.events = node::reconcile(fresh.events, node::Held { onchain, channels, pending }.total(), now() as u32, UNACCOUNTED);
        }
        _ => {
            // the bookkeeper's income view is one call, whole: read it, fold it, keep it
            let c = node::Cln::open(&n.url, &cred, &n.pin)?;
            let (_, pubkey, version, _, _) = c.info()?;
            if pubkey != n.pubkey { return Err(format!("the node at {} is not the one this vault watches (a different identity answered)", n.url)); }
            let (onchain, channels, pending, _) = c.funds()?;
            fresh.events = node::dedupe_fee_rows(node::keep_and_replace(&n.events, c.events()?)); fresh.onchain = onchain; fresh.channels = channels; fresh.pending = pending; fresh.version = version; fresh.read_at = now();
            // the chain over the node's word (node.rs cln_chain_truth): outputs it lists but the chain shows spent, closes it never booked
            if let (Ok(funds), Ok(closed)) = (c.call("listfunds", serde_json::json!({})), c.call("listclosedchannels", serde_json::json!({}))) {
                let (found, gone) = node::cln_chain_truth(&serde_json::json!({ "listfunds": funds, "listclosedchannels": closed }), &fresh.events, servers, network);
                if !found.is_empty() { fresh.events = node::prefer_chain_rows(std::mem::take(&mut fresh.events), found); }
                let off = gone.min(fresh.onchain); fresh.onchain -= off; fresh.pending = fresh.pending.saturating_sub(gone - off);
                node_destinations(&mut fresh.events, servers, network);
                node::strip_own_destinations(&mut fresh.events, &node::cln_own_outputs(&serde_json::json!({ "listfunds": funds }), servers, network));
            } else { node_destinations(&mut fresh.events, servers, network); }
            fresh.events = node::reconcile(fresh.events, node::Held { onchain, channels, pending }.total(), now() as u32, UNACCOUNTED);
        }
    }
    Ok(fresh)
}

// ---------- a closed custodial wallet, from its statement (statement.rs) ----------

/// The file is chosen here and read here; its text goes to the window for the preview and back for the import, and
/// nowhere else.
#[tauri::command]
fn statement_pick() -> R<String> {
    let p = files::FileDialog::new().set_title("Choose the statement (CSV)").add_filter("CSV", &["csv", "txt"]).pick_file().ok_or("cancelled")?;
    std::fs::read_to_string(&p).map_err(|e| format!("the file could not be read: {e}"))
}
#[tauri::command]
fn statement_preview(text: String, map: Option<statement::Map>) -> R<statement::Preview> { Ok(statement::preview(&statement::read(&text, map.as_ref())?)) }
/// What the file's columns are, for a statement that is not in a format the app knows: the person says which is which.
#[tauri::command]
fn statement_columns(text: String) -> R<statement::Columns> { statement::columns(&text) }
/// A new vault from the statement — or, under the name of a statement vault already here, a later export merged
/// into it: rows already known are left alone, new ones added. The memo on each row becomes its label, so the
/// person sees why a payment happened without opening it. Returns the vault and how many rows were new.
#[tauri::command]
fn statement_import(name: String, text: String, map: Option<statement::Map>) -> R<(Vault, usize)> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 { return Err("give the wallet a name of up to 60 characters".into()); }
    let mut st = statement::read(&text, map.as_ref())?;
    st.imported = now();
    let memos: Vec<(String, String)> = st.rows.iter().filter(|r| !r.memo.is_empty()).map(|r| (format!("tx:{}", r.id), r.memo.chars().take(120).collect())).collect();
    let mut s = wallet::load()?;
    if let Some(v) = s.vaults.iter_mut().find(|v| v.name == name) {
        let have = v.statement.as_mut().ok_or(format!("a vault called '{name}' already exists, and it is not a statement"))?;
        let n = statement::merge(have, st);
        for (k, m) in memos { v.labels.entry(k).or_insert(m); }
        let out = v.clone(); wallet::save(&s)?; return Ok((out, n));
    }
    let n = st.rows.len();
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: Some(st), node: None,
        name, network: "mainnet".into(), threshold: 1, keys: Vec::new(), descriptor: String::new(), address: String::new(),
        created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
        labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
        more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: Some("fifo".into()), entity: None, exchange: None };
    for (k, m) in memos { v.labels.insert(k, m); }
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok((v, n))
}

fn new_spark_vault(name: String, spark: wallet::Spark, network: String) -> Vault {
    let address = spark.address.clone();
    Vault { provenance_default: None, provenance_policy: None, watch: None, spark: Some(spark), muun: None, liquid: None, statement: None, node: None,
        name, network, threshold: 1, keys: Vec::new(), descriptor: String::new(), address,
        created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
        labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
        more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: Some("fifo".into()), entity: None, exchange: None }
}

#[tauri::command]
async fn spark_discover(words: String, start: u32, count: u32, scheme: String, expected: String) -> R<spark_auth::Discovery> {
    let words = zeroize::Zeroizing::new(words);
    block(move || { let network = wallet::load()?.settings.network; spark_auth::discover(words, start, count, scheme, expected, network) }).await
}
#[tauri::command]
fn spark_discovery_cancel() { spark_auth::cancel_discovery(); }
#[tauri::command]
async fn spark_enroll(candidate_id: String, name: String, reader: String, pubkey: String, pin: String, make_private: bool, replace_reader: bool) -> R<Vault> {
    let pin = zeroize::Zeroizing::new(pin);
    block(move || spark_auth::enroll(candidate_id, name, reader, pubkey, pin, make_private, replace_reader)).await
}
#[tauri::command]
/// The Lightning descriptions of a Spark wallet's transfers, from the service provider, read once with the owner's
/// words and kept on the vault. Returns how many rows now carry one. The words live for this call only.
async fn spark_memos(name: String, words: String, ids: Vec<String>) -> R<Vec<spark_ssp::Memo>> {
    let words = zeroize::Zeroizing::new(words);
    block(move || {
        let mut store = wallet::load()?;
        let v = store.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
        let sp = v.spark.as_mut().ok_or("this is not a Spark wallet")?;
        let found = spark_ssp::read(words, sp, &ids)?;
        for m in &found { sp.memos.insert(m.id.clone(), m.text.clone()); }
        wallet::save(&store)?;
        Ok(found)
    }).await
}
#[tauri::command]
/// The wallet's own key onto a card with an empty signing slot, from the words: from then on that card opens Spark
/// and the Lightning service provider at every unlock, and the descriptions arrive with every sync.
async fn spark_owner_import(name: String, reader: String, admin_pin: String, words: String) -> R<spark_auth::OwnerCard> {
    let admin = zeroize::Zeroizing::new(admin_pin);
    let words = zeroize::Zeroizing::new(words);
    block(move || spark_auth::owner_import(name, reader, admin, words)).await
}
#[tauri::command]
async fn spark_unlock(name: String, reader: String, pin: String) -> R<spark_auth::Unlocked> {
    let pin = zeroize::Zeroizing::new(pin);
    block(move || spark_auth::unlock(name, reader, pin)).await
}
#[tauri::command]
async fn spark_reader_generate(reader: String, admin_pin: String, serial: u32) -> R<String> {
    let pin = zeroize::Zeroizing::new(admin_pin);
    block(move || { wallet::load()?; cards::generate_empty(&reader, &pin, serial, None).map_err(|e| format!("{e}. If generation succeeded but touch setup failed, the slot may now hold a key; inspect it before continuing.")) }).await
}
#[tauri::command]
fn spark_forget(name: String) -> R<()> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let sp = v.spark.as_ref().ok_or("not a Spark wallet")?;
    spark_auth::forget(sp, &v.network); Ok(())
}
#[tauri::command]
fn spark_session_status(name: String) -> R<bool> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let sp = v.spark.as_ref().ok_or("not a Spark wallet")?;
    Ok(!sp.authenticated || spark_auth::session(sp, &v.network).is_ok())
}

/// A Liquid wallet from its words (Aqua's, Green's): the account key and the SLIP-77 blinding key are derived and
/// kept, the chain is read once, and the words live for this call only. A second vault for the same account key is
/// refused by name of the first.
#[tauri::command]
async fn liquid_restore(name: String, words: String) -> R<Vault> {
    let words = zeroize::Zeroizing::new(words);
    block(move || {
        let name = name.trim().to_string();
        if name.is_empty() || name.chars().count() > 60 { return Err("give it a name of up to 60 characters".into()); }
        let s = wallet::load()?;
        if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
        let l = liquid::from_words(words, s.settings.gap)?;
        if let Some(v) = s.vaults.iter().find(|v| v.liquid.as_ref().map(|x| x.xpub == l.xpub).unwrap_or(false)) { return Err(format!("this Liquid wallet is already watched as ‘{}’", v.name)); }
        let address = liquid::address_at(&l, 0, l.next)?;
        // one vault per asset the account has moved, L-BTC first and named as asked; the others carry the ticker
        let mut s = wallet::load()?;
        let mut first = None;
        let mut assets = l.assets_moved(); if assets.is_empty() { assets.push(liquid::LBTC.into()); }
        for asset in assets {
            let sib = l.for_asset(&asset);
            let mut vname = if sib.is_lbtc() { name.clone() } else { format!("{name} \u{b7} {}", sib.ticker()) };
            while s.vaults.iter().any(|v| v.name == vname) { vname.push('\u{2032}'); }
            let v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: Some(sib), statement: None, node: None,
                name: vname, network: "mainnet".into(), threshold: 1, keys: Vec::new(), descriptor: String::new(), address: address.clone(),
                created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
                labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(),
                more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: Some("fifo".into()), entity: None, exchange: None };
            if first.is_none() { first = Some(v.clone()); }
            s.vaults.push(v);
        }
        wallet::save(&s)?;
        first.ok_or_else(|| "no vault made".to_string())
    }).await
}

/// What a kit's key says about itself before any code is typed: enough to tell someone they pasted the wrong thing.
#[tauri::command]
fn muun_check(key1: String, key2: String) -> R<serde_json::Value> {
    let (k1, k2) = (muun::decode(&key1)?, muun::decode(&key2)?);
    if key1.trim() == key2.trim() { return Err("those are the same key twice — the kit has two different ones".into()); }
    Ok(serde_json::json!({ "birthday": k2.birthday.max(k1.birthday), "salted": k2.salt.is_some() }))
}

#[tauri::command]
fn vault_restore(name: String, text: String, names: Vec<String>) -> R<Vault> {
    let mut s = wallet::load()?;
    if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
    if names_extended_keys(&text) {
        let info = ext_for_this_network(&text, &s.settings.network)?;
        // the same wallet written 48h here and 48' there is still the same wallet
        let same = |e: &str| wallet::ext_parse(e).ok().flatten().map(|i| i.canonical == info.canonical).unwrap_or(false);
        if let Some(v) = s.vaults.iter().find(|v| v.ext.as_deref().map(same).unwrap_or(false)) { return Err(format!("this wallet is already here, as '{}'", v.name)); }
        let mut v = ext_vault(name, &info, &names);
        v.address = wallet::address_at(&v, 0)?;
        s.vaults.push(v.clone());
        wallet::save(&s)?;
        return Ok(v);
    }
    let (desc_text, cc) = wallet::split_recovery(&text);
    let (threshold, keys) = wallet::keys_of(&desc_text)?;
    let descriptor = wallet::descriptor_for(threshold, &keys)?;
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name, network: s.settings.network.clone(), threshold,
        keys: keys.iter().enumerate().map(|(i, k)| wallet::KeyRef { name: names.get(i).cloned().unwrap_or_else(|| format!("key {}", i + 1)), serial: 0, pubkey: k.clone(), device: None }).collect(),
        descriptor, address: String::new(), created: now(), chain_code: cc, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
    v.address = wallet::address_at(&v, 0)?;
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

// ---------- a vault of any mix of signers ----------

/// What a signing device handed over, read into its keys; the one a native-segwit multisig wants is marked.
#[derive(Serialize)]
struct DeviceRead { keys: Vec<signers::DeviceKey>, multisig: Option<signers::DeviceKey> }
#[tauri::command]
fn device_key_read(text: String) -> R<DeviceRead> {
    let keys = signers::parse(&text)?;
    let multisig = signers::multisig_key(&keys).cloned();
    Ok(DeviceRead { keys, multisig })
}
/// The same, from a file a device wrote (Coldcard's ccxp-XXXX.json, Passport's export, a text file).
#[tauri::command]
fn device_key_file() -> R<DeviceRead> {
    let path = files::FileDialog::new().set_title("Open the key file your signing device wrote").add_filter("Key file", &["json", "txt", "bsms"]).pick_file().ok_or("cancelled")?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    device_key_read(text)
}

#[derive(Deserialize)]
struct SignerIn { name: String, device: String, #[serde(default)] card: Option<String>, #[serde(default)] expression: Option<String>, #[serde(default)] serial: u32 }

/// A vault of any mix of signers: cards as FIXED keys, devices by their extended keys with origins — a standard
/// descriptor that other wallets and every signer in it can derive. (A vault of cards alone keeps the app's private
/// rotation, through vault_create.)
#[tauri::command]
fn vault_create_signers(name: String, threshold: usize, keys: Vec<SignerIn>, network: Option<String>) -> R<Vault> {
    let mut s = wallet::load()?;
    if let Some(n) = network { if n != "mainnet" && n != "signet" { return Err("network must be mainnet or signet".into()); } s.settings.network = n; }
    if s.vaults.iter().any(|v| v.name == name) { return Err(format!("a vault called '{name}' already exists")); }
    let v = signers_vault(name, threshold, &keys, &s.settings.network)?;
    s.vaults.push(v.clone());
    wallet::save(&s)?;
    Ok(v)
}

/// The vault itself, touching no store — so it can be tested exactly.
fn signers_vault(name: String, threshold: usize, keys: &[SignerIn], network: &str) -> R<Vault> {
    use std::str::FromStr;
    if keys.len() < 2 || keys.len() > 15 || threshold < 1 || threshold > keys.len() { return Err("a vault of several signers has 2 to 15 keys, and needs between 1 and all of them".into()); }
    if keys.iter().all(|k| k.card.is_some()) { return Err("every key here is a card: make it as a card vault, which gives each deposit a private fresh address".into()); }
    let mainnet = network == "mainnet";
    let mut exprs = Vec::new();
    for k in keys {
        match (&k.card, &k.expression) {
            (Some(pk), _) => { bitcoin::PublicKey::from_str(pk).map_err(|_| format!("{}: not a public key", k.name))?; exprs.push(pk.to_lowercase()); }
            (None, Some(e)) => {
                let dk = signers::parse(e)?.into_iter().next().ok_or_else(|| format!("{}: no key in it", k.name))?;
                if dk.mainnet() != mainnet { return Err(format!("{}'s key is for {}, and this vault is on {}", k.name, if dk.mainnet() { "mainnet" } else { "a test network" }, network)); }
                exprs.push(format!("{}/<0;1>/*", dk.expression()));
            }
            _ => return Err(format!("{}: neither a card nor a device key", k.name)),
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in &exprs { if !seen.insert(e.split('/').next().unwrap_or(e).to_string() + e) { return Err("the same key is in this vault twice".into()); } }
    let body = format!("wsh(sortedmulti({threshold},{}))", exprs.join(","));
    let desc = miniscript::Descriptor::<miniscript::DescriptorPublicKey>::from_str(&body).map_err(|e| format!("descriptor: {e}"))?.to_string();
    let info = wallet::ext_parse(&desc)?.ok_or("that made no vault of extended keys")?;
    let mut v = ext_vault(name, &info, &[]);
    // names and devices follow the keys as the person listed them, matched by key rather than position (sortedmulti reorders)
    for kr in v.keys.iter_mut() {
        let src = keys.iter().find(|k| k.card.as_deref().map(|c| c.eq_ignore_ascii_case(&kr.pubkey)).unwrap_or(false)
            || k.expression.as_deref().and_then(|e| signers::parse(e).ok()).and_then(|d| d.into_iter().next()).map(|d| kr.pubkey.ends_with(&format!("]{}", d.xpub))).unwrap_or(false));
        if let Some(src) = src { kr.name = src.name.clone(); kr.device = Some(src.device.clone()); kr.serial = src.serial; }
    }
    v.address = wallet::address_at(&v, 0)?;
    Ok(v)
}

/// A vault of extended keys held by other signers. Each key is named for the person, and keeps its origin — the
/// fingerprint and path a hardware signer matches on — as the "pubkey" shown for it; it is never a card's key.
pub(crate) fn ext_vault(name: String, info: &wallet::ExtInfo, names: &[String]) -> Vault {
    Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name, network: info.network.clone(), threshold: info.threshold,
        keys: info.keys.iter().enumerate().map(|(i, k)| wallet::KeyRef { name: names.get(i).cloned().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| if k.fixed { format!("key {} · a card", i + 1) } else { format!("key {} · {}", i + 1, k.fingerprint) }),
            // a fixed key is kept as the bare key, so a card plugged in is recognised as this vault's by the key it holds
            serial: 0, pubkey: if k.fixed { k.xpub.clone() } else { format!("[{}/{}]{}", k.fingerprint, k.path.trim_start_matches("m/").replace('\'', "h"), k.xpub) }, device: if k.fixed { Some("card".into()) } else { None } }).collect(),
        descriptor: info.descriptor.clone(), address: String::new(), created: now(), chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0,
        labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0,
        seal: Default::default(), ext: Some(info.descriptor.clone()), cost_method: None, entity: None, exchange: None }
}

#[tauri::command]
fn vault_recovery(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    Ok(wallet::recovery_line(v))
}

/// Rename a vault and/or its keys. Labels only: nothing on the chain or the cards changes.
#[tauri::command]
fn vault_rename(name: String, new_name: String, key_names: Vec<String>) -> R<Store> {
    let mut s = wallet::load()?;
    let new_name = new_name.trim().to_string();
    if new_name.is_empty() { return Err("a vault needs a name".into()); }
    if new_name != name && s.vaults.iter().any(|v| v.name == new_name) { return Err(format!("a vault called '{new_name}' already exists")); }
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    for (i, k) in v.keys.iter_mut().enumerate() {
        if let Some(n) = key_names.get(i) { let n = n.trim(); if !n.is_empty() { k.name = n.to_string(); } }
    }
    v.name = new_name.clone();
    if new_name != name { if let Some(seen) = s.seen.remove(&name) { s.seen.insert(new_name, seen); } }
    wallet::save(&s)?;
    Ok(s)
}

/// The order the sidebar lists the vaults in, as the person dragged them. A name not in the list keeps its place
/// after the named ones; a name that is not a vault is ignored. The store's own order IS the order, so nothing else
/// needs to know.
#[tauri::command]
fn vault_order(names: Vec<String>) -> R<Store> {
    wallet::update(|s| s.vaults.sort_by_key(|v| names.iter().position(|n| n == &v.name).unwrap_or(usize::MAX)))
}

#[tauri::command]
fn vault_forget(name: String) -> R<Store> {
    spark_auth::clear();
    let mut s = wallet::load()?;
    if let Some(sp) = s.vaults.iter().find(|v| v.name == name).and_then(|v| v.watch.as_ref()).and_then(|w| w.sp.as_ref()) { sp::forget_scan_key(&sp::id_of(&sp.spend)); }
    if let Some(n) = s.vaults.iter().find(|v| v.name == name).and_then(|v| v.node.as_ref()) { node::forget_cred(&node::id_of(&n.url, &n.pubkey)); }
    s.vaults.retain(|v| v.name != name);
    wallet::save(&s)?;
    Ok(s)
}

/// Retire a node — keep its ledger, stop asking it — or resume reading it. Retiring does not touch the sealed credential,
/// so a node that comes back under the SAME identity resumes where it left off; one rebuilt under a new identity is
/// a new vault, and this one stays as the record of the old.
#[tauri::command]
fn node_retire(name: String, retired: bool, why: String, empty: Option<bool>) -> R<Store> {
    let why: String = why.trim().chars().take(200).collect();
    wallet::update(|s| { if let Some(n) = s.vaults.iter_mut().find(|v| v.name == name).and_then(|v| v.node.as_mut()) {
        n.retired = retired; n.retired_why = if retired { why.clone() } else { String::new() };
        // "it holds nothing now": the person's word is the node's last report — the balance becomes zero and the ledger
        // is made to sum to zero, the gap booked today with the reason given
        if retired && empty == Some(true) { n.onchain = 0; n.channels = 0; n.pending = 0; n.read_at = now();
            let memo = if why.is_empty() { UNACCOUNTED.to_string() } else { format!("{why} — {UNACCOUNTED}") };
            n.events = node::reconcile(std::mem::take(&mut n.events), 0, now() as u32, &memo); }
    } })
}

/// A ledger file into a node vault (node.rs ledger_from_file): rows read again replace their earlier reading, rows
/// the file does not hold are kept — the ledger never shrinks. The file must be of the same kind of node, and if it
/// names an identity it must be THIS node's. Returns the store, how many rows were new, and the ledger's size.
#[tauri::command]
fn node_import_pick() -> R<String> {
    // the path, not the text: a node's export can run to tens of megabytes, more than the window's message bridge
    // carries; the file is read in node_import, on this side
    let p = files::FileDialog::new().set_title("Choose the ledger file (JSON)").add_filter("JSON", &["json", "txt"]).pick_file().ok_or("cancelled")?;
    Ok(p.to_string_lossy().into_owned())
}
#[tauri::command]
async fn node_import(name: String, path: String) -> R<(Store, ImportReport)> {
    block(move || node_import_at(name, path)).await
}
/// The clipboard from this side, for when the webview's own clipboard call is refused (it has been, silently, on
/// macOS): the system's pasteboard tool takes the text on stdin, so it is never on a command line.
#[tauri::command]
fn clipboard_write(text: String) -> R<()> {
    use std::io::Write;
    let tool: &[&str] = if cfg!(target_os = "macos") { &["pbcopy"] } else if cfg!(target_os = "linux") { &["wl-copy"] } else { &[] };
    let Some(prog) = tool.first() else { return Err("no clipboard tool on this platform".into()) };
    let mut child = std::process::Command::new(prog).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("{prog}: {e}"))?;
    child.stdin.take().ok_or("no stdin")?.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    let st = child.wait().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("{prog} failed")) }
}
/// The node's ledger as a CSV, every row as the ledger holds it — for an accountant, a spreadsheet, or tracing a gap
/// by hand. Times are UTC; amounts in sats; a row's destinations as "address=sats" joined by spaces.
/// The Activity list as it is shown, saved where the person chooses. The rows are made by the window, which is the
/// only place that knows the filter and the order; this only asks where and writes.
#[tauri::command]
fn activity_csv_save(name: String, csv: String) -> R<String> {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save these transactions as CSV").set_file_name(format!("anytwokeys-activity-{safe}.csv")).add_filter("CSV", &["csv"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, csv).map_err(|e| format!("could not write the file: {e}"))?;
    Ok(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
}
#[tauri::command]
fn node_ledger_csv(name: String) -> R<usize> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let n = v.node.as_ref().ok_or("this vault is not a node")?;
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save the ledger as CSV").set_file_name(format!("anytwokeys-ledger-{safe}.csv")).add_filter("CSV", &["csv"]).save_file().ok_or("cancelled")?;
    let q = |t: &str| format!("\"{}\"", t.replace('"', "\"\""));
    let mut out = String::from("time_utc,unix,id,layer,kind,sats,msat,fee_sats,txid,hash,height,phantom,to,memo\n");
    let mut rows: Vec<&node::Event> = n.events.iter().collect(); rows.sort_by_key(|e| (e.time, e.id.clone()));
    for e in rows {
        let when = { let (y, m, d, h, mi, sec) = persona::ymd(e.time); format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{sec:02}") };
        let to = e.to.iter().map(|(a, v)| format!("{a}={v}")).collect::<Vec<_>>().join(" ");
        out.push_str(&format!("{when},{},{},{},{},{},{},{},{},{},{},{},{},{}\n", e.time, q(&e.id), e.layer, e.kind, e.net, e.msat, e.fee, e.txid, e.hash, e.height, e.phantom, q(&to), q(&e.memo)));
    }
    std::fs::write(&path, out).map_err(|e| format!("could not write the file: {e}"))?;
    Ok(n.events.len())
}
/// What an import did, said back to the person: rows, where-the-money-went lookups, the balance the file carried and
/// the gap booked against it.
#[derive(Serialize)]
pub struct ImportReport { pub read: usize, pub new: usize, pub total: usize, pub to_filled: usize, pub held: Option<i64>, pub gap: i64, pub gap_at: u32 }
/// Reads the file, parses it, merges it into the vault's ledger, fetches where the money went, reconciles to the
/// balance the file carries. Off the window's thread: the chain is asked for every outgoing transaction.
fn node_import_at(name: String, path: String) -> R<(Store, ImportReport)> {
    let text = std::fs::read_to_string(&path).map_err(|e| format!("the file could not be read: {e}"))?;
    let (kind, pubkey, ev, mut held) = node::ledger_from_file(&text)?;
    let claims = if kind == "cln" { node::cln_claims_from_file(&text) } else { serde_json::Value::Null };
    let mut s = wallet::load()?;
    let s_ro = s.clone();
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    let net_ro = v.network.clone();
    let n = v.node.as_mut().ok_or("this vault is not a node")?;
    if n.kind != kind { return Err(format!("this file is from {} and the vault watches {}", if kind == "cln" { "Core Lightning" } else { "LND" }, if n.kind == "cln" { "Core Lightning" } else { "LND" })); }
    if !pubkey.is_empty() && pubkey != n.pubkey.to_lowercase() { return Err("this file names a different node: its identity is not this vault's".into()); }
    let before = n.events.len();
    let have: std::collections::HashSet<String> = n.events.iter().map(|e| e.id.clone()).collect();
    let read = ev.len(); let new = ev.iter().filter(|e| !have.contains(&e.id)).count();
    n.events = node::dedupe_fee_rows(node::keep_and_replace(&n.events, ev));
    // the chain over the node's word: outputs it still lists but the chain shows spent, closes it never booked
    if !claims.is_null() { let (servers, network) = (wallet::servers_for(&s_ro, &net_ro), net_ro.clone());
        let (found, gone) = node::cln_chain_truth(&claims, &n.events, &servers, &network);
        if !found.is_empty() { n.events = node::prefer_chain_rows(std::mem::take(&mut n.events), found); }
        // a spent output the node still counts as unspent, or as pending, comes off what it claims to hold
        if let Some(h) = held.as_mut() { let off = gone.min(h.onchain); h.onchain -= off; h.pending = h.pending.saturating_sub(gone - off); } }
    let to_before = n.events.iter().filter(|e| !e.to.is_empty()).count();
    { let (servers, network) = (wallet::servers_for(&s_ro, &net_ro), net_ro.clone());
      if kind == "lnd" { let facts = node::lnd_close_facts(&text); node::lnd_returned(&mut n.events, &facts, &servers, &network); node::lnd_abandoned(&mut n.events, &facts, &servers, &network); node::lnd_own_change(&mut n.events, &servers, &network); }
      node_destinations(&mut n.events, &servers, &network);
      if !claims.is_null() { node::strip_own_destinations(&mut n.events, &node::cln_own_outputs(&claims, &servers, &network)); } }
    let to_filled = n.events.iter().filter(|e| !e.to.is_empty()).count() - to_before;
    if let Some(h) = held {
        // the file says what the node held when it was asked: that becomes the balance, and the ledger is made to sum
        // to it, the gap dated at the newest row (when the money last moved), not at the import
        n.onchain = h.onchain; n.channels = h.channels; n.pending = h.pending; n.read_at = now();
        let at = n.events.iter().map(|e| e.time).max().unwrap_or(now() as u32);
        n.events = node::reconcile(std::mem::take(&mut n.events), h.total(), at, UNACCOUNTED);
        // a gap under a sat for every row this ledger knows only to the sat is those rows' millisatoshi remainder,
        // not a missing payment: payments the node read live before it carried millisatoshi, and closes, where a
        // channel side's sub-sat part is dropped on the chain. Said on the row; the figure stays exact
        let sat_only = n.events.iter().filter(|e| e.layer == "lightning" && e.msat == 0).count();
        let closes = n.events.iter().filter(|e| e.layer == "channel" && e.kind == "close").count();
        if let Some(u) = n.events.iter_mut().find(|e| e.kind == "unaccounted") {
            if u.msat != 0 && (u.msat.abs() as usize) < 1000 * (sat_only + closes) {
                u.memo = format!("Millisatoshi remainder, not a missing payment: {} msat, under a sat for each of the {} rows this ledger knows only to the sat ({sat_only} payments read live before millisatoshi were kept, {closes} channel closes, where a side's sub-sat part is dropped on the chain).", u.msat.abs(), sat_only + closes);
            }
        }
    }
    let gap = n.events.iter().rev().find(|e| e.kind == "unaccounted").map(|e| (e.net, e.time)).unwrap_or((0, 0));
    let report = ImportReport { read, new, total: n.events.len(), to_filled, held: held.map(|h| h.total()), gap: gap.0, gap_at: gap.1 };
    let total = n.events.len(); debug_assert!(total >= before);
    let txs: std::collections::HashMap<String, i32> = n.events.iter().filter(|e| !e.txid.is_empty()).map(|e| (e.txid.clone(), 0)).collect();
    let e = s.seen.entry(name).or_default(); e.txs = txs; e.primed = true;
    wallet::save(&s)?;
    Ok((s, report))
}

#[tauri::command]
fn settings_set(app: tauri::AppHandle, network: String, custom: bool, electrum: String, explorer: String, gap: Option<u32>, fiat: Option<String>, prices: Option<String>, vss: Option<String>, tiles: Option<String>, geocode: Option<String>, location: Option<bool>, location_exact: Option<bool>, sp_oracle: Option<String>, public_records: Option<bool>) -> R<Store> {
    let mut s = wallet::load()?;
    if network != "mainnet" && network != "signet" { return Err("network must be mainnet or signet".into()); }
    let gap = gap.unwrap_or(s.settings.gap);
    if !(1..=500).contains(&gap) { return Err("the gap limit must be between 1 and 500".into()); }
    let fiat = fiat.map(|f| { let f = f.trim(); if f.eq_ignore_ascii_case("auto") { "auto".to_string() } else { f.to_uppercase() } }).unwrap_or_else(|| s.settings.fiat.clone());
    if !(fiat.is_empty() || fiat == "auto" || (fiat.len() == 3 && fiat.chars().all(|c| c.is_ascii_uppercase()))) { return Err("the currency is a three-letter code, or empty for none".into()); }
    let prices = prices.map(|p| p.trim().to_string()).unwrap_or_else(|| s.settings.prices.clone());
    if !(prices.is_empty() || prices.starts_with("https://") || prices.starts_with("http://")) { return Err("the price server is a web address".into()); }
    let vss = vss.map(|v| v.trim().trim_end_matches('/').to_string()).unwrap_or_else(|| s.settings.vss.clone());
    if !(vss.is_empty() || vss.starts_with("https://") || vss.starts_with("http://")) { return Err("the label host is a web address, or empty to keep labels on this computer only".into()); }
    let (location, location_exact) = (location.unwrap_or(s.settings.location), location_exact.unwrap_or(s.settings.location_exact));
    let sp_oracle = sp_oracle.map(|v| v.trim().trim_end_matches('/').to_string()).unwrap_or_else(|| s.settings.sp_oracle.clone());
    if !(sp_oracle.is_empty() || sp_oracle.starts_with("https://")) { return Err("the silent payments oracle is an https address, or empty to switch silent payments off".into()); }
    let tiles = tiles.map(|v| v.trim().to_string()).unwrap_or_else(|| s.settings.tiles.clone());
    if !(tiles.is_empty() || tiles.starts_with("https://")) { return Err("the map host is an https address of a .pmtiles file, or empty for no maps".into()); }
    s.settings = wallet::Settings { network, custom, electrum: electrum.trim().to_string(), explorer: explorer.trim().to_string(), gap, fiat, prices, vss, sp_oracle, location, location_exact, tiles, public_records: public_records.unwrap_or(s.settings.public_records), geocode: geocode.map(|v| v.trim().trim_end_matches('/').to_string()).filter(|v| v.is_empty() || v.starts_with("https://")).unwrap_or_else(|| s.settings.geocode.clone()), offline: s.settings.offline, drill_days: s.settings.drill_days, cost_method: s.settings.cost_method.clone() };
    wallet::save(&s)?;
    location_follow(&app, location);
    Ok(s)
}

// ---------- silent payments on a watched wallet (sp.rs) ----------

/// Blocks the oracle has indexed since the last look, read for this wallet's silent payments; what is found is kept
/// as it comes, so a scan that stops early is picked up where it stopped. An oracle that cannot be reached is said
/// to the window and the sync goes on with what is already known — a missed oracle is not a missing balance.
static SP_BUSY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
fn sp_discover(s: &Store, v: Vault, servers: &chain::Servers) -> R<Vault> {
    let sp = match v.watch.as_ref().and_then(|w| w.sp.as_ref()) { Some(sp) => sp.clone(), None => return Ok(v) };
    if s.settings.sp_oracle.is_empty() { return Ok(v); }
    // one read per wallet at a time: a sync that arrives while one runs goes on with what that read has written so far
    { let mut b = SP_BUSY.lock().map_err(|_| "scan lock poisoned")?; if b.contains(&v.name) { return Ok(v); } b.push(v.name.clone()); }
    struct Done(String); impl Drop for Done { fn drop(&mut self) { if let Ok(mut b) = SP_BUSY.lock() { b.retain(|n| n != &self.0); } } }
    let _done = Done(v.name.clone());
    let oracle = sp::Oracle { base: s.settings.sp_oracle.clone() };
    let said = |e: String| net::emit("sp-scan", serde_json::json!({ "vault": v.name, "error": e }));
    let (net, indexed) = match oracle.info() { Ok(x) => x, Err(e) => { said(e); return Ok(v); } };
    if (net == "main") != (v.network == "mainnet") { said(format!("the oracle indexes {net}, not this vault's network")); return Ok(v); }
    let to = indexed.min(chain::height(servers).unwrap_or(indexed));
    if sp.scanned >= to { return Ok(v); }
    let key = sp::scan_key(&sp::id_of(&sp.spend))?;
    let spend_pub = bitcoin::secp256k1::PublicKey::from_slice(&hex::decode(&sp.spend).map_err(|e| e.to_string())?).map_err(|_| "this wallet's spend key is damaged")?;
    let labels = vec![(0, sp::label(&key, 0)?)];   // the change label every BIP 352 wallet has
    let name = v.name.clone();
    let keep = |reached: u32, found: &[sp::Found]| {
        let _ = wallet::update(|s| if let Some(sp) = s.vaults.iter_mut().find(|x| x.name == name).and_then(|x| x.watch.as_mut()).and_then(|w| w.sp.as_mut()) {
            for f in found { if !sp.found.iter().any(|k| k.key == f.key) { sp.found.push(f.clone()); } }
            sp.scanned = sp.scanned.max(reached);
        });
    };
    let r = sp::discover(&oracle, &key, &spend_pub, sp.scanned + 1, to, &labels, &v.name, &keep);
    if let Some(e) = r.error { said(e); }
    Ok(wallet::load()?.vaults.into_iter().find(|x| x.name == name).unwrap_or(v))
}

/// The first block at or after a day, by the headers' own times: taproot's activation is the floor, since nothing
/// before it can be a silent payment.
fn sp_height_at(servers: &chain::Servers, when: u32) -> R<u32> {
    let (mut lo, mut hi) = (709_632u32, chain::height(servers)?);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let t = chain::header_times(servers, &[mid])?.first().copied().ok_or("no header time")?;
        if t < when { lo = mid + 1; } else { hi = mid; }
    }
    Ok(lo)
}
/// "YYYY-MM-DD" at 00:00 UTC as unix time (days-from-civil, Hinnant).
fn sp_day(day: &str) -> R<u32> {
    let p: Vec<i64> = day.trim().split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 || !(2021..=2100).contains(&p[0]) || !(1..=12).contains(&p[1]) || !(1..=31).contains(&p[2]) { return Err("give the day the wallet was made as YYYY-MM-DD".into()); }
    let (y, m, d) = (if p[1] <= 2 { p[0] - 1 } else { p[0] }, p[1], p[2]);
    let era = y.div_euclid(400); let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok(((era * 146097 + doe - 719468) * 86400) as u32)
}

/// The words once: proved to be this wallet's by the account key they give, then the scan key kept sealed and the
/// spend PUBLIC key kept in the vault. The words and every private key but the scan key are gone by the return.
#[tauri::command]
async fn sp_watch(name: String, words: String, from: String) -> R<Vault> {
    let words = zeroize::Zeroizing::new(words);
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let w = v.watch.as_ref().ok_or("silent payments are watched on a wallet imported from its extended key")?;
        if !lockbox::sealed_mode() { return Err("silent payments need this computer's sealed store — seal it in App settings first, so the scan key is never written in the clear".into()); }
        let when = sp_day(&from)?;
        let d = sp::derive(&words, v.network == "mainnet")?;
        drop(words);
        let watched = std::str::FromStr::from_str(&w.key).map(|k: bitcoin::bip32::Xpub| k).map_err(|_| "this vault's watched key is damaged")?;
        if !sp::same_account(&watched, &d.account84) {
            return Err(format!("those words are not this wallet's: the BIP 84 account key they give (fingerprint {}) is not the key this vault watches (fingerprint {}). Nothing was kept. If the wallet exported its key from another account or path, watch that key instead.", d.account84.fingerprint(), watched.fingerprint()));
        }
        let servers = wallet::servers_for(&s, &v.network);
        let start = sp_height_at(&servers, when)?;
        let spend = hex::encode(d.spend_pub.serialize());
        sp::keep_scan_key(&sp::id_of(&spend), &d.scan)?;
        let rec = wallet::SilentPay { spend, scan_pub: hex::encode(d.scan_pub.serialize()), from: start, scanned: start - 1, found: Vec::new() };
        let store = wallet::update(|s| if let Some(w) = s.vaults.iter_mut().find(|x| x.name == name).and_then(|x| x.watch.as_mut()) { w.sp = Some(rec.clone()); })?;
        store.vaults.into_iter().find(|x| x.name == name).ok_or("no such vault".into())
    }).await
}
/// Read again from a day: what was found stays found; the scan simply starts over from there.
#[tauri::command]
async fn sp_rescan(name: String, from: String) -> R<Vault> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let when = sp_day(&from)?;
        let start = sp_height_at(&wallet::servers_for(&s, &v.network), when)?;
        let store = wallet::update(|s| if let Some(sp) = s.vaults.iter_mut().find(|x| x.name == name).and_then(|x| x.watch.as_mut()).and_then(|w| w.sp.as_mut()) { sp.from = start; sp.scanned = start - 1; })?;
        store.vaults.into_iter().find(|x| x.name == name).ok_or("no such vault".into())
    }).await
}
#[tauri::command]
fn sp_forget(name: String) -> R<Vault> {
    let store = wallet::update(|s| if let Some(w) = s.vaults.iter_mut().find(|x| x.name == name).and_then(|x| x.watch.as_mut()) {
        if let Some(sp) = w.sp.take() { sp::forget_scan_key(&sp::id_of(&sp.spend)); }
    })?;
    store.vaults.into_iter().find(|x| x.name == name).ok_or("no such vault".into())
}
#[tauri::command]
fn sp_cancel() { sp::cancel(); }
/// The wallet's `sp1…`, from the two public keys: shown, never needed for the scan.
#[tauri::command]
fn sp_address(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let sp = v.watch.as_ref().and_then(|w| w.sp.as_ref()).ok_or("this vault does not watch silent payments")?;
    let key = |h: &str| bitcoin::secp256k1::PublicKey::from_slice(&hex::decode(h).map_err(|e| e.to_string())?).map_err(|_| "key is damaged".to_string());
    sp::address(&key(&sp.scan_pub)?, &key(&sp.spend)?, v.network == "mainnet")
}

/// A watched wallet's next address of ONE of its kinds: the kind is the person's choice on Receive, since a plain xpub
/// is watched for every kind and only the wallet that holds the keys knows which it hands out.
#[tauri::command]
fn vault_address_kind(name: String, kind: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let w = v.watch.as_ref().ok_or("this vault has one kind of address")?;
    let scheme = w.kinds.iter().position(|k| k == &kind).ok_or("this wallet is not watched for that kind of address")? as u32;
    wallet::address_at(v, (scheme << wallet::SCHEME_SHIFT) | v.next)
}

#[derive(Serialize)]
struct HistoryRow { txid: String, height: i32, index: u32 }
#[derive(Serialize)]
struct Snapshot { /// non-empty = the figures are as LAST READ, not fresh: why the source was not asked, or did not answer
    #[serde(default)] stale: String, coins: Vec<wallet::CoinAt>, balance: u64, height: u32, history: Vec<HistoryRow>, servers: chain::Servers, receive: String, receive_index: u32, rotating: bool, next_change: u32, gap: u32 }

/// One search across the whole profile: vaults, keys, labels, notes, transactions, coins, addresses, the address book,
/// places and entities — from what is kept on this computer, so it answers as fast as the words are typed.
#[tauri::command]
async fn search_all(q: String, ccy: String, tz_min: i64) -> R<search::Found> {
    block(move || { let s = wallet::load()?; Ok(search::run(&s, &q, &ccy, now() as u32, tz_min)) }).await
}

/// The vault as LAST READ, from the store alone — no server is asked. For the first drawing of a screen over many
/// vaults: the overview used to sync forty vaults, five to thirteen seconds each on six shared connections, before it
/// drew a line; from the store it draws at once and refreshes from the sources afterwards. `stale` says the figures
/// are as last read. A vault nothing is kept for (a Spark wallet, a vault never synced) is an error, and the caller
/// syncs it instead.
#[tauri::command]
async fn vault_last(name: String) -> R<Snapshot> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let servers = wallet::servers_for(&s, &v.network);
        let rows = |ids: Vec<(String, i32)>| -> Vec<HistoryRow> { let mut h: Vec<HistoryRow> = ids.into_iter().map(|(txid, height)| HistoryRow { txid, height, index: 0 }).collect(); h.sort_by_key(|h| if h.height <= 0 { i32::MAX } else { h.height }); h };
        let snap = |history: Vec<HistoryRow>, balance: u64, receive: String, receive_index: u32, rotating: bool| Snapshot { stale: "as last read".into(), coins: Vec::new(), balance, height: 0, history, servers: servers.clone(), receive, receive_index, rotating, next_change: 0, gap: s.settings.gap };
        if let Some(n) = &v.node {
            if n.events.is_empty() { return Err("not yet read".into()); }
            return Ok(snap(n.events.iter().map(|e| HistoryRow { txid: e.id.clone(), height: 0, index: 0 }).collect(), n.onchain + n.channels, String::new(), 0, false));
        }
        if let Some(ex) = &v.exchange { return Ok(snap(ex.rows.iter().map(|r| HistoryRow { txid: r.id.clone(), height: 0, index: 0 }).collect(), ex.btc_now.max(0) as u64, String::new(), 0, false)); }
        if let Some(st) = &v.statement { return Ok(snap(st.rows.iter().map(|r| HistoryRow { txid: r.id.clone(), height: 0, index: 0 }).collect(), st.closes_at.max(0) as u64, String::new(), 0, false)); }
        if let Some(l) = &v.liquid {
            if l.txs.is_empty() { return Err("not yet read".into()); }
            let receive = liquid::address_at(l, 0, l.next)?;
            return Ok(snap(rows(liquid::rows(l).iter().map(|t| (t.id.clone(), t.height as i32)).collect()), l.held(), receive, l.next, true));
        }
        if v.spark.is_some() { return Err("a Spark wallet keeps no history here".into()); }
        let seen = s.seen.get(&v.name).filter(|e| e.primed).ok_or("not yet read")?;
        let receive_index = if wallet::rotates(&v) { v.next } else { 0 };
        let receive = wallet::address_at(&v, receive_index)?;
        Ok(snap(rows(seen.txs.iter().map(|(t, h)| (t.clone(), *h)).collect()), seen.coins.values().sum(), receive, receive_index, wallet::rotates(&v)))
    }).await
}

#[tauri::command]
async fn vault_sync(name: String) -> R<Snapshot> {
    block(move || {
        // the screen is asking: the background watcher waits rather than share the node's connection with it
        struct Busy; impl Drop for Busy { fn drop(&mut self) { watch::SYNCING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); } }
        watch::SYNCING.fetch_add(1, std::sync::atomic::Ordering::SeqCst); let _busy = Busy;
        let started = std::time::Instant::now();
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let servers = wallet::servers_for(&s, &v.network);
        // A node: read it afresh with its sealed credential; the balance is on-chain plus channels; what it holds on the
        // chain is written into `seen` so that any other vault sharing a transaction with it sees the move
        if let Some(n) = &v.node {
            let name = v.name.clone();
            // A node that is retired, or that cannot be read right now — credential revoked, certificate changed, the
            // box rebuilt or gone — is still a vault with a ledger: what was read is shown as it was read, and said
            // to be so. Only a node that never gave a ledger has nothing to show, and then the reason is the error.
            let from_ledger = |why: String| -> R<Snapshot> {
                let history: Vec<HistoryRow> = n.events.iter().map(|e| HistoryRow { txid: e.id.clone(), height: 0, index: 0 }).collect();
                Ok(Snapshot { stale: why, coins: Vec::new(), balance: n.onchain + n.channels, height: 0, history, servers: servers.clone(), receive: String::new(), receive_index: 0, rotating: false, next_change: 0, gap: 0 })
            };
            if n.retired { return from_ledger(if n.retired_why.is_empty() { "retired".into() } else { format!("retired: {}", n.retired_why) }); }
            let fresh = match node_read(n, &servers, &v.network) { Ok(f) => f, Err(e) if !n.events.is_empty() => return from_ledger(e), Err(e) => return Err(e) };
            let txs: std::collections::HashMap<String, i32> = fresh.events.iter().filter(|e| !e.txid.is_empty()).map(|e| (e.txid.clone(), 0)).collect();
            wallet::update(|s| { if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == name) { vm.node = Some(fresh.clone()); } let e = s.seen.entry(name.clone()).or_default(); e.txs = txs; e.primed = true; })?;
            // oldest first, as Electrum's history is: the window turns every history newest-first itself
            let history: Vec<HistoryRow> = fresh.events.iter().map(|e| HistoryRow { txid: e.id.clone(), height: 0, index: 0 }).collect();
            return Ok(Snapshot { stale: String::new(), coins: Vec::new(), balance: fresh.onchain + fresh.channels, height: 0, history, servers, receive: String::new(), receive_index: 0, rotating: false, next_change: 0, gap: 0 });
        }
        // An exchange account: no chain to ask; the balance is what the newest statement states, or the rows' sum
        if let Some(ex) = &v.exchange {
            let history: Vec<HistoryRow> = ex.rows.iter().map(|r| HistoryRow { txid: r.id.clone(), height: 0, index: 0 }).collect();
            return Ok(Snapshot { stale: String::new(), coins: Vec::new(), balance: ex.btc_now.max(0) as u64, height: 0, history, servers, receive: String::new(), receive_index: 0, rotating: false, next_change: 0, gap: 0 });
        }
        // A closed wallet read from its statement: no chain to ask; the balance is what its rows add up to
        if let Some(st) = &v.statement {
            let history: Vec<HistoryRow> = st.rows.iter().map(|r| HistoryRow { txid: r.id.clone(), height: 0, index: 0 }).collect();
            return Ok(Snapshot { stale: String::new(), coins: Vec::new(), balance: st.closes_at.max(0) as u64, height: 0, history, servers, receive: String::new(), receive_index: 0, rotating: false, next_change: 0, gap: 0 });
        }
        // A Liquid wallet: read the sidechain through its account key and blinding key, keep what was read on the
        // vault, and draw the screen from it. Its coins are confidential, so none are listed; the balance is L-BTC.
        if let Some(l) = &v.liquid {
            let mut l = l.clone();
            liquid::sync(&mut l, s.settings.gap)?;
            let receive = liquid::address_at(&l, 0, l.next)?;
            let height = l.txs.values().map(|t| t.height).max().unwrap_or(0);
            // this vault's rows only: the transactions in which ITS asset moved (or, on the L-BTC vault, whose fee it
            // paid) — the account's other assets have vaults of their own
            let mut history: Vec<HistoryRow> = liquid::rows(&l).iter().map(|t| HistoryRow { txid: t.id.clone(), height: t.height as i32, index: 0 }).collect();
            history.sort_by_key(|h| if h.height <= 0 { i32::MAX } else { h.height });
            let balance = l.held();
            let servers = if l.server.is_empty() || l.server == liquid::servers().electrum { liquid::servers() } else { liquid::fallback() };
            // the one read serves every vault of the account: each sibling gets the same record under its own asset,
            // and an asset the account has moved that no vault shows yet gets a vault of its own, beside this one
            let (name, l2, recv2) = (v.name.clone(), l.clone(), receive.clone());
            wallet::update(move |s| {
                for vm in s.vaults.iter_mut() { if let Some(x) = vm.liquid.as_mut() { if x.xpub == l2.xpub { let asset = x.asset.clone(); *x = l2.for_asset(&asset); vm.address = recv2.clone(); } } }
                let base = s.vaults.iter().find(|x| x.name == name).map(|x| x.name.trim_end_matches(" \u{b7} L-BTC").to_string()).unwrap_or(name.clone());
                for asset in l2.assets_moved() {
                    if s.vaults.iter().any(|x| x.liquid.as_ref().map(|y| y.xpub == l2.xpub && y.asset == asset).unwrap_or(false)) { continue; }
                    let sib = l2.for_asset(&asset);
                    let mut sname = format!("{base} \u{b7} {}", sib.ticker());
                    while s.vaults.iter().any(|x| x.name == sname) { sname.push('\u{2032}'); }
                    let at = s.vaults.iter().position(|x| x.name == name).map(|i| i + 1).unwrap_or(s.vaults.len());
                    let v = s.vaults.iter().find(|x| x.name == name).cloned();
                    if let Some(v) = v { s.vaults.insert(at.min(s.vaults.len()), Vault { name: sname, liquid: Some(sib), labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, created: now(), ..v }); }
                }
            })?;
            return Ok(Snapshot { stale: String::new(), coins: Vec::new(), balance, height, history, servers, receive, receive_index: l.next, rotating: true, next_change: l.next_change, gap: s.settings.gap });
        }
        // A Spark wallet is not on the chain: its balance comes from an operator, and it has no coins, no addresses
        // and no block height of its own. Everything else on the screen is drawn from this same shape.
        if let Some(sp) = &v.spark {
            let id = hex::decode(&sp.identity).map_err(|_| "this vault's Spark key is damaged")?;
            let session = spark_auth::session(sp, &v.network)?;
            let balance = spark_auth::read_result(sp, &v.network, spark::balance_with(&id, &v.network, session.as_deref()))?;
            return Ok(Snapshot { stale: String::new(), coins: Vec::new(), balance, height: 0, history: Vec::new(), servers,
                receive: sp.address.clone(), receive_index: 0, rotating: false, next_change: 0, gap: 0 });
        }
        chain::fresh_start();
        let v = sp_discover(&s, v, &servers)?;
        let sc = wallet::scan(&v, &servers, s.settings.gap)?;
        // The server did not answer and the scan was read from what is kept (chain.rs). That is this vault as last
        // read — unless nothing is kept for it, which is not an empty vault but a vault never read on this computer.
        let stale = chain::fell_back().unwrap_or_default();
        if !stale.is_empty() && sc.history.is_empty() { return Err(format!("nothing is kept on this computer for this vault yet, and the server did not answer ({stale})")); }
        let balance = sc.coins.iter().map(|c| c.value).sum();
        let height = chain::height(&servers).ok().or_else(|| chain::height_last(&servers)).unwrap_or(0);
        let (n, sm, nc, smc) = (sc.next, sc.scan_max, sc.next_change, sc.scan_max_change);
        // the store is written only when the scan moved something: a sync that finds the vault as it was costs no write
        if stale.is_empty() && (v.next, v.scan_max, v.next_change, v.scan_max_change) != (n, sm, nc, smc) {
            wallet::update(|s| if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == v.name) { vm.next = n; vm.scan_max = sm; vm.next_change = nc; vm.scan_max_change = smc; })?;
        }
        if let Some(i) = s.vaults.iter().position(|x| x.name == v.name) { watch::log(&format!("sync vault {}: {} ms, {} txs", i + 1, started.elapsed().as_millis(), sc.history.len())); }
        let receive_index = if wallet::rotates(&v) { sc.next } else { 0 };
        let receive = wallet::address_at(&v, receive_index)?;
        let mut history: Vec<HistoryRow> = sc.history.into_iter().map(|(txid, height, index)| HistoryRow { txid, height, index }).collect();
        history.sort_by_key(|h| if h.height <= 0 { i32::MAX } else { h.height });
        history.dedup_by(|a, b| a.txid == b.txid);
        Ok(Snapshot { stale, coins: sc.coins, balance, height, history, servers, receive, receive_index, rotating: wallet::rotates(&v), next_change: sc.next_change, gap: s.settings.gap })
    }).await
}

#[tauri::command]
async fn fees_get(network: Option<String>) -> R<chain::Fees> {
    block(move || { let s = wallet::load()?; let n = network.unwrap_or_else(|| s.settings.network.clone()); chain::fees(&wallet::servers_for(&s, &n)) }).await
}

#[tauri::command]
async fn servers_test(electrum: String, explorer: String) -> R<String> {
    block(move || {
        let servers = chain::Servers { electrum, explorer };
        let h = chain::height(&servers)?;
        let f = chain::fees(&servers)?;
        Ok(format!("electrum answers at block {h}; explorer fees {:.0}/{:.0}/{:.0} sat/vB", f.slow, f.medium, f.fast))
    }).await
}

/// What a vault of extended keys cannot do yet, said before anything card-shaped is attempted rather than failing
/// deep inside the card arithmetic with a message about public keys.
/// The coins the owner froze (BIP 329 `spendable: false`, kept under the coin's record as `spendable`): a dust
/// attack's unsolicited receipt, a coin under dispute, one they simply never want spent by accident.
fn frozen_ops(v: &Vault) -> std::collections::HashSet<String> {
    v.more.iter().filter(|(_, m)| m.get("spendable").and_then(|x| x.as_bool()) == Some(false)).filter_map(|(k, _)| k.strip_prefix("output:").map(str::to_string)).collect()
}
/// The coins a build may use: the frozen ones are left out, and a frozen coin named by hand is refused with its reason.
fn thawed(v: &Vault, coins: &[wallet::CoinAt], pick: Option<&[String]>) -> R<Vec<wallet::CoinAt>> {
    let frozen = frozen_ops(v);
    if frozen.is_empty() { return Ok(coins.to_vec()); }
    if let Some(p) = pick { if let Some(op) = p.iter().find(|op| frozen.contains(*op)) { return Err(format!("{}…:{} is frozen. Thaw it on its coin page first, or leave it out.", &op[..op.len().min(8)], op.split(':').nth(1).unwrap_or(""))); } }
    Ok(coins.iter().filter(|c| !frozen.contains(&format!("{}:{}", c.txid, c.vout))).cloned().collect())
}

/// A watched wallet is watched: no screen, and no command, may act as though it could sign.
fn watch_only(v: &Vault) -> R<()> {
    if v.node.is_some() { return Err(format!("‘{}’ is a node watched with a read-only credential. Nothing here can spend it; use the node itself.", v.name)); }
    if v.statement.is_some() { return Err(format!("‘{}’ is a closed wallet read from its statement. There is nothing in it to spend.", v.name)); }
    if v.exchange.is_some() { return Err(format!("‘{}’ is an exchange account read from its statements. Nothing here can spend it; use the exchange.", v.name)); }
    if v.muun.is_some() { return Err(format!("‘{}’ is a watched Muun wallet. Its keys stayed in Muun — nothing here can sign for it, so spend it in the Muun app.", v.name)); }
    Ok(())
}

fn cards_only(v: &Vault, what: &str) -> R<()> {
    if v.ext.is_some() { return Err(format!("{what} works with a vault of YubiKeys only; this vault's keys include other signing devices.")); }
    Ok(())
}

#[tauri::command]
async fn spend_build(name: String, to: String, amount: u64, rate: f64, send_all: bool, coins: Option<Vec<String>>) -> R<wallet::Built> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        watch_only(&v)?;
        let servers = wallet::servers_for(&s, &v.network);
        let sc = wallet::scan(&v, &servers, s.settings.gap)?;
        let change_index = if wallet::rotates(&v) { wallet::CHANGE | sc.next_change } else { 0 };
        let pick = coins.filter(|c| !c.is_empty());
        let usable = thawed(&v, &sc.coins, pick.as_deref())?;
        let b = wallet::build(&v, &usable, change_index, &to, amount, rate, send_all, pick.as_deref())?;
        let b = legacy_prev_txs(&v, &servers, b)?;
        let (n, sm, nc, smc, psbt) = (sc.next, sc.scan_max.max(sc.next), sc.next_change, sc.scan_max_change.max(sc.next_change), b.psbt.clone());
        wallet::update(|s| { if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == v.name) { vm.next = n; vm.scan_max = sm; vm.next_change = nc; vm.scan_max_change = smc; } s.last_psbt = Some(psbt); s.last_message = None; })?;
        Ok(b)
    }).await
}

/// Coins spent back into this vault — combine (count 1) or split (count 2..10): what it would do, before anything is built.
#[tauri::command]
async fn spend_preview_own(name: String, coins: Vec<String>, count: u32, amounts: Option<Vec<u64>>, rate: f64) -> R<wallet::OwnPlan> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        watch_only(&v)?;
        let servers = wallet::servers_for(&s, &v.network);
        let sc = wallet::scan(&v, &servers, s.settings.gap)?;
        let usable = thawed(&v, &sc.coins, Some(&coins))?;
        wallet::plan_own(&v, &usable, sc.next, &coins, count, amounts.as_deref(), rate)
    }).await
}
/// The same, built: the PSBT is kept as the spend in progress, and Sign takes it from there like any other.
#[tauri::command]
async fn spend_build_own(name: String, coins: Vec<String>, count: u32, amounts: Option<Vec<u64>>, rate: f64) -> R<wallet::Built> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        watch_only(&v)?;
        let servers = wallet::servers_for(&s, &v.network);
        let sc = wallet::scan(&v, &servers, s.settings.gap)?;
        let usable = thawed(&v, &sc.coins, Some(&coins))?;
        let plan = wallet::plan_own(&v, &usable, sc.next, &coins, count, amounts.as_deref(), rate)?;
        let b = wallet::build_own(&v, &usable, &plan)?;
        let b = legacy_prev_txs(&v, &servers, b)?;
        let (n, sm, nc, smc, psbt) = (sc.next, sc.scan_max.max(sc.next), sc.next_change, sc.scan_max_change.max(sc.next_change), b.psbt.clone());
        wallet::update(|s| { if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == v.name) { vm.next = n; vm.scan_max = sm; vm.next_change = nc; vm.scan_max_change = smc; } s.last_psbt = Some(psbt); s.last_message = None; })?;
        Ok(b)
    }).await
}

/// A vault paying to a legacy script (sh, pkh) needs every input's whole previous transaction in the PSBT; a segwit
/// vault's PSBT is left as built.
fn legacy_prev_txs(v: &Vault, servers: &chain::Servers, b: wallet::Built) -> R<wallet::Built> {
    if !wallet::legacy(v) { return Ok(b); }
    use std::str::FromStr;
    let ids: Vec<bitcoin::Txid> = b.chosen.iter().filter_map(|op| op.split(':').next().and_then(|t| t.parse::<bitcoin::Txid>().ok())).collect();
    let txs = chain::transactions(servers, &ids)?;
    Ok(wallet::Built { psbt: wallet::attach_prev_txs(&b.psbt, &txs)?, ..b })
}

/// An address that belongs to a vault this app holds: the spend stays with the owner, so nothing is disposed of.
#[derive(Serialize)]
struct Owned { vault: String, index: u32, chain: String, this_vault: bool }

#[derive(Serialize)]
struct Preview { choice: wallet::Choice, to_ours: Option<Owned>, coins: Vec<wallet::CoinAt> }

/// What a spend WOULD do, before anything is built: which coins it takes, what leaves, and whether the address is
/// one of this app's own vaults. Send draws its consequences from this; the cost of those coins is the window's to
/// work out, from the same ledger every other screen uses, under the method the taxpayer set.
#[tauri::command]
async fn spend_preview(name: String, to: String, amount: u64, rate: f64, send_all: bool, coins: Option<Vec<String>>) -> R<Preview> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        watch_only(&v)?;
        let servers = wallet::servers_for(&s, &v.network);
        let sc = wallet::scan(&v, &servers, s.settings.gap)?;
        let change_index = if wallet::rotates(&v) { wallet::CHANGE | sc.next_change } else { 0 };
        let pick = coins.filter(|c| !c.is_empty());
        let usable = thawed(&v, &sc.coins, pick.as_deref())?;
        let choice = wallet::select(&v, &usable, change_index, &to, amount, rate, send_all, pick.as_deref())?;
        Ok(Preview { choice, to_ours: owner_of(&s, &v, &to), coins: sc.coins })
    }).await
}

/// Which vault an address belongs to, this one or another on the same network — the same tables Activity uses to
/// recognise a move between your own vaults.
fn owner_of(s: &wallet::Store, v: &Vault, to: &str) -> Option<Owned> {
    use std::str::FromStr;
    let spk = bitcoin::Address::from_str(to.trim()).ok()?.assume_checked().script_pubkey();
    let named = |o: &Vault, i: u32| Owned { vault: o.name.clone(), index: i & !wallet::CHANGE, chain: if i & wallet::CHANGE != 0 { "change" } else { "receive" }.into(), this_vault: o.name == v.name };
    if let Some(i) = wallet::ours_table(v).ok().and_then(|f| f(&spk)) { return Some(named(v, i)); }
    s.vaults.iter().filter(|o| o.name != v.name && o.network == v.network)
        .find_map(|o| wallet::ours_table(o).ok().and_then(|f| f(&spk)).map(|i| named(o, i)))
}

#[derive(Serialize)]
struct Signed { psbt: String, signed_inputs: Vec<usize>, status: wallet::SigStatus, signer: String }

/// Sign every input the plugged-in card can, with its PIN; one touch per input.
#[tauri::command]
async fn spend_sign(name: String, reader: String, pin: String) -> R<Signed> {
    block(move || {
        let mut s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        watch_only(&v)?;
        let mut psbt = s.last_psbt.clone().ok_or("nothing to sign — build a spend first")?;
        let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that card is no longer plugged in")?;
        let pub_hex = card.pubkey.ok_or("this card has no signing key")?;
        let key = v.keys.iter().find(|k| k.pubkey == pub_hex).ok_or("this card is not one of the vault's keys")?;
        let todo = wallet::sighashes_for(&v, &psbt, &pub_hex)?;
        if todo.is_empty() { return Err("nothing for this card to sign (already signed, or not its key)".into()); }
        let mut done = Vec::new();
        for t in todo {
            // a rotating vault: the card signs z·T⁻¹ and the signature is lifted back to the child key
            let card_digest = match &t.tweak { Some(tw) => hd::card_digest(&t.digest, tw), None => t.digest };
            let (r, sg) = cards::sign_digest(&reader, &pin, &card_digest).map_err(|e| e.to_string())?;
            let sg = match &t.tweak { Some(tw) => hd::lift_s(&sg, tw), None => sg };
            psbt = wallet::add_signature(&psbt, &t.child, t.input, &r, &sg, &t.digest)?;
            done.push(t.input);
        }
        s.last_psbt = Some(psbt.clone());
        wallet::save(&s)?;
        let status = wallet::status(&psbt, v.threshold)?;
        Ok(Signed { psbt, signed_inputs: done, status, signer: key.name.clone() })
    }).await
}

#[tauri::command]
fn spend_status(name: String) -> R<wallet::SigStatus> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let psbt = s.last_psbt.clone().ok_or("no spend in progress")?;
    wallet::status(&psbt, v.threshold)
}

#[derive(Serialize)]
struct Sent { txid: String, link: String }

#[tauri::command]
async fn spend_broadcast(name: String) -> R<Sent> {
    block(move || {
        let mut s = wallet::load()?;
        let _v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        if s.last_message.is_some() { return Err("this is a signed message, not a spend; finish it on the Messages screen".into()); }
        let psbt = s.last_psbt.clone().ok_or("no spend in progress")?;
        let tx = wallet::finalize(&psbt)?;
        let servers = wallet::servers_for(&s, &_v.network);
        let txid = chain::broadcast(&servers, &tx)?;
        s.last_psbt = None;
        // where and on what this payment was made: written once, now, into its own record
        let (t, fix) = (now(), if s.settings.location { location::fresh(now(), 1800) } else { None });
        let ctx = context::build("made", fix, s.settings.location_exact, t);
        if let Some(vm) = s.vaults.iter_mut().find(|v| v.name == name) { context::stamp(vm, &txid.to_string(), ctx, t); }
        wallet::save(&s)?;
        Ok(Sent { txid: txid.to_string(), link: chain::tx_link(&servers, &txid.to_string()) })
    }).await
}

/// Save the spend in progress to a file the person chooses: the PSBT (binary, BIP 174) or, once
/// every input is fully signed, the raw transaction as hex. Nothing is broadcast.
#[tauri::command]
fn spend_export(name: String, what: String) -> R<String> {
    use bitcoin::consensus::Encodable;
    use std::str::FromStr;
    let s = wallet::load()?;
    let _v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let psbt_b64 = s.last_psbt.clone().ok_or("no spend in progress")?;
    let (bytes, ext, stem) = if what == "tx" {
        let tx = wallet::finalize(&psbt_b64)?;
        let mut raw = Vec::new();
        tx.consensus_encode(&mut raw).map_err(|e| e.to_string())?;
        (hex::encode(raw).into_bytes(), "hex", format!("anytwokeys-{}", &tx.compute_txid().to_string()[..12]))
    } else {
        let psbt = bitcoin::psbt::Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
        let txid = psbt.unsigned_tx.compute_txid().to_string();
        (psbt.serialize(), "psbt", format!("anytwokeys-{}", &txid[..12]))
    };
    let path = files::FileDialog::new().set_title(if ext == "psbt" { "Save the PSBT" } else { "Save the signed transaction" })
        .set_file_name(format!("{stem}.{ext}")).add_filter(if ext == "psbt" { "PSBT" } else { "Transaction hex" }, &[ext]).save_file()
        .ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// The spend in progress as the Sign screen draws it: who has signed, what it pays, what is left.
#[tauri::command]
fn spend_ceremony(name: String) -> R<wallet::Ceremony> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let psbt = s.last_psbt.clone().ok_or("no spend in progress")?;
    // A spend built before 2026-09-23 still carries the empty-path entries that crash a SeedSigner; repair it where
    // it lies, so a spend already staged need not be made again. See wallet::strip_pathless.
    if let Some(fixed) = wallet::without_pathless(&psbt) {
        let keep = fixed.clone();
        wallet::update(move |s| { if s.last_psbt.as_deref() == Some(psbt.as_str()) { s.last_psbt = Some(keep); } })?;
        return wallet::ceremony(v, &fixed);
    }
    wallet::ceremony(v, &psbt)
}

#[derive(Serialize)]
struct QrOut { parts: Vec<String>, single: Option<String>, bytes: usize, bbqr: Vec<String> }

/// UR crypto-psbt codes for the screen: a looping set of parts, and one still code when the PSBT is small enough.
#[tauri::command]
fn spend_qr() -> R<QrOut> {
    use std::str::FromStr;
    let s = wallet::load()?;
    let mut p = bitcoin::psbt::Psbt::from_str(s.last_psbt.as_deref().ok_or("no spend in progress")?.trim()).map_err(|e| format!("psbt: {e}"))?;
    wallet::strip_pathless(&mut p);   // what a device reads is never one of the old, crashing copies
    let raw = p.serialize();
    let single = if raw.len() <= 700 { export::ur_parts(&raw, usize::MAX, false)?.pop() } else { None };
    // BBQr too, for the Coldcard Q, which reads that rather than UR
    Ok(QrOut { parts: export::ur_parts(&raw, 160, true)?, single, bytes: raw.len(), bbqr: export::bbqr_parts(&raw, 'P', 400) })
}

fn sats_text(n: u64) -> String { let s = n.to_string(); let mut o = String::new(); for (i, c) in s.chars().enumerate() { if i > 0 && (s.len() - i) % 3 == 0 { o.push(','); } o.push(c); } o }

/// A printable sheet: what the spend pays, who has signed, the PSBT as UR codes and as base64 text.
#[tauri::command]
fn spend_pdf(name: String) -> R<String> {
    use std::str::FromStr;
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let b64 = s.last_psbt.clone().ok_or("no spend in progress")?;
    let c = wallet::ceremony(v, &b64)?;
    let raw = bitcoin::psbt::Psbt::from_str(b64.trim()).map_err(|e| format!("psbt: {e}"))?.serialize();
    let names = |f: &dyn Fn(&wallet::KeySig) -> bool| { let n: Vec<String> = c.keys.iter().filter(|k| f(k)).map(|k| if k.signed > 0 && k.signed < c.inputs { format!("{} ({} of {} inputs)", k.name, k.signed, c.inputs) } else { k.name.clone() }).collect(); if n.is_empty() { "nobody yet".to_string() } else { n.join(", ") } };
    let left = c.need - c.have;
    let sheet = export::Sheet {
        title: if c.ready { "Fully signed transaction, not yet broadcast (PSBT, BIP 174)".into() } else { "Partially signed transaction (PSBT, BIP 174)".into() },
        facts: vec![("Vault".into(), format!("{} \u{b7} {} of {} \u{b7} {}", v.name, v.threshold, v.keys.len(), v.network)),
            ("Signatures".into(), format!("{} of {} on every input", c.have, c.need)), ("Signed by".into(), names(&|k| k.signed > 0)), ("Not yet".into(), names(&|k| k.signed == 0)),
            ("Transaction".into(), c.txid.clone()), ("Inputs \u{b7} fee".into(), format!("{} \u{b7} {} sats", c.inputs, sats_text(c.fee)))],
        rows: c.pays.iter().enumerate().map(|(i, p)| (if i == 0 { "Pays".to_string() } else { String::new() }, p.address.clone(), format!("{} sats{}", sats_text(p.sats), if p.ours { " \u{b7} back to this vault (change)" } else { "" }))).collect(),
        note: if c.ready { "Every signature is on. Any wallet can finalise and broadcast it. Nothing here is secret, but it shows what the vault pays.".into() }
              else { format!("Needs {left} more signature{}. Load it in Any Two Keys (Send \u{203a} Load a PSBT) or any PSBT wallet. It cannot spend as it is.", if left == 1 { "" } else { "s" }) },
        sturdy: false, code_hint: "Any wallet that reads UR (crypto-psbt) codes can scan these, in any order.".into(), text_heading: "The same PSBT as text (base64, BIP 174)".into(),
        codes: export::ur_parts(&raw, 320, false)?, text: b64.trim().to_string() };
    let bytes = export::pdf(&sheet)?;
    let path = files::FileDialog::new().set_title("Save the PSBT as a PDF").set_file_name(format!("anytwokeys-{}.pdf", &c.txid[..12])).add_filter("PDF", &["pdf"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// The vault's recovery line split into `n` shares, any `k` of which rebuild it (SSKR, in Gordian Envelopes): one
/// printable sheet per share, into a folder the person picks. A share names only its split and its place in it —
/// never the vault, its keys or its network — because one share alone must say nothing to whoever finds it.
#[tauri::command]
fn vault_shares_pdf(name: String, k: usize, n: usize) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let shares = sskrdesc::split(&wallet::recovery_line(v), k, n)?;
    let dir = files::FileDialog::new().set_title(format!("Choose a folder for the {n} share sheets")).pick_folder().ok_or("cancelled")?;
    for (i, sh) in shares.iter().enumerate() {
        let id = sskrdesc::set_of(sh).unwrap_or_default();
        let sheet = export::Sheet {
            title: format!("Recovery share {} of {n} \u{b7} any {k} rebuild the recovery line", i + 1),
            facts: vec![("Share".into(), format!("{} of {n}", i + 1)), ("Needed".into(), format!("any {k} of the {n}")), ("Set".into(), format!("{id} \u{2014} only shares of the same set fit together")), ("Made".into(), export::ymd(now()))],
            rows: vec![], codes: vec![sh.to_uppercase()], sturdy: true,
            code_hint: format!("To restore: Any Two Keys \u{203a} Restore \u{203a} Scan the sheet, and show it {k} shares, one after another, in any order."),
            text_heading: "The same share as text (for engraving; either is enough)".into(), text: sh.to_uppercase(),
            note: format!("SSKR share (Blockchain Commons), in a Gordian Envelope. On its own this share reveals nothing about the vault; any {k} together rebuild its recovery line, which shows every address and balance but cannot spend. Keep the shares in different places.") };
        let path = dir.join(format!("anytwokeys-share-{id}-{}-of-{n}.pdf", i + 1));
        std::fs::write(&path, export::pdf(&sheet)?).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(dir.display().to_string())
}

/// The vault's recovery sheet: its descriptor (and chain code) as a code the Restore screen scans, its keys, and the line as text.
#[tauri::command]
fn vault_pdf(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let sheet = export::recovery_sheet(v)?;
    let bytes = export::pdf(&sheet)?;
    let safe: String = v.name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save the recovery sheet").set_file_name(format!("anytwokeys-recovery-{safe}.pdf")).add_filter("PDF", &["pdf"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// Bring a PSBT in: pasted text (base64, hex or UR parts), or a file the person picks when `text` is absent.
#[tauri::command]
fn spend_import(name: String, text: Option<String>) -> R<wallet::Ceremony> {
    let raw = match text { Some(t) => t.into_bytes(), None => {
        let path = files::FileDialog::new().set_title("Open a PSBT").add_filter("PSBT", &["psbt", "txt", "base64"]).pick_file().ok_or("cancelled")?;
        std::fs::read(&path).map_err(|e| e.to_string())? } };
    let psbt = export::parse(&raw)?;
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
    let current = if s.last_message.is_some() { None } else { s.last_psbt.clone() };
    let merged = wallet::adopt(&v, psbt, current.as_deref())?;
    let keep = merged.clone();
    wallet::update(move |s| { s.last_psbt = Some(keep); s.last_message = None; })?;
    wallet::ceremony(&v, &merged)
}

#[tauri::command]
fn spend_discard() -> R<()> {
    let mut s = wallet::load()?;
    s.last_psbt = None;
    s.last_message = None;
    wallet::save(&s)
}

// ---------- signed messages ----------
#[derive(Serialize)]
struct AddrRow { index: u32, position: u32, chain: &'static str, address: String, current: bool, future: bool,
    /// which of a watched wallet's kinds ("pkh"…"tr"), a Muun scheme, "sp" for a silent payment output, or empty
    kind: String }

/// The vault's addresses: index 0 for a fixed vault; for a rotating one, each chain from 0 to its next
/// unused position plus `ahead` more, so the ones beyond can be seen and handed out early.
#[tauri::command]
fn vault_addresses(name: String, ahead: Option<u32>) -> R<Vec<AddrRow>> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    if !wallet::rotates(v) { return Ok(vec![AddrRow { index: 0, position: 0, chain: "receive", address: wallet::address_at(v, 0)?, current: true, future: false, kind: String::new() }]); }
    let ahead = ahead.unwrap_or(0).min(200);
    let mut out = Vec::new();
    // every scheme the vault walks (wallet.rs scan_bases): a plain xpub's kinds, Muun's schemes — each its own list
    for s in 0..wallet::schemes(v) as u32 {
        let kind = v.watch.as_ref().and_then(|w| w.kinds.get(s as usize).cloned()).or_else(|| v.muun.as_ref().map(|_| format!("{:?}", wallet::MUUN_SCHEMES[s as usize]).to_lowercase())).unwrap_or_default();
        let scheme = s << wallet::SCHEME_SHIFT;
        for (base, chain, next) in [(scheme, "receive", v.next), (scheme | wallet::CHANGE, "change", v.next_change)] {
            for p in 0..=next + ahead {
                out.push(AddrRow { index: base | p, position: p, chain, address: wallet::address_at(v, base | p)?, current: p == next, future: p > next, kind: kind.clone() });
            }
        }
    }
    // silent payment outputs found are addresses too — each one's, made by its sender, listed as it was found
    if let Some(sp) = v.watch.as_ref().and_then(|w| w.sp.as_ref()) {
        for i in 0..sp.found.len() as u32 {
            out.push(AddrRow { index: wallet::SP_SCHEME | i, position: i, chain: "receive", address: wallet::address_at(v, wallet::SP_SCHEME | i)?, current: false, future: false, kind: "sp".into() });
        }
    }
    Ok(out)
}

/// Sign a message with the plugged-in card's own key: one PIN, one touch. Nothing to do with a vault.
#[tauri::command]
async fn message_sign_key(reader: String, pin: String, message: String) -> R<message::KeySig> {
    block(move || {
        let s = wallet::load()?;
        let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that card is no longer plugged in")?;
        let pub_hex = card.pubkey.ok_or("this card has no signing key")?;
        let digest = message::legacy_digest(&message);
        let (r, sg) = cards::sign_digest(&reader, &pin, &digest).map_err(|e| e.to_string())?;
        message::key_signature(&pub_hex, wallet::network_of(&s.settings.network), &message, &r, &sg)
    }).await
}

/// Stage a BIP 322 proof for one of the vault's addresses. It then goes through the Sign screen like a spend.
#[tauri::command]
fn message_stage(name: String, index: u32, message: String) -> R<wallet::StagedMessage> {
    let mut s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone(); cards_only(&v, "Signing a message")?;
    if message.trim().is_empty() { return Err("write the message first".into()); }
    let d = wallet::parse(&wallet::descriptor_at(&v, index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?;
    let spk = d.script_pubkey();
    let ws = if v.keys.len() > 1 { Some(d.explicit_script().map_err(|e| e.to_string())?) } else { None };
    let psbt = message::to_sign_psbt(&spk, ws, &message)?;
    let staged = wallet::StagedMessage { vault: v.name.clone(), address: wallet::address_at(&v, index)?, message, index };
    if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == v.name) { if wallet::is_change(index) { vm.scan_max_change = vm.scan_max_change.max(wallet::position(index)); } else { vm.scan_max = vm.scan_max.max(index); } }
    s.last_psbt = Some(psbt.to_string());
    s.last_message = Some(staged.clone());
    wallet::save(&s)?;
    Ok(staged)
}

#[derive(Serialize)]
struct MessageDone { address: String, message: String, signature: String }

/// Every signature is in: turn the finished proof into the base64 BIP 322 signature and clear it.
#[tauri::command]
fn message_finish(name: String) -> R<MessageDone> {
    let mut s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
    let st = s.last_message.clone().ok_or("no message is staged")?;
    let psbt = s.last_psbt.clone().ok_or("no message is staged")?;
    let tx = wallet::finalize(&psbt)?;
    let signature = message::encode_witness(&tx)?;
    let check = message::verify(&st.address, &st.message, &signature, wallet::network_of(&v.network))?;
    if !check.ok { return Err(format!("the finished proof does not verify: {}", check.detail)); }
    s.last_psbt = None;
    s.last_message = None;
    wallet::save(&s)?;
    Ok(MessageDone { address: st.address, message: st.message, signature })
}

#[tauri::command]
fn message_verify(address: String, message: String, signature: String) -> R<message::Verified> {
    let s = wallet::load()?;
    message::verify(&address, &message, &signature, wallet::network_of(&s.settings.network))
}

#[tauri::command]
fn notify_test(app: tauri::AppHandle) -> R<String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification().builder().title("Any Two Keys").body("Notifications reach you. Arrivals, spends and confirmations will look like this.").show().map_err(|e| format!("macOS refused the notification: {e}"))?;
    // show() hands the notification to macOS on a spawned task and drops the result: "sent" is all we can say.
    watch::log("notify_test: sent");
    Ok("Sent. If no banner appeared, look in Notification Centre (click the clock): a Focus such as Do Not Disturb delivers it there silently. To get banners during a Focus, add Any Two Keys under System Settings › Focus › Allowed Apps. If it is not in Notification Centre either, allow it under System Settings › Notifications › Any Two Keys.".into())
}

// ---------- the seal: the recovery record split across the cards (seal.rs) ----------
fn seal_record(v: &Vault) -> seal::Record {
    seal::Record { network: v.network.clone(), threshold: v.threshold, pubkeys: v.keys.iter().map(|k| k.pubkey.clone()).collect(), chain_code: v.chain_code.clone(),
        name: v.name.clone(), key_names: v.keys.iter().map(|k| k.name.clone()).collect() }
}
fn seal_id(v: &Vault) -> String {
    seal::vault_id(&v.network, v.threshold, &v.keys.iter().map(|k| k.pubkey.clone()).collect::<Vec<_>>(), v.chain_code.as_deref())
}
fn points(es: &[&seal::Entry]) -> R<Vec<(u8, Vec<u8>)>> {
    es.iter().map(|e| Ok((e.x, hex::decode(&e.share).map_err(|e| e.to_string())?))).collect()
}
/// The first k-subset of `es` that rebuilds a record, with all n shares re-made from it.
fn seal_combine(es: &[&seal::Entry]) -> Option<(seal::Record, Vec<String>)> {
    let k = es.first()?.k as usize;
    if k == 0 || es.len() < k { return None; }
    let mut pick: Vec<usize> = (0..k).collect();
    loop {
        let chosen: Vec<&seal::Entry> = pick.iter().map(|i| es[*i]).collect();
        if let Ok(pts) = points(&chosen) {
            if let Ok(rec) = seal::interpolate(&pts, 0).and_then(|b| seal::decode(&b)) {
                let all = (1..=rec.pubkeys.len() as u8).map(|x| seal::interpolate(&pts, x).map(hex::encode)).collect::<Result<Vec<_>, _>>().ok()?;
                return Some((rec, all));
            }
        }
        // next combination of k indexes out of es.len()
        let mut i = k;
        loop { if i == 0 { return None; } i -= 1; if pick[i] != i + es.len() - k { break; } }
        pick[i] += 1;
        for j in i + 1..k { pick[j] = pick[j - 1] + 1; }
    }
}

/// Plugged-in cards. "No reader" is a real empty answer; any other failure must not pass for one, or a vault
/// whose cards could not be read would be given a second, incompatible set of shares.
fn seal_cards() -> R<Vec<cards::Sealed>> {
    match cards::read_sealed() {
        Ok(c) => Ok(c),
        Err(e) => Err(format!("could not read the keys: {e}")),
    }
}

/// The vault's shares, made once. A vault restored from paper on a second computer has none: adopt the ones
/// already on its cards when k of them are plugged in, rather than sealing a second, incompatible set.
fn seal_shares(v: &Vault, cards: &[cards::Sealed]) -> R<Option<Vec<String>>> {
    if !v.seal.shares.is_empty() { return Ok(Some(v.seal.shares.clone())); }
    let id = seal_id(v);
    let on_cards: Vec<seal::Entry> = cards.iter().filter_map(|c| seal::parse_container(&c.container).ok()).flatten().filter(|e| e.id == id).collect();
    if !on_cards.is_empty() {
        // locked shares cannot be read without their PINs: adopting those goes through Restore › From the keys
        let on_cards: Vec<seal::Entry> = on_cards.into_iter().filter(|e| !e.locked).collect();
        return match seal_combine(&on_cards.iter().collect::<Vec<_>>()) {
            Some((rec, all)) if rec.pubkeys == seal_record(v).pubkeys => Ok(Some(all)),
            _ => Ok(None),   // cards carry an earlier sealing we cannot rebuild yet
        };
    }
    use bitcoin::secp256k1::rand::RngCore;
    let secret = seal::encode(&seal_record(v))?;
    let mut random = vec![0u8; (v.threshold - 1) * secret.len()];
    bitcoin::secp256k1::rand::rngs::OsRng.fill_bytes(&mut random);
    let shares = seal::split(&secret, v.threshold, v.keys.len(), &random)?;
    // never hand out shares that do not come back: rebuild from the last k before trusting them
    let last: Vec<(u8, Vec<u8>)> = (v.keys.len() - v.threshold..v.keys.len()).map(|i| (i as u8 + 1, shares[i].clone())).collect();
    if seal::decode(&seal::interpolate(&last, 0)?)? != seal_record(v) { return Err("the split did not rebuild; nothing was written".into()); }
    Ok(Some(shares.iter().map(hex::encode).collect()))
}

#[derive(Serialize)]
struct SealKey { name: String, pubkey: String, here: bool, state: String }
#[derive(Serialize)]
struct SealStatus { id: String, threshold: usize, keys: Vec<SealKey>, sealed: usize, open: usize, earlier: bool }

#[tauri::command]
async fn seal_status(name: String) -> R<SealStatus> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone(); cards_only(&v, "Sealing")?;
        let cards = seal_cards()?;
        let shares = seal_shares(&v, &cards)?;
        let id = seal_id(&v);
        let mut sealed = v.seal.sealed.clone();
        let keys: Vec<SealKey> = v.keys.iter().enumerate().map(|(i, k)| {
            let card = cards.iter().find(|c| c.pubkey.as_deref() == Some(k.pubkey.as_str()));
            let state = match card {
                None => if sealed.contains(&k.pubkey) { "sealed" } else { "unsealed" },
                Some(c) => match seal::parse_container(&c.container) {
                    Err(_) => "foreign",
                    Ok(es) => match (es.iter().find(|e| e.id == id), &shares) {
                        // a locked share cannot be compared without the PIN; its place and vault id are what can be checked
                        (Some(e), _) if e.locked && e.x as usize == i + 1 => { if !sealed.contains(&k.pubkey) { sealed.push(k.pubkey.clone()); } "sealed" }
                        (Some(e), Some(sh)) if e.share == sh[i] && e.x as usize == i + 1 => { if !sealed.contains(&k.pubkey) { sealed.push(k.pubkey.clone()); } "open" }
                        (Some(_), _) => { sealed.retain(|p| p != &k.pubkey); "other" }
                        (None, _) => { sealed.retain(|p| p != &k.pubkey); "unsealed" }
                    },
                },
            };
            SealKey { name: k.name.clone(), pubkey: k.pubkey.clone(), here: card.is_some(), state: state.into() }
        }).collect();
        let id2 = id.clone();
        let adopted = v.seal.shares.is_empty() && cards.iter().filter_map(|c| seal::parse_container(&c.container).ok()).flatten().any(|e| e.id == id2 && !e.locked);
        let shares_keep = if adopted { shares.clone() } else { None };   // fresh shares are saved by the first successful write, not by looking
        if sealed != v.seal.sealed || shares_keep.is_some() {
            let (nm, sh, sd) = (v.name.clone(), shares_keep, sealed.clone());
            wallet::update(move |s| if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == nm) { if vm.seal.shares.is_empty() { if let Some(sh) = sh { vm.seal.shares = sh; } } vm.seal.sealed = sd; })?;
        }
        Ok(SealStatus { id, threshold: v.threshold, sealed: keys.iter().filter(|k| k.state == "sealed" || k.state == "open").count(), open: keys.iter().filter(|k| k.state == "open").count(), earlier: shares.is_none(), keys })
    }).await
}

/// Write this vault's share onto the card in `reader`, LOCKED under a secret the card only gives up after its user PIN.
/// `pin` is that PIN (it makes or reads the secret); `admin_pin` writes the certificate object. `replace` overwrites a share
/// from a different sealing. An unlocked share of the same sealing is simply rewritten locked.
#[tauri::command]
async fn seal_write(name: String, reader: String, admin_pin: String, pin: String, replace: bool) -> R<String> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone(); cards_only(&v, "Sealing")?;
        let cards = seal_cards()?;
        let card = cards.iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
        let i = v.keys.iter().position(|k| Some(k.pubkey.as_str()) == card.pubkey.as_deref()).ok_or("that key is not one of this vault's")?;
        let mut v2 = v.clone();
        if replace && seal_shares(&v, &cards)?.is_none() { v2.seal.shares.clear(); }
        let shares = match seal_shares(&v2, if replace { &[] } else { &cards })? { Some(sh) => sh, None => return Err("This vault's cards carry shares from an earlier sealing. Plug in enough of them together to adopt it, or reseal every card.".into()) };
        let id = seal_id(&v);
        let mut entries = seal::parse_container(&card.container)?;
        if pin.is_empty() { return Err("enter this key's own PIN as well: it locks the share, so that nobody who only HOLDS the key can read it".into()); }
        if let Some(e) = entries.iter().find(|e| e.id == id) {
            if e.locked && !replace { return Ok("already sealed and locked".into()); }
            if !e.locked && e.share != shares[i] && !replace { return Err("This key already carries a different share of this vault. Reseal every card to replace it.".into()); }
        }
        let key = cards::seal_key(&reader, &pin, true).map_err(|e| e.to_string())?.ok_or("the key would not keep a secret for the seal")?;
        if let Some(pk) = &card.pubkey { learn_card(pk, card.serial, &key); }   // a sealed key can open this app too
        use bitcoin::secp256k1::rand::RngCore;
        let mut nonce = [0u8; 8];
        bitcoin::secp256k1::rand::rngs::OsRng.fill_bytes(&mut nonce);
        let plain = hex::decode(&shares[i]).map_err(|e| e.to_string())?;
        let body = seal::lock_share(&key, &id, v.threshold as u8, i as u8 + 1, &plain, nonce)?;
        // never write a lock that has not been seen to open
        if seal::unlock_share(&key, &id, v.threshold as u8, i as u8 + 1, &body)? != plain { return Err("the lock did not open again; nothing was written".into()); }
        entries.retain(|e| e.id != id);
        entries.push(seal::Entry { id, k: v.threshold as u8, x: i as u8 + 1, share: hex::encode(body), locked: true });
        let data = seal::build_container(&entries)?;
        if data.len() > card.room { return Err(format!("this key has no room left ({} of {} bytes)", data.len(), card.room)); }
        cards::write_sealed(&reader, &admin_pin, &card.container, &data).map_err(|e| e.to_string())?;
        let (nm, pk) = (v.name.clone(), v.keys[i].pubkey.clone());
        wallet::update(move |s| if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == nm) {
            if vm.seal.shares != shares { vm.seal.shares = shares; vm.seal.sealed.clear(); }
            if !vm.seal.sealed.contains(&pk) { vm.seal.sealed.push(pk); }
        })?;
        Ok(format!("sealed and locked, {} bytes on the key", data.len()))
    }).await
}

#[derive(Serialize, Deserialize, Clone)]
struct Found { pubkey: String, serial: u32, entry: seal::Entry }
#[derive(Serialize)]
struct SealRead { cards: usize, foreign: Vec<u32>, found: Vec<Found> }

/// Every share on every plugged-in card. No PIN: the certificate object is readable by anyone holding the card.
#[tauri::command]
async fn seal_read() -> R<SealRead> {
    block(|| {
        let cards = seal_cards()?;
        let mut out = SealRead { cards: cards.len(), foreign: vec![], found: vec![] };
        for c in &cards {
            match seal::parse_container(&c.container) {
                Err(_) => out.foreign.push(c.serial),
                Ok(es) => for e in es { out.found.push(Found { pubkey: c.pubkey.clone().unwrap_or_default(), serial: c.serial, entry: e }); },
            }
        }
        Ok(out)
    }).await
}

#[derive(Serialize)]
struct Candidate { id: String, have: usize, locked: usize, need: usize, record: Option<seal::Record>, line: Option<String>, address: Option<String>, known_as: Option<String> }

fn seal_vault(rec: &seal::Record, name: String, shares: Vec<String>, sealed: Vec<String>) -> R<Vault> {
    let descriptor = wallet::descriptor_for(rec.threshold, &rec.pubkeys)?;
    let mut v = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name, network: rec.network.clone(), threshold: rec.threshold,
        keys: rec.pubkeys.iter().zip(&rec.key_names).map(|(p, n)| wallet::KeyRef { name: n.clone(), serial: 0, pubkey: p.clone(), device: None }).collect(),
        descriptor, address: String::new(), created: now(), chain_code: rec.chain_code.clone(), next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0,
        seal: wallet::Seal { shares, sealed }, ext: None, cost_method: None, entity: None, exchange: None };
    v.address = wallet::address_at(&v, 0)?;
    Ok(v)
}

/// A share must sit on the card whose key holds that position in the record, or it was copied from elsewhere.
fn seal_check(rec: &seal::Record, found: &[Found]) -> R<()> {
    for f in found { if rec.pubkeys.get(f.entry.x as usize - 1) != Some(&f.pubkey) { return Err(format!("the share on key {} does not belong to that key", f.serial)); } }
    Ok(())
}

/// What the shares collected so far (possibly over several card swaps) can rebuild.
#[tauri::command]
fn seal_preview(found: Vec<Found>) -> R<Vec<Candidate>> {
    let s = wallet::load()?;
    let mut ids: Vec<String> = found.iter().map(|f| f.entry.id.clone()).collect();
    ids.sort(); ids.dedup();
    Ok(ids.into_iter().map(|id| {
        let all: Vec<&Found> = found.iter().filter(|f| f.entry.id == id).collect();
        let need = all[0].entry.k as usize;
        let locked = all.iter().filter(|f| f.entry.locked).count();
        let mine: Vec<&Found> = all.into_iter().filter(|f| !f.entry.locked).collect();
        let built = seal_combine(&mine.iter().map(|f| &f.entry).collect::<Vec<_>>());
        let known_as = s.vaults.iter().find(|v| seal_id(v) == id).map(|v| v.name.clone());
        match built.and_then(|(rec, sh)| seal_vault(&rec, rec.name.clone(), sh, vec![]).ok().map(|v| (rec, v))) {
            Some((rec, v)) => Candidate { id, have: mine.len(), locked, need, line: Some(wallet::recovery_line(&v)), address: Some(v.address.clone()), record: Some(rec), known_as },
            None => Candidate { id, have: mine.len(), locked, need, record: None, line: None, address: None, known_as },
        }
    }).collect())
}

// ------------------------------------------------------------------- lock --
// What this computer keeps is sealed (lockbox.rs). These are the ways in, and the settings for them.

/// Location Services are listened to only while the setting is on. The manager lives on the main thread.
fn location_follow(app: &tauri::AppHandle, on: bool) { let _ = app.run_on_main_thread(move || if on { location::start() } else { location::stop() }); }

/// After the app opens (the setting is inside the sealed store, so not before): start listening if the person asked for it.
#[tauri::command]
fn location_status(app: tauri::AppHandle) -> R<String> {
    let on = wallet::load()?.settings.location;
    if on && location::state() == "off" { location_follow(&app, true); return Ok("asking".into()); }
    Ok(if on { location::state() } else { "off".into() })
}

#[derive(Serialize)]
struct Here { lat: f64, lon: f64, acc: f64, name: Option<String> }

/// Where this Mac is now, for the one transaction the person is looking at — asked for by a tap, so it asks Location
/// Services once even when places are not recorded automatically, and stops listening again straight after. The
/// name is worked out here from the built-in list of towns: nothing goes to any server.
#[tauri::command]
async fn location_now(app: tauri::AppHandle) -> R<Here> {
    let following = wallet::load()?.settings.location;
    // Places on and listening: its last fix is right to within 200 m however old (it reports on movement), so it
    // answers at once. Waiting for a NEW one, as this did, waited for a report that comes only after moving.
    if following && location::state() == "allowed" { if let Some(f) = location::last() {
        let _ = app.run_on_main_thread(location::nudge_main);   // and freshen it for next time
        return Ok(Here { lat: f.lat, lon: f.lon, acc: f.acc, name: context::place(f.lat, f.lon) });
    } }
    let started = location::fresh(now(), 120).is_none() && location::state() == "off";
    if started { location_follow(&app, true); } else { let _ = app.run_on_main_thread(location::nudge_main); }   // one reading now, not after 200 m
    // the system answers on the main thread; this waits for it off the main thread
    let fix = block(move || -> R<Option<context::Fix>> {
        let t = std::time::Instant::now();
        Ok(loop {
            if let Some(f) = location::fresh(now(), 120) { break Some(f); }
            let st = location::state();
            if st == "denied" || st.starts_with("unavailable") || t.elapsed() > std::time::Duration::from_secs(15) { break None; }
            std::thread::sleep(std::time::Duration::from_millis(250));
        })
    }).await?;
    let st = location::state();
    // while macOS is still asking the person, keep listening: stopping now would lose their answer
    if started && !following && st != "asking" { location_follow(&app, false); }
    let f = fix.ok_or_else(|| match st.as_str() {
        "denied" => "Location Services are off for Any Two Keys. Turn them on in System Settings › Privacy & Security › Location Services, then try again.".to_string(),
        "asking" => "macOS is asking whether Any Two Keys may use your location. Answer its prompt (it may be behind this window), then tap the button again.".to_string(),
        s if s.starts_with("unavailable") => "This computer cannot say where it is.".to_string(),
        _ => format!("Location Services let Any Two Keys ask, but no position came within 15 seconds{}. Check that Location Services are on for this Mac (the switch at the top of System Settings › Privacy & Security › Location Services) and that Wi-Fi is on — a Mac finds itself from nearby networks — then try again.",
            location::last_error().map(|c| format!(" (Core Location error {c})")).unwrap_or_default()),
    })?;
    Ok(Here { lat: f.lat, lon: f.lon, acc: f.acc, name: context::place(f.lat, f.lon) })
}

/// What this computer would record now, for the screen that asks whether to keep places: the NAME only.
#[tauri::command]
fn location_preview() -> R<Option<String>> { Ok(location::fresh(now(), 1800).and_then(|f| context::place(f.lat, f.lon))) }

/// The picture for a place: tiles from OUR host, fetched here (never by the window), each kept sealed once fetched so a
/// place is asked for once; drawn here, handed over as a PNG. `Ok(None)`: no map to be had just now — the screen simply
/// shows none, because a map is a nicety and its absence is not an error worth a message.
#[derive(serde::Serialize)]
struct MapPicture { png: String, metres_per_px: f64, width: u32 }

#[tauri::command]
async fn tx_map(lat: f64, lon: f64, dark: bool) -> R<Option<MapPicture>> {
    block(move || {
        use bitcoin::base64::{self, Engine};
        let Some(png) = map_png(lat, lon, dark)? else { return Ok(None) };
        Ok(Some(MapPicture { png: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)), metres_per_px: map::metres_per_px(), width: map::W }))
    }).await
}

/// The picture for a place, drawn here from tiles kept sealed. `Ok(None)`: no map to be had just now.
fn map_png(lat: f64, lon: f64, dark: bool) -> R<Option<Vec<u8>>> {
    {
        if !(-85.0..=85.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) { return Ok(None); }
        let url = std::env::var("A2K_TILES").ok().unwrap_or_else(|| wallet::load().map(|s| s.settings.tiles).unwrap_or_default());
        if url.is_empty() || !lockbox::sealed_mode() { return Ok(None); }
        let (x, y, fx, fy) = map::locate(lat, lon, map::ZOOM);
        let src = map::Http { url: url.clone() };
        static HEAD: std::sync::Mutex<Option<(String, Vec<u8>)>> = std::sync::Mutex::new(None);
        let mut head: Option<Vec<u8>> = HEAD.lock().ok().and_then(|g| g.clone()).filter(|(u, _)| *u == url).map(|(_, h)| h);
        let dir = lockbox::dir().join("tiles"); std::fs::create_dir_all(&dir).ok();
        let mut tiles = Vec::new();
        for (dx, dy) in map::needed(lat, fx, fy) {
            let (tx, ty) = (x as i64 + dx as i64, y as i64 + dy as i64);
            if tx < 0 || ty < 0 || tx >= (1i64 << map::ZOOM) || ty >= (1i64 << map::ZOOM) { continue; }
            let path = dir.join(lockbox::blob_name(&format!("tile:{}/{tx}/{ty}", map::ZOOM))?);
            let bytes = match lockbox::read_sealed(&path, "tile") { Ok(Some(b)) => Some(b), _ => {
                if head.is_none() { use map::Source; match src.range(0, 16384) { Ok(h) => { if let Ok(mut g) = HEAD.lock() { *g = Some((url.clone(), h.clone())); } head = Some(h); } Err(_) => return Ok(None) } }
                match map::tile(&src, head.as_ref().unwrap(), map::ZOOM, tx as u32, ty as u32) { Ok(Some(b)) => { let _ = lockbox::write_sealed(&path, "tile", &b); Some(b) } Ok(None) => None, Err(_) => return Ok(None) } } };
            if let Some(b) = bytes { tiles.push((dx, dy, b)); }
        }
        if tiles.is_empty() { return Ok(None); }
        Ok(Some(map::draw(lat, &tiles, fx, fy, dark)?))
    }
}

/// A printable record of ONE transaction: what it was, what it was worth, your label, note, place and pictures, and
/// the chain's own facts under them. Everything on it is already on the screen; nothing is fetched that the screen
/// would not fetch. The pictures are embedded, so the file stands on its own.
#[tauri::command]
async fn tx_pdf(name: String, txid: String, height: i32, ccy: String) -> R<String> {
    if !(ccy.is_empty() || (ccy.len() == 3 && ccy.chars().all(|c| c.is_ascii_uppercase()))) { return Err("the currency is a three-letter code".into()); }
    let bytes = block({ let (name, txid, ccy) = (name.clone(), txid.clone(), ccy.clone()); move || tx_sheet(&name, &txid, height, &ccy) }).await?;
    let short: String = txid.chars().take(8).collect();
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save this transaction").set_file_name(format!("anytwokeys-{safe}-{short}.pdf")).add_filter("PDF", &["pdf"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

pub(crate) fn tx_sheet(name: &str, txid: &str, height: i32, ccy: &str) -> R<Vec<u8>> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
    let servers = wallet::servers_for(&s, &v.network);
    let d = activity::detail(&v, &servers, txid, height)?;
    let prices = if s.settings.custom { s.settings.prices.clone() } else { activity::PRICES.to_string() };
    let fiat_ok = v.network == "mainnet" && !ccy.is_empty() && !prices.is_empty();
    let (q_then, q_now) = if fiat_ok { (activity::quote_at(&prices, activity::Unit::Btc, ccy, d.time), activity::quote_at(&prices, activity::Unit::Btc, ccy, None)) } else { (None, None) };
    let (title, subtitle, blocks) = tx_blocks(&v, &d, &s.contacts, ccy, &q_then, &q_now, true);
    export::doc(&title, &subtitle, &blocks)
}

/// Everything that goes on the sheet, worked out from what this computer already knows: no network, no clock beyond
/// the printing date, so it can be tested as it will be printed. `with_pictures`: read and embed the files.
pub(crate) fn tx_blocks(v: &wallet::Vault, d: &activity::Detail, contacts: &[wallet::Contact], ccy: &str,
    q_then: &Option<activity::Quote>, q_now: &Option<activity::Quote>, with_pictures: bool) -> (String, String, Vec<export::Block>) {
    use export::Block;
    let txid = &d.txid;
    let key = format!("tx:{txid}");
    let (label, note) = (v.labels.get(&key).cloned().unwrap_or_default(), v.notes.get(&key).cloned().unwrap_or_default());
    let ctx = v.more.get(&key).and_then(|m| m.get("ctx")).filter(|c| c.get("removed").is_none()).cloned();

    let sats = |n: u64| { let t = n.to_string(); let mut o = String::new(); for (i, c) in t.chars().enumerate() { if i > 0 && (t.len() - i) % 3 == 0 { o.push(','); } o.push(c); } o };
    let money = |q: &Option<activity::Quote>| q.as_ref().map(|q| format!("{}{:.2} {ccy}", if d.net < 0 { "−" } else { "" }, (d.net.unsigned_abs() as f64) / 1e8 * q.price));

    let when = d.time.map(|t| format!("{} UTC", chrono_ish(t as u64))).unwrap_or_else(|| "not in a block yet".into());
    let conf = if d.height > 0 { format!("confirmed · {} block{} deep", sats((d.tip as i64 - d.height as i64 + 1).max(1) as u64), if d.tip as i64 - d.height as i64 + 1 == 1 { "" } else { "s" }) } else { "in the mempool".into() };
    let mut facts = vec![
        ("Amount".to_string(), format!("{}{} sats", if d.net > 0 { "+" } else if d.net < 0 { "−" } else { "" }, sats(d.net.unsigned_abs()))),
    ];
    if let Some(m) = money(&q_then) { facts.push(("Worth then".into(), format!("{m}  ({})", q_then.as_ref().unwrap().basis))); }
    if let Some(m) = money(&q_now) { facts.push(("Worth now".into(), format!("{m}  ({})", q_now.as_ref().unwrap().basis))); }
    facts.push(("When".into(), when));
    facts.push(("Status".into(), conf));
    facts.push(("Vault".into(), format!("{} · {} · {} of {} keys", v.name, v.network, v.threshold, v.keys.len())));

    let book: Vec<&wallet::Contact> = contacts.iter().filter(|c| c.network == v.network).collect();
    let who = |a: &Option<String>| a.as_ref().and_then(|a| book.iter().find(|c| c.address.eq_ignore_ascii_case(a)).map(|c| format!("  ({})", c.name))).unwrap_or_default();
    let place_of = |i: u32| if i >= wallet::CHANGE { format!("  ({} · change #{})", v.name, i - wallet::CHANGE) } else { format!("  ({} · receive #{})", v.name, i) };
    let line = |a: &Option<String>, ours: Option<u32>, n: u64| format!("{}{}  {} sats", a.clone().unwrap_or_else(|| "no address".into()), ours.map(place_of).unwrap_or_else(|| who(a)), sats(n));
    let ours_in: Vec<&activity::TxInput> = d.inputs.iter().filter(|i| i.ours.is_some()).collect();
    let (foreign_out, ours_out): (Vec<_>, Vec<_>) = d.outputs.iter().partition(|o| o.ours.is_none());
    if ours_in.is_empty() {
        facts.push(("From".into(), format!("outside this vault · {} input{}", d.inputs.len(), if d.inputs.len() == 1 { "" } else { "s" })));
        facts.push(("To".into(), ours_out.iter().map(|o| line(&o.address, o.ours, o.sats)).collect::<Vec<_>>().join("; ")));
        facts.push(("Fee".into(), d.fee.map(|f| format!("{} sats, paid by the sender", sats(f))).unwrap_or_else(|| "paid by the sender".into())));
    } else {
        facts.push(("To".into(), if foreign_out.is_empty() { "nowhere outside this vault: the coins moved between its own addresses".into() } else { foreign_out.iter().map(|o| line(&o.address, o.ours, o.sats)).collect::<Vec<_>>().join("; ") }));
        if !ours_out.is_empty() { facts.push(("Change".into(), ours_out.iter().map(|o| line(&o.address, o.ours, o.sats)).collect::<Vec<_>>().join("; "))); }
        facts.push(("Fee".into(), match (d.fee, d.fee_rate) { (Some(f), Some(r)) => format!("{} sats · {r:.2} sat/vB", sats(f)), (Some(f), None) => format!("{} sats", sats(f)), _ => "not known".into() }));
        let signers: Vec<String> = { let mut v: Vec<String> = ours_in.iter().flat_map(|i| i.signers.clone()).collect(); v.dedup(); v.dedup(); v };
        facts.push(("Signed by".into(), if signers.is_empty() { "could not be read from the signatures".into() } else { format!("{}  (read from the signatures on the transaction)", signers.join(" and ")) }));
    }

    let title = if label.is_empty() { format!("{} · {}{} sats", d.time.map(|t| chrono_ish(t as u64)).unwrap_or_else(|| "Unconfirmed".into()), if d.net > 0 { "+" } else if d.net < 0 { "−" } else { "" }, sats(d.net.unsigned_abs())) } else { label.clone() };
    let mut blocks = vec![Block::Facts(facts)];
    // the label is the title already; printing it twice is noise
    if !note.trim().is_empty() { blocks.push(Block::Heading("Your note".into())); blocks.push(Block::Para(note)); }

    // where and on what, with the map as it is drawn on screen
    if let Some(c) = &ctx {
        let str_of = |k: &str| c.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let mut kv = Vec::new();
        let how = match c.get("how").and_then(|h| h.as_str()) { Some("made") => "Made on", Some("seen") => "First seen on", _ => "Noted on" };
        if let Some(p) = str_of("place") { kv.push(("Place".to_string(), p)); }
        if let Some(g) = c.get("geo") { if let (Some(la), Some(lo)) = (g.get("lat").and_then(|x| x.as_f64()), g.get("lon").and_then(|x| x.as_f64())) {
            kv.push(("Position".into(), format!("{la:.3}, {lo:.3}{}", g.get("acc").and_then(|a| a.as_f64()).filter(|a| *a > 0.0).map(|a| format!("  (to about {a:.0} m)")).unwrap_or_default())));
        } }
        if let Some(dev) = c.get("device") {
            let d2 = |k: &str| dev.get(k).and_then(|x| x.as_str()).unwrap_or("");
            kv.push((how.to_string(), format!("{}  ({})", d2("name"), [d2("model"), d2("os"), &format!("Any Two Keys {}", d2("app"))].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · "))));
        }
        if c.get("how").and_then(|h| h.as_str()) == Some("seen") { kv.push((String::new(), "A deposit happens wherever the sender was; this is only where this computer was when it noticed.".into())); }
        if !kv.is_empty() { blocks.push(Block::Heading("Where and on what".into())); blocks.push(Block::Facts(kv)); }
        if let Some(g) = c.get("geo").filter(|_| with_pictures) { if let (Some(la), Some(lo)) = (g.get("lat").and_then(|x| x.as_f64()), g.get("lon").and_then(|x| x.as_f64())) {
            if let Ok(Some(png)) = map_png(la, lo, false) { if let Ok((j, w, h)) = export::jpeg_for_print(&png, 1200) {
                blocks.push(Block::Jpeg { data: j, w, h, caption: "Map data © OpenStreetMap contributors. The place is marked at the centre.".into(), wide: false });
            } }
        } }
    }

    blocks.extend(file_blocks(v, &key, with_pictures));


    blocks.push(Block::Rule);
    blocks.push(Block::Heading("The chain's own facts".into()));
    blocks.push(Block::Facts(vec![
        ("Transaction".into(), d.txid.clone()),
        ("Witness id".into(), d.wtxid.clone()),
        ("Block".into(), match (&d.block, d.position) { (Some(b), Some(p)) => format!("{} · {}  (position {})", sats(d.height as u64), b, sats(p as u64)), (Some(b), None) => format!("{} · {}", sats(d.height as u64), b), _ => "not in a block yet".into() }),
        ("Inclusion".into(), if d.proof == "proved" { format!("proved: this computer's node gave a merkle path that hashes to the root in block {}'s header", sats(d.height as u64)) } else { d.proof.clone() }),
        ("Size".into(), format!("{} B · {} vB · {} WU", sats(d.size as u64), sats(d.vsize as u64), sats(d.weight))),
        ("Replaceable".into(), if d.rbf { "signalled (RBF)".into() } else { "not signalled".to_string() }),
    ]));
    blocks.push(Block::Heading("The transaction itself".into()));
    blocks.push(Block::Mono(d.hex.clone()));
    blocks.push(Block::Para("Anyone can check this record: the transaction above is the one the chain holds, and its id is printed with it.".into()));

    (title, format!("{} · printed {}", v.name, export::ymd(now())), blocks)
}

/// The pictures kept with a record, printed, and a line for every other file — for any record's sheet.
pub(crate) fn file_blocks(v: &wallet::Vault, key: &str, with_pictures: bool) -> Vec<export::Block> {
    use export::Block;
    let mut blocks = Vec::new();
    let files = v.files.get(key).cloned().unwrap_or_default();
    let (mut shown, mut listed) = (false, Vec::new());
    for e in &files {
        let (nm, mime, hash) = (e.get("name").and_then(|x| x.as_str()).unwrap_or("file").to_string(), e.get("mime").and_then(|x| x.as_str()).unwrap_or("").to_string(), e.get("sha256").and_then(|x| x.as_str()).unwrap_or("").to_string());
        let size = e.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
        let here = with_pictures && attach::have(&hash);
        if mime.starts_with("image/") && here {
            if let Ok(bytes) = attach::read(&hash) { if let Ok((j, w, h)) = export::jpeg_for_print(&bytes, 1400) {
                if !shown { blocks.push(Block::Heading("Pictures".into())); shown = true; }
                blocks.push(Block::Jpeg { data: j, w, h, caption: nm.clone(), wide: true });
                continue;
            } }
        }
        listed.push(format!("{nm} · {} KB{}", size / 1024, if here || !with_pictures { "" } else { " · not on this computer" }));
    }
    if !listed.is_empty() { blocks.push(Block::Heading("Other files kept with this".into())); blocks.push(Block::Para(listed.join("\n"))); }
    blocks
}

/// One block of a report the window lays out: facts, a heading, a paragraph, or a chart.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum BlockIn { Facts { rows: Vec<(String, String)> }, Heading { text: String }, Para { text: String }, Chart { chart: ChartIn } }

/// A printable report of a whole vault: what the screen worked out (its figures, charts, coins and every
/// transaction, passed in so the sheet says what the screen says), laid out as a PDF. The recovery line is not on
/// it — that is the recovery sheet's job, and a report is shared more freely.
#[tauri::command]
async fn report_pdf(title: String, subtitle: String, blocks: Vec<BlockIn>, file: String) -> R<String> {
    let bytes = block(move || -> R<Vec<u8>> {
        use export::Block;
        let out: Vec<Block> = blocks.into_iter().map(|b| match b {
            BlockIn::Facts { rows } => Block::Facts(rows), BlockIn::Heading { text } => Block::Heading(text), BlockIn::Para { text } => Block::Para(text),
            BlockIn::Chart { chart: c } => Block::Chart { title: c.title, series: c.series.into_iter().map(|s| (s.name, series_rgb(&s.color), s.pts, s.step)).collect(),
                lo: c.lo, hi: c.hi, lo_label: c.lo_label, hi_label: c.hi_label, from_label: c.from_label, to_label: c.to_label },
        }).collect();
        export::doc(&title, &subtitle, &out)
    }).await?;
    let safe: String = file.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save the report").set_file_name(format!("anytwokeys-{safe}.pdf")).add_filter("PDF", &["pdf"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[derive(Serialize)]
struct Exposure { /// false: a wallet with nothing on this chain to assess (Spark, Liquid, an exchange, a node, a statement)
    applies: bool, rows: Vec<quantum::Row>, threshold: usize, keys: usize,
    /// how one address's keys relate to the next: "tweak" (this app's rotating card keys) · "bip32" (extended keys) · "fixed" (one address)
    scheme: &'static str,
    /// keys of an extended-key vault that are the same at every address (a card in a mixed vault)
    fixed_keys: usize }

/// Which addresses of this vault have their public keys published, from the transactions the sync already read
/// (quantum.rs has the definition). `history` is the vault's, as the screen holds it: (txid, height, index).
#[tauri::command]
async fn vault_exposure(name: String, history: Vec<(String, i32, u32)>) -> R<Exposure> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        if v.spark.is_some() || v.liquid.is_some() || v.exchange.is_some() || v.node.is_some() || v.statement.is_some() {
            return Ok(Exposure { applies: false, rows: Vec::new(), threshold: 0, keys: 0, scheme: "", fixed_keys: 0 });
        }
        let ext = match &v.ext { Some(e) => wallet::ext_parse(e).ok().flatten(), None => None };
        let (threshold, keys, scheme, fixed_keys) = match (&ext, v.watch.is_some(), v.muun.is_some()) {
            (Some(i), _, _) => (i.threshold, i.keys.len(), "bip32", i.keys.iter().filter(|k| k.fixed).count()),
            (None, true, _) => (1, 1, "bip32", 0),
            (None, _, true) => (2, 2, "bip32", 0),
            _ => (v.threshold, v.keys.len(), if wallet::cc_of(&v).is_some() { "tweak" } else { "fixed" }, 0),
        };
        let mut idx: Vec<u32> = history.iter().map(|(_, _, i)| *i).collect(); idx.sort_unstable(); idx.dedup();
        let scripts = idx.iter().map(|&i| wallet::script_at(&v, i).map(|sp| (i, sp))).collect::<R<Vec<_>>>()?;
        let mut seen = std::collections::HashSet::new();
        let ids = history.iter().filter(|(t, _, _)| seen.insert(t.clone())).map(|(t, _, _)| t.parse::<bitcoin::Txid>().map_err(|e| e.to_string())).collect::<R<Vec<_>>>()?;
        let confirmed: std::collections::HashSet<bitcoin::Txid> = history.iter().filter(|(_, h, _)| *h > 0).filter_map(|(t, _, _)| t.parse::<bitcoin::Txid>().ok()).collect();
        let txs = chain::transactions_kept(&wallet::servers_for(&s, &v.network), &v.network, &ids, &|i| confirmed.contains(i))?;
        let by_id: std::collections::HashMap<bitcoin::Txid, bitcoin::Transaction> = ids.into_iter().zip(txs).collect();
        // the keys in each address's script, where this vault's kind lets them be listed (card vaults, extended-key vaults)
        let listable = v.watch.is_none() && v.muun.is_none();
        let rows = quantum::classify(&scripts, &history, &by_id, |i| if listable { wallet::keys_at(&v, i).ok() } else { None });
        Ok(Exposure { applies: true, rows, threshold, keys, scheme, fixed_keys })
    }).await
}

/// An address's balance over time, as the flow of each transaction that touched it (see activity::address_flow).
#[tauri::command]
async fn address_flow(name: String, index: u32, history: Vec<(String, i32)>) -> R<Vec<activity::Flow>> {
    block(move || {
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        activity::address_flow(&v, &wallet::servers_for(&s, &v.network), &history, index)
    }).await
}

#[derive(Deserialize)]
struct SeriesIn { name: String, color: String, pts: Vec<(f64, f64)>, #[serde(default)] step: bool }
/// A series colour as the screen names it: "cost", "value", or "#rrggbb" (the provenance status colours).
fn series_rgb(c: &str) -> [f32; 3] {
    if c == "cost" { return export::COST_RGB; }
    if let Some(h) = c.strip_prefix('#') { if h.len() == 6 { if let Ok(n) = u32::from_str_radix(h, 16) { return [((n >> 16) & 255) as f32 / 255.0, ((n >> 8) & 255) as f32 / 255.0, (n & 255) as f32 / 255.0]; } } }
    export::VALUE_RGB
}
#[derive(Deserialize)]
struct ChartIn { title: String, series: Vec<SeriesIn>, lo: f64, hi: f64, lo_label: String, hi_label: String, from_label: String, to_label: String }

/// A printable record of one coin or one address: the figures the screen worked out (cost, worth, gain — passed in,
/// so the sheet says exactly what the screen says), its chart, and everything kept with it: label, note, pictures,
/// files. `key` is the record's own key ("output:txid:vout" or "addr:…").
#[tauri::command]
async fn record_pdf(name: String, key: String, title: String, subtitle: String, facts: Vec<(String, String)>, sections: Vec<(String, Vec<(String, String)>)>, charts: Vec<ChartIn>, file: String) -> R<String> {
    if !(key.starts_with("output:") || key.starts_with("addr:")) { return Err("that is not a coin or an address".into()); }
    let bytes = block(move || -> R<Vec<u8>> {
        use export::Block;
        let s = wallet::load()?;
        let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
        let mut blocks = vec![Block::Facts(facts)];
        for c in charts {
            let series = c.series.into_iter().map(|s| (s.name, series_rgb(&s.color), s.pts, s.step)).collect();
            blocks.push(Block::Chart { title: c.title, series, lo: c.lo, hi: c.hi, lo_label: c.lo_label, hi_label: c.hi_label, from_label: c.from_label, to_label: c.to_label });
        }
        for (h, kv) in sections { if !kv.is_empty() { blocks.push(Block::Heading(h)); blocks.push(Block::Facts(kv)); } }
        let note = v.notes.get(&key).cloned().unwrap_or_default();
        if !note.trim().is_empty() { blocks.push(Block::Heading("Your note".into())); blocks.push(Block::Para(note)); }
        blocks.extend(file_blocks(&v, &key, true));
        export::doc(&title, &subtitle, &blocks)
    }).await?;
    let safe: String = file.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' }).collect();
    let path = files::FileDialog::new().set_title("Save this record").set_file_name(format!("anytwokeys-{safe}.pdf")).add_filter("PDF", &["pdf"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// "Thu 18 Sep 2026, 18:26" for a Unix time, UTC. Enough for a printed record; no date crate for one line.
fn chrono_ish(t: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let ymd = export::ymd(t);
    let (y, m, d) = (&ymd[..4], ymd[5..7].parse::<usize>().unwrap_or(1), &ymd[8..10]);
    format!("{} {} {} {}, {:02}:{:02}", DAYS[((t / 86_400) % 7) as usize], d.trim_start_matches('0'), MON[m - 1], y, (t / 3600) % 24, (t / 60) % 60)
}

/// Search-as-you-type for a place, on OUR server only (places.rs). Ranked near this computer when Places is on —
/// by a position rounded to about 11 km.
#[tauri::command]
async fn place_search(q: String) -> R<Vec<places::Hit>> {
    block(move || {
        let s = wallet::load()?;
        let near = if s.settings.location { location::fresh(now(), 3600).map(|f| (f.lat, f.lon)) } else { None };
        places::search(&s.settings.geocode, &q, near)
    }).await
}

/// What a spend OUT of the vaults was: a sale, something bought, a gift, or a move to a wallet of their own that
/// this app does not hold. Only the last changes the arithmetic — it is not a disposal, so no gain is realised and
/// the cost leaves the books with the coins. The others are all disposals; they record WHY, which is what an
/// accountant needs and what this app cannot infer from the chain.
#[tauri::command]
async fn disposal_set(name: String, txid: String, kind: String) -> R<Store> {
    const KINDS: [&str; 7] = ["sold", "spent", "gift", "self", "stolen", "lost", ""];
    if !KINDS.contains(&kind.as_str()) { return Err(format!("a disposal is one of {}", KINDS[..6].join(", "))); }
    let t = now();
    let (nm, id, k) = (name.clone(), txid.clone(), kind.clone());
    wallet::update(move |s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == nm) {
        let key = format!("tx:{id}");
        let rec = v.more.entry(key.clone()).or_default();
        if k.is_empty() { rec.remove("disposal"); } else { rec.insert("disposal".into(), serde_json::json!({ "kind": k, "t": t })); }
        v.label_meta.insert(key, t);
    })?;
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

/// What a payment INTO the vaults was: bought, earned, given, or a move from a wallet of their own that this app does
/// not hold. It is a record for the person and their accountant, kept with the transaction; it changes no figure here
/// (the cost of a coin is still what it was worth as it arrived).
#[tauri::command]
async fn arrival_set(name: String, txid: String, kind: String) -> R<Store> {
    const KINDS: [&str; 5] = ["bought", "income", "gift", "self", ""];
    if !KINDS.contains(&kind.as_str()) { return Err(format!("an arrival is one of {}", KINDS[..4].join(", "))); }
    let t = now();
    let (nm, id, k) = (name.clone(), txid.clone(), kind.clone());
    wallet::update(move |s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == nm) {
        let key = format!("tx:{id}");
        let rec = v.more.entry(key.clone()).or_default();
        if k.is_empty() { rec.remove("arrival"); } else { rec.insert("arrival".into(), serde_json::json!({ "kind": k, "t": t })); }
        v.label_meta.insert(key, t);
    })?;
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

/// The person's own say over a transaction's place: take it off, name it themselves, or choose it from the search
/// (which brings its position with it, so the record gets a map).
#[tauri::command]
fn ctx_set(name: String, txid: String, remove: bool, place: Option<String>, lat: Option<f64>, lon: Option<f64>) -> R<Store> {
    let t = now();
    wallet::update(|s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == name) {
        let key = format!("tx:{txid}");
        let rec = v.more.entry(key.clone()).or_default();
        if remove { rec.insert("ctx".into(), serde_json::json!({ "removed": true, "t": t })); }
        else if let Some(p) = place.as_ref().map(|p| p.trim().chars().take(160).collect::<String>()).filter(|p| !p.is_empty()) {
            let mut ctx = rec.get("ctx").cloned().filter(|c| c.get("removed").is_none()).unwrap_or_else(|| context::build("noted", None, false, t));
            ctx["place"] = p.into(); ctx["named"] = true.into();
            match (lat, lon) {
                (Some(la), Some(lo)) if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) => { let r = |v: f64| if s.settings.location_exact { (v * 1e6).round() / 1e6 } else { (v * 1e3).round() / 1e3 }; ctx["geo"] = serde_json::json!({ "lat": r(la), "lon": r(lo), "acc": 0 }); ctx["picked"] = true.into(); }
                _ => { if let Some(o) = ctx.as_object_mut() { o.remove("geo"); o.remove("picked"); } }   // the person's own word for the place replaces any coordinates
            }
            rec.insert("ctx".into(), ctx);
        }
        v.label_meta.insert(key, t);   // an edit: it has to win over the copy on the host
    })
}

// ------------------------------------------------------------------ profiles --

#[derive(serde::Serialize)]
struct ProfilesView { profiles: Vec<profiles::Profile>, current: Option<profiles::Profile>, moved: profiles::Moved, displays: profiles::Displays }

fn profiles_view(moved: profiles::Moved) -> R<ProfilesView> {
    let mut ix = profiles::index()?;
    ix.profiles.sort_by(|a, b| b.last_opened.cmp(&a.last_opened).then_with(|| a.created.cmp(&b.created)));
    Ok(ProfilesView { profiles: ix.profiles, current: profiles::current(), moved, displays: profiles::guard::displays() })
}

/// The window's first question: which profiles there are and whether one is open. The first run with profiles also
/// moves a folder that held the app's files directly into the private profile "Me".
#[tauri::command]
fn profiles_list() -> R<ProfilesView> {
    let moved = profiles::migrate_legacy(now())?;
    profiles::open_from_env(now());
    profiles_view(moved)
}

/// Open a profile: lock whatever is open, point every file read at its folder, and tell the window how the lock stands
/// (sealed and locked → the lock screen; nothing sealed yet → lock_start makes its key).
#[tauri::command]
async fn profile_open(id: String) -> R<LockStatus> {
    block(move || { profiles::open(&id, now())?; lock_state(None) }).await
}

/// Back to the picker. The key leaves memory first.
#[tauri::command]
fn profile_close() -> R<ProfilesView> { profiles::close(); profiles_view(profiles::Moved::default()) }

/// A new profile. A private one is only made by the person at the Mac: Touch ID (or the password) first.
#[tauri::command]
async fn profile_create(name: String, class: profiles::Class, picture: Option<String>) -> R<profiles::Profile> {
    block(move || {
        if class == profiles::Class::Private { lockbox::mac::presence("make a private profile")?; }
        let p = profiles::create(&name, class, picture, now())?;
        // a fiction profile is never empty: it opens on a made-up person, ready to show
        if class == profiles::Class::Fiction {
            profiles::open(&p.id, now())?;
            let made = persona::generate(persona::DEFAULT_SEED, now())?;
            return profiles::update(&p.id, profiles::Changes { name: None, picture: None, start: None, discreet: None, persona_seed: Some(Some(made.seed)) });
        }
        Ok(p)
    }).await
}

#[tauri::command]
fn profile_update(id: String, name: Option<String>, picture: Option<Option<String>>, start: Option<bool>, discreet: Option<bool>, persona_seed: Option<Option<String>>) -> R<profiles::Profile> {
    let p = profiles::update(&id, profiles::Changes { name, picture, start, discreet, persona_seed })?;
    sync::DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);   // its name and picture travel with a synced profile
    Ok(p)
}

/// A picture to look at inside the window, for a device with no viewer to hand it to (a phone). Pictures only: what
/// it IS decides, not what its record says.
#[derive(Serialize)]
struct Viewed { mime: &'static str, base64: String }
#[tauri::command]
async fn attach_view(sha256: String) -> R<Viewed> {
    block(move || {
        use bitcoin::base64::Engine;
        let bytes = attach::read(&sha256)?;
        let mime = attach::sniff(&bytes);
        if !["image/jpeg", "image/png", "image/gif", "image/webp"].contains(&mime) { return Err("this kind of file cannot be shown on the phone yet; it is kept, and opens on a computer".into()); }
        Ok(Viewed { mime, base64: bitcoin::base64::engine::general_purpose::STANDARD.encode(&bytes) })
    }).await
}

/// Gone for good: its Keychain item first, then its folder. The person at the Mac confirms with Touch ID whatever the
/// class, because a folder of vault records is not something a stray click removes.
#[tauri::command]
async fn profile_delete(id: String) -> R<ProfilesView> {
    block(move || { lockbox::mac::presence("delete a profile and everything in it")?; profiles::delete(&id)?; profiles_view(profiles::Moved::default()) }).await
}

/// A small square picture for a profile, from a file the person picks: thumbnailed and kept in the index as
/// `img:<base64 JPEG>`. The index is unsealed, so this is as public as the profile's name — the picker says so.
#[tauri::command]
async fn profile_picture_pick(id: String) -> R<profiles::Profile> {
    let p = files::FileDialog::new().set_title("Choose a profile picture").add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp", "heic", "bmp"]).pick_file().ok_or("cancelled")?;
    block(move || {
        let bytes = std::fs::read(&p).map_err(|e| format!("the picture could not be read: {e}"))?;
        if bytes.len() > 25 << 20 { return Err("that picture is over 25 MB".into()); }
        let img = image::load_from_memory(&bytes).map_err(|e| format!("that picture could not be read: {e}"))?.resize_to_fill(128, 128, image::imageops::FilterType::Lanczos3);
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82).encode_image(&img.to_rgb8()).map_err(|e| e.to_string())?;
        use bitcoin::base64::{prelude::BASE64_STANDARD, Engine};
        profiles::update(&id, profiles::Changes { name: None, picture: Some(Some(format!("img:{}", BASE64_STANDARD.encode(&out)))), start: None, discreet: None, persona_seed: None })
    }).await
}

/// A vault leaves this profile for another: parcel written and proven, the vault removed here. The window then
/// opens the destination; `move_land` finishes it there once that profile is unlocked.
#[tauri::command]
async fn vault_move_start(name: String, to: String, keep: Option<bool>) -> R<bundle::Started> { block(move || bundle::start(&name, &to, keep.unwrap_or(false), now())).await }

/// After an unlock: a vault addressed to this profile lands; one that left here and lost its key comes back.
#[tauri::command]
async fn move_land() -> R<Option<bundle::Landed>> { block(|| bundle::land(now())).await }

/// A fictional person into the open FICTION profile, from a seed; what was there goes first. The default seed's
/// signet vaults are funded; another seed's are not, and the answer says what to pay where.
#[tauri::command]
async fn persona_generate(seed: Option<String>) -> R<persona::Made> {
    block(move || {
        let p = profiles::current().ok_or("no profile is open")?;
        if p.class != profiles::Class::Fiction { return Err("a persona is generated into a fiction profile only: what it makes replaces everything in the profile".into()); }
        let seed = seed.unwrap_or_else(|| persona::DEFAULT_SEED.into());
        let made = persona::generate(&seed, now())?;
        profiles::update(&p.id, profiles::Changes { name: None, picture: None, start: None, discreet: None, persona_seed: Some(Some(made.seed.clone())) })?;
        Ok(made)
    }).await
}
#[derive(serde::Serialize)]
struct PersonaDefaults { seed: &'static str, funded_at: u32 }
#[tauri::command]
fn persona_defaults() -> PersonaDefaults { PersonaDefaults { seed: persona::DEFAULT_SEED, funded_at: persona::FUNDED_AT } }

/// How many displays, and whether any is mirrored: a private profile does not draw while another display is attached.
#[tauri::command]
fn guard_displays() -> profiles::Displays { profiles::guard::displays() }

/// The window black in screenshots, recordings and screen shares (NSWindowSharingNone) while a private profile is open.
#[tauri::command]
fn guard_sharing(window: tauri::WebviewWindow, none: bool) -> R<()> {
    #[cfg(target_os = "macos")]
    { let ptr = window.ns_window().map_err(|e| e.to_string())? as usize;
      window.run_on_main_thread(move || unsafe { profiles::guard::set_sharing(ptr, none) }).map_err(|e| e.to_string()) }
    // Android has the same switch under another name: FLAG_SECURE blacks the window out of screenshots, recordings
    // and the recents preview. iOS has none; what it can do (a curtain while recorded or mirrored) is the window's job.
    #[cfg(target_os = "android")]
    { let _ = window; #[derive(serde::Deserialize)] struct Nothing {} tauri_plugin_keylink::call::<Nothing>("secure", serde_json::json!({ "on": none })).map(|_| ()) }
    #[cfg(target_os = "ios")]
    { let _ = (window, none); Ok(()) }
    // Linux has no such switch (X11 cannot keep a window out of a capture; Wayland leaves it to the compositor).
    // Windows does — SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) — and should get it when that build is proven.
    #[cfg(not(any(target_os = "macos", target_os = "android", target_os = "ios")))]
    { let _ = (window, none); Ok(()) }
}

/// "Show anyway for 10 minutes": the person at the Mac, again.
#[tauri::command]
async fn guard_override() -> R<()> { block(|| { if lockbox::mac::PRESENCE.is_none() { return Err("nothing on this computer can vouch for you: unplug the other display".into()); } lockbox::mac::presence("show the private profile while another display is attached") }).await }

#[derive(serde::Serialize)]
struct LockCard { pubkey: String, name: String, added: u64 }
#[derive(serde::Serialize)]
struct LockStatus { sealed: bool, unlocked: bool, finished: bool, touch: bool, idle_minutes: u32, with_screen: bool, cards: Vec<LockCard>, moved: Option<lockbox::Migration>,
    /// what the system can vouch with ("Touch ID"), or null on a platform with nothing of the kind — the screen words itself from this
    presence: Option<&'static str> }

fn lock_state(moved: Option<lockbox::Migration>) -> R<LockStatus> {
    let s = lockbox::slots()?;
    Ok(LockStatus { sealed: lockbox::sealed_mode(), unlocked: lockbox::unlocked(), finished: s.as_ref().map(|s| s.migrated).unwrap_or(false), touch: s.as_ref().map(|s| s.touch).unwrap_or(true),
        idle_minutes: s.as_ref().map(|s| s.idle_minutes).unwrap_or(0), with_screen: s.as_ref().map(|s| s.with_screen).unwrap_or(true), cards: s.map(|s| s.cards.into_iter().map(|c| LockCard { pubkey: c.pubkey, name: c.name, added: c.added }).collect()).unwrap_or_default(), moved, presence: lockbox::mac::PRESENCE })
}

#[tauri::command]
fn lock_status() -> R<LockStatus> { lock_state(None) }

/// The first run of a build that seals its files: make the key, put it in the Keychain, seal everything, prove each
/// sealed copy before its readable one goes. Also finishes a move that was interrupted.
#[tauri::command]
async fn lock_start() -> R<LockStatus> {
    block(|| { let m = lockbox::migrate()?; attach::clear_opened(); lock_state(Some(m)) }).await
}

#[tauri::command]
async fn lock_open_mac() -> R<LockStatus> {
    block(|| { lockbox::unlock_mac("open your vaults")?; let m = lockbox::migrate()?; attach::clear_opened(); lock_state(Some(m)) }).await
}

/// The plugged-in key and its PIN. A wrong PIN costs one of the key's tries, as it would when signing.
#[tauri::command]
async fn lock_open_card(reader: String, pin: String) -> R<LockStatus> {
    block(move || {
        let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
        let pubkey = card.pubkey.clone().ok_or("that key has no signing key on it")?;
        let slots = lockbox::slots()?.ok_or("this computer has nothing sealed yet")?;
        // the PIN is only spent on a key that can actually open this app
        if !slots.cards.iter().any(|c| c.pubkey == pubkey) { return Err("that key has not been added as a way to open this app".into()); }
        let secret = cards::seal_key(&reader, &pin, false).map_err(|e| e.to_string())?.ok_or("that key no longer holds the secret it was added with")?;
        lockbox::unlock_card(&pubkey, &secret)?;
        let m = lockbox::migrate()?; attach::clear_opened();
        lock_state(Some(m))
    }).await
}

#[tauri::command]
fn lock_now() -> R<LockStatus> { lockbox::lock(); lock_state(None) }

/// Let the plugged-in key open this app. Its secret is made if the key has none yet (the same one a seal will use).
#[tauri::command]
async fn lock_add_card(reader: String, pin: String) -> R<LockStatus> {
    block(move || {
        lockbox::key()?;
        let card = cards::list().map_err(|e| e.to_string())?.into_iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
        let pubkey = card.pubkey.clone().ok_or("that key has no signing key on it yet")?;
        if !card.secrets { return Err(cards::CardError::NoPrivate.to_string()); }   // said before its PIN is asked for
        let secret = cards::seal_key(&reader, &pin, true).map_err(|e| e.to_string())?.ok_or("the key would not keep a secret")?;
        lockbox::add_card(&pubkey, &card_name(&pubkey, card.serial), &secret, now())?;
        lock_state(None)
    }).await
}

#[tauri::command]
fn lock_remove_card(pubkey: String) -> R<LockStatus> {
    lockbox::key()?;
    let mut s = lockbox::slots()?.ok_or("nothing is sealed yet")?;
    s.cards.retain(|c| c.pubkey != pubkey);
    lockbox::save_slots(&s)?;
    lock_state(None)
}

/// Touch ID on or off, and the idle lock. Turning the prompt OFF is itself something only the person at the Mac may do.
#[tauri::command]
async fn lock_settings(touch: Option<bool>, idle_minutes: Option<u32>, with_screen: Option<bool>) -> R<LockStatus> {
    block(move || {
        lockbox::key()?;
        let mut s = lockbox::slots()?.ok_or("nothing is sealed yet")?;
        if let Some(t) = touch { if s.touch && !t { lockbox::mac::presence("stop asking for Touch ID when Any Two Keys opens")?; } s.touch = t; }
        if let Some(m) = idle_minutes { s.idle_minutes = m.min(24 * 60); }
        if let Some(w) = with_screen { s.with_screen = w; }
        lockbox::save_slots(&s)?;
        lock_state(None)
    }).await
}

/// What a key is called here: its name in any vault that has it, else its serial.
fn card_name(pubkey: &str, serial: u32) -> String {
    wallet::load().ok().and_then(|s| s.vaults.iter().flat_map(|v| v.keys.iter()).find(|k| k.pubkey == pubkey).map(|k| k.name.clone())).unwrap_or_else(|| format!("key {serial}"))
}
/// A key's secret has just been read for another reason (sealing, restoring): let that key open this app too.
fn learn_card(pubkey: &str, serial: u32, secret: &[u8; 32]) {
    if !lockbox::sealed_mode() || !lockbox::unlocked() { return; }
    if lockbox::slots().ok().flatten().map(|s| s.cards.iter().any(|c| c.pubkey == pubkey && lockbox::unwrap_from_card(&s.id, c, secret).is_ok())).unwrap_or(true) { return; }
    let _ = lockbox::add_card(pubkey, &card_name(pubkey, serial), secret, now());
}

/// Open the locked shares on one key with its PIN. A wrong PIN costs one of the key's tries, as it would when signing.
#[tauri::command]
async fn seal_unlock(reader: String, pin: String) -> R<Vec<Found>> {
    block(move || {
        let cards = seal_cards()?;
        let card = cards.iter().find(|c| c.reader == reader).ok_or("that key is no longer plugged in")?;
        let entries = seal::parse_container(&card.container)?;
        let key = cards::seal_key(&reader, &pin, false).map_err(|e| e.to_string())?.ok_or("this key holds no secret for a seal: its shares were not locked by this app")?;
        if let Some(pk) = &card.pubkey { learn_card(pk, card.serial, &key); }
        entries.into_iter().filter(|e| e.locked).map(|e| {
            let plain = seal::unlock_share(&key, &e.id, e.k, e.x, &hex::decode(&e.share).map_err(|e| e.to_string())?)?;
            Ok(Found { pubkey: card.pubkey.clone().unwrap_or_default(), serial: card.serial, entry: seal::Entry { share: hex::encode(plain), locked: false, ..e } })
        }).collect()
    }).await
}

/// A vault this computer already has (restored from paper, say) learns its shares from its own keys, once they are open.
#[tauri::command]
fn seal_adopt(name: String, found: Vec<Found>) -> R<Store> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
    let id = seal_id(&v);
    let mine: Vec<Found> = found.into_iter().filter(|f| f.entry.id == id && !f.entry.locked).collect();
    let (rec, shares) = seal_combine(&mine.iter().map(|f| &f.entry).collect::<Vec<_>>()).ok_or("not enough open shares yet")?;
    seal_check(&rec, &mine)?;
    if rec.pubkeys != seal_record(&v).pubkeys { return Err("those shares describe a different vault".into()); }
    let sealed: Vec<String> = mine.iter().map(|f| f.pubkey.clone()).collect();
    wallet::update(move |s| if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == name) { vm.seal.shares = shares; for p in sealed { if !vm.seal.sealed.contains(&p) { vm.seal.sealed.push(p); } } })
}

#[tauri::command]
fn seal_restore(id: String, name: String, found: Vec<Found>) -> R<Vault> {
    let mine: Vec<Found> = found.into_iter().filter(|f| f.entry.id == id && !f.entry.locked).collect();
    let (rec, shares) = seal_combine(&mine.iter().map(|f| &f.entry).collect::<Vec<_>>()).ok_or("not enough keys yet to rebuild this vault")?;
    seal_check(&rec, &mine)?;
    if seal::vault_id(&rec.network, rec.threshold, &rec.pubkeys, rec.chain_code.as_deref()) != id { return Err("the record does not match the vault it was filed under".into()); }
    let name = if name.trim().is_empty() { rec.name.clone() } else { name.trim().to_string() };
    let sealed = mine.iter().filter(|f| shares.get(f.entry.x as usize - 1) == Some(&f.entry.share)).map(|f| f.pubkey.clone()).collect();
    let mut v = seal_vault(&rec, name.clone(), shares, sealed)?;
    for f in &mine { if let Some(k) = v.keys.iter_mut().find(|k| k.pubkey == f.pubkey) { k.serial = f.serial; } }
    let v2 = v.clone();
    let mut clash = false;
    wallet::update(|s| { if s.vaults.iter().any(|x| x.name == name) { clash = true; } else { s.settings.network = v2.network.clone(); s.vaults.push(v2); } })?;
    if clash { return Err(format!("a vault called '{name}' already exists")); }
    Ok(v)
}

// ---------- labels (BIP 329) ----------
/// Where a record lives: in the vault named, or — for an empty name — in the app's own records (a place's).
struct Rec<'a> { labels: &'a mut std::collections::HashMap<String, String>, label_meta: &'a mut std::collections::HashMap<String, u64>, notes: &'a mut std::collections::HashMap<String, String>, files: &'a mut std::collections::HashMap<String, Vec<serde_json::Value>> }
fn rec_of<'a>(s: &'a mut Store, name: &str) -> Option<Rec<'a>> {
    if name.is_empty() { let r = &mut s.records; return Some(Rec { labels: &mut r.labels, label_meta: &mut r.label_meta, notes: &mut r.notes, files: &mut r.files }); }
    s.vaults.iter_mut().find(|v| v.name == name).map(|v| Rec { labels: &mut v.labels, label_meta: &mut v.label_meta, notes: &mut v.notes, files: &mut v.files })
}
#[tauri::command]
async fn label_set(name: String, key: String, label: String) -> R<Store> {
    if !(key.starts_with("addr:") || key.starts_with("tx:") || key.starts_with("out:") || key.starts_with("output:") || key.starts_with("key:") || key.starts_with("place:")) { return Err("label key must be addr:, tx:, out:, output:, key: or place:".into()); }
    let nm = name.clone();
    wallet::update(|s| if let Some(v) = rec_of(s, &nm) {
        let label = label.trim().to_string();
        v.label_meta.insert(key.clone(), now());
        if label.is_empty() { v.labels.remove(&key); } else { v.labels.insert(key, label); }
    })?;
    let _ = labels_sync(name).await;   // best effort; the status line on Home reports a host that could not be reached
    Ok(wallet::load()?)
}

/// The long note on a transaction, an address or a coin. It rides in the same synced record as the label.
#[tauri::command]
async fn note_set(name: String, key: String, note: String) -> R<Store> {
    if !(key.starts_with("addr:") || key.starts_with("tx:") || key.starts_with("out:") || key.starts_with("key:") || key.starts_with("place:") || key.starts_with("vault:")) { return Err("note key must be addr:, tx:, out:, key:, place: or vault:".into()); }
    if note.chars().count() > 20_000 { return Err("a note holds up to 20,000 characters".into()); }
    let nm = name.clone();
    wallet::update(|s| if let Some(v) = rec_of(s, &nm) {
        let note = note.trim_end().to_string();
        v.label_meta.insert(key.clone(), now());
        if note.trim().is_empty() { v.notes.remove(&key); } else { v.notes.insert(key, note); }
    })?;
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

// ---------- attachments: files kept with a record (attach.rs) ----------
#[derive(Serialize)]
struct Attached { store: Store, added: usize, notes: Vec<String>, errors: Vec<String> }

fn record_key_ok(key: &str) -> R<()> { if key.starts_with("addr:") || key.starts_with("tx:") || key.starts_with("out:") || key.starts_with("output:") || key.starts_with("key:") || key.starts_with("place:") { Ok(()) } else { Err("the record key must be addr:, tx: or out:".into()) } }

async fn attach_into(name: String, key: String, items: Vec<(String, Vec<u8>)>, keep_original: bool, mut errors: Vec<String>) -> R<Attached> {
    record_key_ok(&key)?;
    let (mut entries, mut notes) = (Vec::new(), Vec::new());
    for (fname, bytes) in items {
        match attach::add(&fname, &bytes, keep_original, now()) { Ok(a) => { if let Some(n) = a.note { notes.push(n); } entries.push(a.entry); } Err(e) => errors.push(e) }
    }
    let added = entries.len();
    if added > 0 {
        let nm = name.clone();
        wallet::update(move |s| if let Some(v) = rec_of(s, &nm) {
            let list = v.files.entry(key.clone()).or_default();
            for e in entries { if !list.iter().any(|x| x.get("sha256") == e.get("sha256")) { list.push(e); } }   // the same file twice is one file
            v.label_meta.insert(key, now());
        })?;
        // the record and then the bytes travel in the background: a 25 MB receipt must not hold the screen while it goes up
        tauri::async_runtime::spawn(async move { let _ = labels_sync(name).await; });
    }
    Ok(Attached { store: wallet::load()?, added, notes, errors })
}

fn read_capped(path: &std::path::Path) -> Result<(String, Vec<u8>), String> {
    let shown = attach::safe_name(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let meta = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() { return Err(format!("{shown} is a folder; drop the files inside it")); }
    if meta.len() > attach::MAX_FILE { return Err(format!("{shown} is larger than 25 MB")); }
    Ok((shown.clone(), std::fs::read(path).map_err(|e| format!("{shown}: {e}"))?))
}

/// Files dropped on the window arrive as PATHS (Tauri reads the drop, the webview never sees the bytes).
#[tauri::command]
async fn attach_paths(name: String, key: String, paths: Vec<String>, keep_original: bool) -> R<Attached> {
    let (mut items, mut errors) = (Vec::new(), Vec::new());
    for p in paths.iter().take(40) { match read_capped(std::path::Path::new(p)) { Ok(i) => items.push(i), Err(e) => errors.push(e) } }
    attach_into(name, key, items, keep_original, errors).await
}

#[tauri::command]
async fn attach_pick(name: String, key: String, keep_original: bool) -> R<Attached> {
    let picked = files::FileDialog::new().set_title("Add files to this record").pick_files().ok_or("cancelled")?;
    attach_paths(name, key, picked.into_iter().map(|p| p.to_string_lossy().into_owned()).collect(), keep_original).await
}

/// A picture pasted from the clipboard comes through the window as base64.
#[tauri::command]
async fn attach_bytes(name: String, key: String, filename: String, base64: String, keep_original: bool) -> R<Attached> {
    use bitcoin::base64::Engine;
    let bytes = bitcoin::base64::engine::general_purpose::STANDARD.decode(base64.trim()).map_err(|_| "that paste could not be read".to_string())?;
    attach_into(name, key, vec![(filename, bytes)], keep_original, vec![]).await
}

#[tauri::command]
async fn attach_remove(name: String, key: String, sha256: String) -> R<Store> {
    record_key_ok(&key)?;
    let nm = name.clone();
    let mut gone: Vec<String> = Vec::new();
    let st = wallet::update(|s| if let Some(v) = rec_of(s, &nm) {
        if let Some(list) = v.files.get_mut(&key) {
            for e in list.iter().filter(|e| e.get("sha256").and_then(|x| x.as_str()) == Some(&sha256)) { for f in ["sha256", "thumb"] { if let Some(h) = e.get(f).and_then(|x| x.as_str()) { gone.push(h.to_string()); } } }
            list.retain(|e| e.get("sha256").and_then(|x| x.as_str()) != Some(&sha256));
            if list.is_empty() { v.files.remove(&key); }
            v.label_meta.insert(key.clone(), now());
        }
    })?;
    // bytes go only when no record of ANY vault on this computer still names them
    let in_use: std::collections::HashSet<String> = st.vaults.iter().flat_map(|v| v.files.values().flatten()).flat_map(|e| ["sha256", "thumb"].into_iter().filter_map(|f| e.get(f).and_then(|x| x.as_str()).map(String::from)).collect::<Vec<_>>())
        .chain(st.icons.values().filter_map(|i| i.strip_prefix("img:").map(String::from)))   // a picture chosen as an icon outlives the attachment it came from
        .collect();
    attach::sweep(&gone, &in_use);
    // off the host too, once no record of THIS vault names them (the record itself travels with the sync below)
    if let Some(v) = st.vaults.iter().find(|v| v.name == name) {
        let mine: std::collections::HashSet<&str> = v.files.values().flatten().flat_map(|e| ["sha256", "thumb"].into_iter().filter_map(|f| e.get(f).and_then(|x| x.as_str()))).collect();
        if let (false, Some(root)) = (st.settings.vss.is_empty(), labels::root_from_shares(&v.seal.shares)) {
            let keys = labels::keys(&root);
            for h in gone.iter().filter(|h| !mine.contains(h.as_str())) { let _ = labels::att_delete(&st.settings.vss, &keys, h).await; }
        }
    }
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

#[tauri::command]
fn attach_open(sha256: String, name: String, mime: String) -> R<String> { attach::open(&sha256, &name, &mime).map(String::from) }

/// Which of these are on this computer (a record can arrive from another computer before its bytes do).
#[tauri::command]
fn attach_have(hashes: Vec<String>) -> Vec<bool> { hashes.iter().map(|h| attach::have(h)).collect() }

#[tauri::command]
fn attach_thumb(sha256: String) -> R<String> {
    use bitcoin::base64::Engine;
    Ok(format!("data:image/jpeg;base64,{}", bitcoin::base64::engine::general_purpose::STANDARD.encode(attach::small(&sha256)?)))
}

#[derive(Serialize, Clone)]
struct LabelsStatus { backed_up: bool, host: String, count: usize, synced: u64, note: String }

/// Pull, merge and push this vault's labels with the label host (labels.rs). Cheap when nothing changed.
#[tauri::command]
async fn labels_sync(name: String) -> R<LabelsStatus> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?.clone();
    let host = s.settings.vss.clone();
    let count = v.labels.len();
    if host.is_empty() { return Ok(LabelsStatus { backed_up: false, host, count, synced: v.labels_synced, note: "Labels stay on this computer: no label host is set (App settings).".into() }); }
    let root = match labels::root_from_shares(&v.seal.shares) { Some(r) => r, None => return Ok(LabelsStatus { backed_up: false, host, count, synced: 0, note: "Seal this vault's keys to back its labels up: they are encrypted so that any two keys bring them back with the vault.".into() }) };
    let keys = labels::keys(&root);
    let local = labels::Envelope::from_vault(&v.labels, &v.label_meta, &v.notes, &v.files, &v.more);
    match labels::sync(&host, &keys, &local).await {
        Ok((merged, _wrote)) => {
            let t = now();
            wallet::update(|s| if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == name) {
                for (k, r) in &merged.records {
                    let mine_t = *vm.label_meta.get(k).unwrap_or(&0);
                    if r.t >= mine_t {
                        vm.label_meta.insert(k.clone(), r.t);
                        if r.label.is_empty() { vm.labels.remove(k); } else { vm.labels.insert(k.clone(), r.label.clone()); }
                        if r.note.is_empty() { vm.notes.remove(k); } else { vm.notes.insert(k.clone(), r.note.clone()); }
                        if r.files.is_empty() { vm.files.remove(k); } else { vm.files.insert(k.clone(), r.files.clone()); }
                        if r.more.is_empty() { vm.more.remove(k); } else { vm.more.insert(k.clone(), r.more.clone()); }
                    }
                }
                vm.labels_synced = t;
            })?;
            let n = merged.records.values().filter(|r| !r.label.is_empty()).count();
            // the files the records name: whatever this computer holds and the host lacks goes up, within the vault's allowance
            let note = match attachments_up(&host, &keys, &merged).await { Ok(n) => n, Err(e) => format!("Labels are backed up; attachments are not yet: {e}") };
            Ok(LabelsStatus { backed_up: true, host, count: n, synced: t, note })
        }
        Err(e) => Ok(LabelsStatus { backed_up: false, host, count, synced: v.labels_synced, note: e }),
    }
}

/// How much of a vault's attachments the label host will be asked to hold.
const ATT_QUOTA: u64 = 250 * 1024 * 1024;

fn att_entries(env: &labels::Envelope) -> Vec<(String, u64)> {
    let mut seen = std::collections::HashSet::new(); let mut out = Vec::new();
    for e in env.records.values().flat_map(|r| r.files.iter()) {
        let size = e.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
        for (f, sz) in [("sha256", size), ("thumb", 1)] { if let Some(h) = e.get(f).and_then(|x| x.as_str()) { if seen.insert(h.to_string()) { out.push((h.to_string(), sz)); } } }
    }
    out
}

async fn attachments_up(host: &str, keys: &labels::Keys, env: &labels::Envelope) -> Result<String, String> {
    let entries = att_entries(env);
    if entries.is_empty() { return Ok(String::new()); }
    let present = labels::att_present(host, keys).await?;
    let (mut total, mut skipped) = (0u64, 0usize);
    for (hash, size) in &entries {
        total += size;
        if total > ATT_QUOTA { skipped += 1; continue; }
        let h = hash.clone();
        let Ok(bytes) = block(move || attach::read(&h)).await else { continue };   // added on another computer and not fetched here: not ours to send
        labels::att_upload(host, keys, hash, &bytes, &present).await?;
    }
    Ok(if skipped > 0 { format!("{skipped} attachment{} stayed on this computer only: this vault's backup allowance is 250 MB.", if skipped == 1 { "" } else { "s" }) } else { String::new() })
}

/// Bring a file that was added on another computer here: fetched from the label host, opened with the vault's keys,
/// and kept only if it hashes to what the record names.
#[tauri::command]
async fn attach_fetch(name: String, sha256: String, size: u64) -> R<bool> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    if !v.files.values().flatten().any(|e| ["sha256", "thumb"].iter().any(|f| e.get(*f).and_then(|x| x.as_str()) == Some(sha256.as_str()))) { return Err("no record of this vault names that file".into()); }
    if attach::have(&sha256) { return Ok(true); }
    // a synced profile has its files on the sync host under the profile's own key: sealed vault or not
    if let Some(st) = sync::state()? {
        if let Ok(Some(bytes)) = sync::download(&st, &sha256).await { let h = sha256.clone(); if block(move || attach::keep(&h, &bytes)).await.is_ok() { return Ok(true); } }
    }
    if s.settings.vss.is_empty() { return Err("no label host is set, so there is nowhere to fetch it from".into()); }
    let root = labels::root_from_shares(&v.seal.shares).ok_or("this vault is not sealed, so it has no backup to fetch from")?;
    let bytes = labels::att_download(&s.settings.vss, &labels::keys(&root), &sha256, size.clamp(1, attach::MAX_FILE) as usize).await?;
    block(move || attach::keep(&sha256, &bytes)).await?;
    Ok(true)
}

/// An icon's thumbnail that another device chose: fetch it from the sync host the moment it is asked for, rather than
/// waiting for this device's next sync round. Only a hash the profile's icons name; nothing is drawn until it is here.
#[tauri::command]
async fn icon_fetch(sha256: String) -> R<bool> {
    let s = wallet::load()?;
    if !s.icons.values().any(|i| i.strip_prefix("img:") == Some(sha256.as_str())) { return Err("no icon names that picture".into()); }
    if attach::have(&sha256) { return Ok(true); }
    let Some(st) = sync::state()? else { return Ok(false) };
    match sync::download(&st, &sha256).await? { Some(bytes) => { block(move || attach::keep(&sha256, &bytes)).await?; Ok(true) } None => Ok(false) }
}

#[tauri::command]
fn labels_export(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let mut lines: Vec<String> = Vec::new();
    // every record with a label, a disposal or a provenance mark: a mark without a label is still worth carrying
    let mut keys: Vec<&String> = v.labels.keys().chain(v.more.iter().filter(|(_, m)| m.contains_key("disposal") || m.contains_key("provenance") || m.contains_key("spendable")).map(|(k, _)| k)).collect();
    keys.sort(); keys.dedup();
    for k in keys {
        let (t, r) = k.split_once(':').unwrap_or(("", ""));
        let t = match t { "addr" => "addr", "tx" => "tx", "out" | "output" => "output", _ => continue };
        let mut line = serde_json::json!({ "type": t, "ref": r });
        if let Some(l) = v.labels.get(k) { line["label"] = l.clone().into(); }
        // what a spend was (sold, spent, gift, self, stolen, lost) travels with the label: a field BIP 329 readers ignore
        if let Some(d) = v.more.get(k).and_then(|m| m.get("disposal")).and_then(|d| d.get("kind")).and_then(|x| x.as_str()) { line["disposal"] = d.into(); }
        // who can link this coin to its owner (provenance.rs): status, method, counterparty — the same way
        if let Some(p) = v.more.get(k).and_then(provenance::mark_in) { line["provenance"] = serde_json::json!({ "status": p.status, "method": p.method, "counterparty": p.counterparty, "note": p.note }); }
        // a frozen coin: BIP 329's own field, so Sparrow and the others keep it out of their coin selection too
        if t == "output" && v.more.get(k).and_then(|m| m.get("spendable")).and_then(|x| x.as_bool()) == Some(false) { line["spendable"] = false.into(); }
        if line.as_object().map(|o| o.len() <= 2).unwrap_or(true) { continue; }
        lines.push(line.to_string());
    }
    if lines.is_empty() { return Err("this vault has no labels yet".into()); }
    let path = files::FileDialog::new().set_title("Save labels (BIP 329)").set_file_name(format!("{}-labels.jsonl", v.name.replace(' ', "-"))).add_filter("BIP 329 labels", &["jsonl", "json"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[tauri::command]
async fn labels_import(name: String) -> R<usize> {
    let path = files::FileDialog::new().set_title("Open a labels file (BIP 329, Sparrow, Electrum or Wasabi)").add_filter("Labels", &["jsonl", "json", "txt"]).pick_file().ok_or("cancelled")?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    // Three shapes are read. BIP 329 (Sparrow, and this app's own export): one JSON object per line. Electrum's
    // labels export: one JSON object keyed by txid or address. Wasabi's wallet file: `HdPubKeys[]`, each a public
    // key with its path and label — the address is derived here (BIP 84 or 86 by the path), so the labels land on
    // the addresses this vault knows. The other two are turned into BIP 329 lines first and read the same way.
    let text = match serde_json::from_str::<serde_json::Value>(text.trim()) {
        Ok(serde_json::Value::Object(o)) if text.trim().starts_with('{') && !o.contains_key("type") => {
            let net = wallet::load()?.vaults.iter().find(|v| v.name == name).map(|v| wallet::network_of(&v.network)).ok_or("no such vault")?;
            let mut lines = Vec::new();
            if let Some(keys) = o.get("HdPubKeys").and_then(|k| k.as_array()) {
                let secp = bitcoin::secp256k1::Secp256k1::verification_only();
                for k in keys {
                    let (Some(pk), Some(path), Some(label)) = (k["PubKey"].as_str(), k["FullKeyPath"].as_str(), k["Label"].as_str().map(str::trim).filter(|l| !l.is_empty())) else { continue };
                    let Ok(raw) = hex::decode(pk) else { continue };
                    let Ok(cpk) = bitcoin::CompressedPublicKey::from_slice(&raw) else { continue };
                    let addr = if path.contains("/86'") || path.contains("/86h") { bitcoin::Address::p2tr(&secp, cpk.0.x_only_public_key().0, None, net) } else { bitcoin::Address::p2wpkh(&cpk, net) };
                    lines.push(serde_json::json!({ "type": "addr", "ref": addr.to_string(), "label": label }).to_string());
                }
            } else {
                for (k, v) in &o {
                    let Some(label) = v.as_str().map(str::trim).filter(|l| !l.is_empty()) else { continue };
                    let kind = if k.len() == 64 && k.chars().all(|c| c.is_ascii_hexdigit()) { "tx" } else if k.parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>().is_ok() { "addr" } else { continue };
                    lines.push(serde_json::json!({ "type": kind, "ref": k, "label": label }).to_string());
                }
            }
            lines.join("\n")
        }
        _ => text,
    };
    // each line: a label, a disposal (what a spend out was: sold, spent, gift, self, stolen, lost — on a tx), or both.
    // A whole incident can be booked from one file: every sweep an attacker made, marked stolen in one import.
    let mut got: Vec<(String, Option<String>, Option<String>, Option<provenance::Mark>, Option<bool>)> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let j: serde_json::Value = match serde_json::from_str(line) { Ok(j) => j, Err(_) => continue };
        let (t, r, lab) = (j["type"].as_str().unwrap_or(""), j["ref"].as_str().unwrap_or(""), j["label"].as_str().unwrap_or("").trim());
        // a coin's record is kept under "output:", the key the coin page writes
        let key = match t { "addr" => format!("addr:{r}"), "tx" => format!("tx:{r}"), "output" => format!("output:{r}"), _ => continue };
        let disp = j["disposal"].as_str().map(str::trim).filter(|d| t == "tx" && ["sold", "spent", "gift", "self", "stolen", "lost"].contains(d)).map(str::to_string);
        // provenance: an object {status, method, counterparty, note}, or just the status as a string
        let prov = match &j["provenance"] {
            serde_json::Value::String(st) => Some(provenance::Mark { status: st.trim().to_string(), ..Default::default() }),
            serde_json::Value::Object(_) => serde_json::from_value::<provenance::Mark>(j["provenance"].clone()).ok(),
            _ => None,
        }.filter(|m| provenance::STATUSES.contains(&m.status.as_str()) && m.status != "unknown")
         .map(|mut m| { if m.method.as_ref().map(|x| !provenance::METHODS.contains(&x.as_str())).unwrap_or(false) { m.method = None; } m.by = "you".into(); m });
        // BIP 329 `spendable`: false freezes the coin here too; an explicit true thaws it
        let spendable = if t == "output" { j["spendable"].as_bool() } else { None };
        if !r.is_empty() && (!lab.is_empty() || disp.is_some() || prov.is_some() || spendable.is_some()) { got.push((key, Some(lab.to_string()).filter(|l| !l.is_empty()), disp, prov, spendable)); }
    }
    let n = got.len();
    if n == 0 { return Err("no addr, tx or output labels in that file".into()); }
    let nm = name.clone();
    wallet::update(|s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == nm) { let t = now(); for (k, l, d, p, sp) in got {
        v.label_meta.insert(k.clone(), t);
        if let Some(l) = l { v.labels.insert(k.clone(), l); }
        if let Some(d) = d { v.more.entry(k.clone()).or_default().insert("disposal".into(), serde_json::json!({ "kind": d, "t": t })); }
        if let Some(mut p) = p { p.t = t; v.more.entry(k.clone()).or_default().insert("provenance".into(), serde_json::to_value(p).unwrap_or_default()); }
        match sp { Some(false) => { let r = v.more.entry(k).or_default(); r.insert("spendable".into(), false.into()); r.insert("frozen".into(), serde_json::json!({ "t": t, "by": "labels file" })); }
                   Some(true) => { if let Some(r) = v.more.get_mut(&k) { r.remove("spendable"); r.remove("frozen"); } } None => {} }
    } })?;
    let _ = labels_sync(name).await;
    Ok(n)
}

// ---------- provenance: who can link a coin to its owner (provenance.rs) ----------
#[derive(Serialize)]
struct ProvAll { coins: std::collections::HashMap<String, provenance::Derived>, skipped: Vec<String>, buckets: std::collections::HashMap<String, provenance::Bucket> }
/// A vault whose coins sit on the bitcoin chain, so the engine can read their lineage from the cached transactions.
fn chain_vault(v: &Vault) -> bool { v.spark.is_none() && v.statement.is_none() && v.exchange.is_none() && v.node.is_none() && v.liquid.is_none() }
/// Every coin the person's chain vaults ever made, with its provenance derived from their own records: the marks
/// on coins, addresses and transactions, each vault's default, and the transactions an exchange's or custodian's
/// statement also records (the transfer links). Read from the chain cache; a vault whose transactions cannot be read
/// just now is listed in `skipped` and its coins are left out rather than guessed.
#[tauri::command]
async fn provenance_all() -> R<ProvAll> { block(provenance_all_inner).await }
fn provenance_all_inner() -> R<ProvAll> {
    use std::str::FromStr;
    let s = wallet::load()?;
    let view = transfers::view(&s);
    let times = activity::cached_times();
    let mut txs: std::collections::HashMap<String, provenance::Tx> = std::collections::HashMap::new();
    let mut marks = provenance::Marks::default();
    let mut skipped = Vec::new();
    for v in &s.vaults {
        // the person's marks live in every vault's records, chain or not: an exchange vault may hold the mark on an address
        for (k, m) in &v.more {
            let Some(mark) = provenance::mark_in(m) else { continue };
            if let Some(op) = k.strip_prefix("output:").or_else(|| k.strip_prefix("out:")) { marks.coin.insert(op.to_string(), mark); }
            else if let Some(a) = k.strip_prefix("addr:") { marks.addr.insert(a.to_string(), mark); }
            else if let Some(t) = k.strip_prefix("tx:") { let e = marks.tx.entry(t.to_string()).or_insert_with(|| mark.clone()); if provenance::rank(&mark.status) > provenance::rank(&e.status) { *e = mark; } }
        }
        if let Some(def) = &v.provenance_default { if provenance::STATUSES.contains(&def.as_str()) && def != "unknown" { marks.vault.insert(v.name.clone(), provenance::Mark { status: def.clone(), by: "vault".into(), ..Default::default() }); } }
        if !chain_vault(v) { continue; }
        // a transaction an exchange's or a custodian's statement also lists (a link the person confirmed, or a certain one)
        if let Some(links) = view.links.get(&v.name) {
            for (txid, l) in links {
                if l.forgotten || l.own { continue; }
                let Some(peer) = s.vaults.iter().find(|p| p.name == l.peer) else { continue };
                let mark = if let Some(ex) = &peer.exchange { provenance::Mark { status: "kyc".into(), method: Some("exchange".into()), counterparty: Some(ex.provider.clone()), by: "rule:statement".into(), ..Default::default() } }
                    else if let Some(st) = &peer.statement { provenance::Mark { status: "known".into(), method: Some("transfer".into()), counterparty: Some(st.source.clone()), by: "rule:statement".into(), ..Default::default() } }
                    else { continue };
                marks.rule.insert(txid.clone(), mark);
            }
        }
        let Some(seen) = s.seen.get(&v.name) else { continue };
        if seen.txs.is_empty() { continue; }
        let history: Vec<(String, i32)> = seen.txs.iter().map(|(t, h)| (t.clone(), *h)).collect();
        let Ok(ids) = history.iter().map(|(t, _)| t.parse::<bitcoin::Txid>()).collect::<Result<Vec<_>, _>>() else { skipped.push(v.name.clone()); continue };
        let confirmed: std::collections::HashSet<bitcoin::Txid> = ids.iter().zip(&history).filter(|(_, (_, h))| *h > 0).map(|(i, _)| *i).collect();
        let servers = wallet::servers_for(&s, &v.network);
        let got = match chain::transactions_kept(&servers, &v.network, &ids, &|i| confirmed.contains(i)) { Ok(t) => t, Err(e) => { watch::log(&format!("provenance: {} skipped: {e}", v.name)); skipped.push(v.name.clone()); continue } };
        let Ok(table) = wallet::ours_table(v) else { skipped.push(v.name.clone()); continue };
        let net = wallet::network_of(&v.network);
        let by_id: std::collections::HashMap<bitcoin::Txid, &bitcoin::Transaction> = got.iter().map(|t| (t.compute_txid(), t)).collect();
        // the transactions that paid this vault's deposits, when a public-records snapshot is here to match their addresses
        // against: fetched once, kept (a parent of a confirmed transaction is confirmed), skipped if the server cannot say
        let mut parents: std::collections::HashMap<bitcoin::Txid, bool> = std::collections::HashMap::new();
        for ((txid, height), tx) in history.iter().zip(&got) {
            let e = txs.entry(txid.clone()).or_insert_with(|| provenance::Tx {
                id: txid.clone(), time: 0,
                ins: tx.input.iter().map(|i| provenance::In { op: i.previous_output.to_string(), sats: 0, vault: None, addr: None }).collect(),
                outs: tx.output.iter().enumerate().map(|(n, o)| provenance::Out { op: format!("{txid}:{n}"), sats: o.value.to_sat(), vault: None, addr: bitcoin::Address::from_script(&o.script_pubkey, net).ok().map(|a| a.to_string()) }).collect(),
            });
            if *height > 0 { if let Some(t) = times.get(&format!("{}:{height}", v.network)) { e.time = *t; } }
            for (k, i) in tx.input.iter().enumerate() {
                if let Some(o) = by_id.get(&i.previous_output.txid).and_then(|p| p.output.get(i.previous_output.vout as usize)) {
                    if let Some(x) = e.ins.get_mut(k) { x.sats = o.value.to_sat(); x.addr = bitcoin::Address::from_script(&o.script_pubkey, net).ok().map(|a| a.to_string()); if table(&o.script_pubkey).is_some() { x.vault = Some(v.name.clone()); } }
                } else { parents.entry(i.previous_output.txid).or_insert(*height > 0); }
            }
            for (n, o) in tx.output.iter().enumerate() { if table(&o.script_pubkey).is_some() { if let Some(x) = e.outs.get_mut(n) { x.vault = Some(v.name.clone()); } } }
        }
        if !parents.is_empty() && records::snapshot().is_some() {
            let ids: Vec<bitcoin::Txid> = parents.keys().copied().collect();
            match chain::transactions_kept(&servers, &v.network, &ids, &|i| parents.get(i).copied().unwrap_or(false)) {
                Ok(ps) => {
                    let pb: std::collections::HashMap<bitcoin::Txid, &bitcoin::Transaction> = ps.iter().map(|t| (t.compute_txid(), t)).collect();
                    for (txid, _) in &history { let Some(e) = txs.get_mut(txid) else { continue }; for x in e.ins.iter_mut().filter(|x| x.addr.is_none()) {
                        let Some((pt, pn)) = x.op.split_once(':') else { continue };
                        let (Ok(pt), Ok(pn)) = (bitcoin::Txid::from_str(pt), pn.parse::<usize>()) else { continue };
                        if let Some(o) = pb.get(&pt).and_then(|p| p.output.get(pn)) { x.sats = o.value.to_sat(); x.addr = bitcoin::Address::from_script(&o.script_pubkey, net).ok().map(|a| a.to_string()); }
                    } }
                }
                Err(e) => watch::log(&format!("provenance: {}: the senders' transactions could not be read ({e}); public records on deposits skipped", v.name)),
            }
        }
    }
    let list: Vec<provenance::Tx> = txs.into_values().collect();
    // the balances that are not coins on the chain — an exchange, a custodian's statement, a Spark wallet, a Lightning
    // node, a Liquid wallet — and the places where each touched the chain, for the bucket rules
    let offs: Vec<provenance::OffVault> = s.vaults.iter().filter(|v| !chain_vault(v)).map(|v| {
        let mut o = provenance::OffVault { name: v.name.clone(), default: v.provenance_default.clone(), ..Default::default() };
        if let Some(ex) = &v.exchange { o.kind = "exchange".into(); o.counterparty = Some(ex.provider.clone()); }
        else if let Some(st) = &v.statement { o.kind = "statement".into(); o.counterparty = Some(st.source.clone()); }
        else if v.spark.is_some() { o.kind = "spark".into(); }
        else if let Some(n) = &v.node {
            o.kind = "node".into(); o.counterparty = Some(if n.alias.is_empty() { v.name.clone() } else { n.alias.clone() });
            o.funded_by = n.events.iter().filter(|e| !e.txid.is_empty() && (e.kind == "deposit" || e.kind == "open")).map(|e| (e.txid.clone(), e.time)).collect();
        }
        else if let Some(l) = &v.liquid {
            o.kind = "liquid".into();
            o.pegins = l.txs.values().flat_map(|t| t.pegin.iter().map(move |op| (op.clone(), t.time))).collect();
            o.swaps = liquid::rows(l).iter().filter(|r| r.kind == "swap").map(|r| r.time).collect();
        }
        o
    }).collect();
    let mut coins = provenance::derive(&list, &marks);
    let buckets = provenance::off_chain(&offs, &list, &coins);
    // a node's withdrawal or channel close that paid one of the chain vaults: those coins came from the node, so they
    // carry the node's bucket — said in the trail in the node's words. A second pass when any such rule was added.
    let mut again = false;
    for v in s.vaults.iter().filter(|v| v.node.is_some()) {
        let (Some(n), Some(b)) = (&v.node, buckets.get(&v.name)) else { continue };
        let alias = if n.alias.is_empty() { v.name.clone() } else { n.alias.clone() };
        for e in n.events.iter().filter(|e| !e.txid.is_empty() && (e.kind == "withdrawal" || e.kind == "close")) {
            if marks.rule.contains_key(&e.txid) || !list.iter().any(|t| t.id == e.txid && t.outs.iter().any(|x| x.vault.is_some())) { continue }
            marks.rule.insert(e.txid.clone(), provenance::Mark { status: b.status.clone(), method: Some("channel".into()), counterparty: Some(alias.clone()), by: "rule:node".into(),
                note: Some(format!("{} from your node {alias}, whose sats are {}{}", if e.kind == "close" { "a channel closed" } else { "withdrawn" }, provenance::word(&b.status), if b.status == "known" { " (a node’s public key is a public identity)" } else { "" })), ..Default::default() });
            again = true;
        }
    }
    if again { coins = provenance::derive(&list, &marks); }
    for v in &s.vaults { for op in frozen_ops(v) { if let Some(d) = coins.get_mut(&op) { d.frozen = true; } } }
    records::attach(&list, &mut coins);
    Ok(ProvAll { coins, skipped, buckets })
}

/// Public records (records.rs): the snapshot's state, a refresh, and the records against addresses on a screen.
#[tauri::command]
async fn records_status() -> R<records::Status> { block(|| Ok(records::status())).await }
#[tauri::command]
async fn records_refresh(force: bool) -> R<records::Status> { block(move || records::refresh(force)).await }
#[tauri::command]
async fn records_lookup(addrs: Vec<String>) -> R<Vec<Vec<records::Rec>>> { block(move || Ok(addrs.iter().map(|a| records::lookup(a)).collect())).await }

#[derive(Deserialize)]
struct MarkIn { status: String, #[serde(default)] method: Option<String>, #[serde(default)] counterparty: Option<String>, #[serde(default)] note: Option<String> }
/// Set, or clear (`mark` None, or status "unknown"), the provenance of one record: a coin (`output:<txid:vout>`),
/// an address (`addr:<address>`, the vault's own or someone else's) or a transaction (`tx:<txid>`). It rides in the
/// same synced record as the label.
#[tauri::command]
async fn provenance_set(name: String, key: String, mark: Option<MarkIn>) -> R<Store> {
    if !(key.starts_with("output:") || key.starts_with("out:") || key.starts_with("addr:") || key.starts_with("tx:")) { return Err("a provenance mark goes on a coin, an address or a transaction".into()); }
    let mark = mark.filter(|m| m.status != "unknown");
    if let Some(m) = &mark {
        if !provenance::STATUSES.contains(&m.status.as_str()) { return Err(format!("{:?} is not a status this app knows", m.status)); }
        if let Some(x) = &m.method { if !provenance::METHODS.contains(&x.as_str()) { return Err(format!("{x:?} is not a method this app knows")); } }
        if m.counterparty.as_ref().map(|c| c.chars().count() > 80).unwrap_or(false) { return Err("a counterparty's name holds up to 80 characters".into()); }
        if m.note.as_ref().map(|c| c.chars().count() > 400).unwrap_or(false) { return Err("the note holds up to 400 characters".into()); }
    }
    let nm = name.clone();
    wallet::update(|s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == nm) {
        v.label_meta.insert(key.clone(), now());   // the mark rides in the synced record, newest wins (labels.rs)
        match &mark {
            Some(m) => { let full = provenance::Mark { status: m.status.clone(), method: m.method.clone().filter(|x| !x.is_empty()), counterparty: m.counterparty.clone().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()), note: m.note.clone().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()), t: now(), by: "you".into() };
                v.more.entry(key.clone()).or_default().insert("provenance".into(), serde_json::to_value(full).unwrap_or_default()); }
            None => { if let Some(r) = v.more.get_mut(&key) { r.remove("provenance"); } }
        }
    })?;
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

/// A vault's default status for coins nothing else classifies, and its policy when a build would mix statuses.
#[tauri::command]
fn vault_provenance(name: String, default: Option<String>, policy: Option<String>) -> R<Store> {
    let default = default.filter(|d| !d.is_empty() && d != "unknown");
    if let Some(d) = &default { if !provenance::STATUSES.contains(&d.as_str()) { return Err(format!("{d:?} is not a status this app knows")); } }
    let policy = policy.filter(|p| !p.is_empty());
    if let Some(p) = &policy { if !provenance::POLICIES.contains(&p.as_str()) { return Err(format!("{p:?} is not a policy this app knows")); } }
    let mut s = wallet::load()?;
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    v.provenance_default = default; v.provenance_policy = policy;
    wallet::save(&s)?;
    Ok(s)
}

#[derive(Deserialize)]
struct ProvItem { vault: String, key: String, #[serde(default)] mark: Option<MarkIn> }
/// Many marks in one write: bulk classification sorts dozens of unclassified coins, across vaults, in one gesture.
/// Each item is checked as provenance_set checks one; the whole batch is refused if any item is wrong.
#[tauri::command]
async fn provenance_set_many(items: Vec<ProvItem>) -> R<Store> {
    if items.is_empty() { return Err("nothing to mark".into()); }
    if items.len() > 5000 { return Err("that is more than one batch can take (5000)".into()); }
    for it in &items {
        if !(it.key.starts_with("output:") || it.key.starts_with("out:") || it.key.starts_with("addr:") || it.key.starts_with("tx:")) { return Err(format!("{}: a provenance mark goes on a coin, an address or a transaction", it.key)); }
        if let Some(m) = &it.mark {
            if m.status != "unknown" && !provenance::STATUSES.contains(&m.status.as_str()) { return Err(format!("{:?} is not a status this app knows", m.status)); }
            if let Some(x) = &m.method { if !x.is_empty() && !provenance::METHODS.contains(&x.as_str()) { return Err(format!("{x:?} is not a method this app knows")); } }
            if m.counterparty.as_ref().map(|c| c.chars().count() > 80).unwrap_or(false) { return Err("a counterparty's name holds up to 80 characters".into()); }
        }
    }
    let mut vaults: Vec<String> = items.iter().map(|i| i.vault.clone()).collect(); vaults.sort(); vaults.dedup();
    wallet::update(|s| {
        let t = now();
        for it in &items {
            let Some(v) = s.vaults.iter_mut().find(|v| v.name == it.vault) else { continue };
            v.label_meta.insert(it.key.clone(), t);
            match it.mark.as_ref().filter(|m| m.status != "unknown") {
                Some(m) => { let full = provenance::Mark { status: m.status.clone(), method: m.method.clone().filter(|x| !x.is_empty()), counterparty: m.counterparty.clone().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()), note: m.note.clone().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()), t, by: "you".into() };
                    v.more.entry(it.key.clone()).or_default().insert("provenance".into(), serde_json::to_value(full).unwrap_or_default()); }
                None => { if let Some(r) = v.more.get_mut(&it.key) { r.remove("provenance"); } }
            }
        }
    })?;
    for name in vaults { let _ = labels_sync(name).await; }
    Ok(wallet::load()?)
}

/// Freeze a coin (BIP 329 `spendable: false`) or thaw it. A frozen coin stays in the holding and in every view, and
/// is left out of Send, Combine and Split until thawed; naming it by hand is refused with the reason.
#[tauri::command]
async fn coin_freeze(name: String, op: String, frozen: bool, why: Option<String>) -> R<Store> {
    if op.split_once(':').map(|(t, n)| t.len() != 64 || n.parse::<u32>().is_err()).unwrap_or(true) { return Err("a coin is named txid:vout".into()); }
    if why.as_ref().map(|c| c.chars().count() > 200).unwrap_or(false) { return Err("the reason holds up to 200 characters".into()); }
    let key = format!("output:{op}");
    let nm = name.clone();
    wallet::update(|s| if let Some(v) = s.vaults.iter_mut().find(|v| v.name == nm) {
        v.label_meta.insert(key.clone(), now());
        if frozen { let r = v.more.entry(key.clone()).or_default(); r.insert("spendable".into(), false.into()); r.insert("frozen".into(), serde_json::json!({ "t": now(), "by": "you", "why": why.clone().map(|w| w.trim().to_string()).filter(|w| !w.is_empty()) })); }
        else if let Some(r) = v.more.get_mut(&key) { r.remove("spendable"); r.remove("frozen"); }
    })?;
    let _ = labels_sync(name).await;
    Ok(wallet::load()?)
}

// ---------- BSMS (BIP 129) ----------
#[tauri::command]
fn bsms_export(name: String) -> R<String> {
    let s = wallet::load()?;
    let v = s.vaults.iter().find(|v| v.name == name).ok_or("no such vault")?;
    let text = bsms_record(v)?;
    let path = files::FileDialog::new().set_title("Save the vault as a BSMS descriptor record").set_file_name(format!("{}.bsms", v.name.replace(' ', "-"))).add_filter("BSMS", &["bsms", "txt"]).save_file().ok_or("cancelled")?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[derive(Debug, Serialize)]
struct BsmsIn { descriptor: String, first_address: String }

/// A BSMS 1.0 descriptor record (BIP 129): version, descriptor, path restrictions, first address. For a vault of
/// extended keys the descriptor is the TEMPLATE — each key ends `/**` — with the restriction line `/0/*,/1/*` and the
/// first address of the first restricted path; "No path restrictions" is only for a descriptor that has none.
pub fn bsms_record(v: &Vault) -> R<String> {
    let first = wallet::address_at(v, 0)?;
    match &v.ext {
        Some(ext) => {
            let body = ext.split('#').next().unwrap_or(ext);
            if !body.contains("/<0;1>/*") { return Err("this vault's descriptor is not written with <0;1>/*, so it cannot be put in a BSMS template".into()); }
            Ok(format!("BSMS 1.0\n{}\n/0/*,/1/*\n{first}\n", body.replace("/<0;1>/*", "/**")))
        }
        None => Ok(format!("BSMS 1.0\n{}\nNo path restrictions\n{first}\n", v.descriptor)),
    }
}

/// Read a BSMS record into the text the Restore screen reads — and CHECK its fourth line: the first address is there
/// so both sides can confirm they derived the same wallet, and a record whose address this app does not derive is
/// refused rather than restored into a vault that watches the wrong addresses.
pub fn bsms_read(text: &str, network: &str) -> R<BsmsIn> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() < 2 || !lines[0].starts_with("BSMS") { return Err("not a BSMS descriptor record (first line should be 'BSMS 1.0')".into()); }
    let (desc, restrictions, claimed) = (lines[1], lines.get(2).copied().unwrap_or(""), lines.get(3).copied().unwrap_or(""));
    if names_extended_keys(desc) {
        let restricted = restrictions.replace(' ', "");
        if !(restricted == "/0/*,/1/*" || restrictions.eq_ignore_ascii_case("No path restrictions")) {
            return Err(format!("this record restricts its keys to {restrictions:?}; this app reads wallets of receive and change, /0/*,/1/*"));
        }
        let descriptor = desc.split('#').next().unwrap_or(desc).replace("/**", "/<0;1>/*");
        let info = ext_for_this_network(&descriptor, network)?;
        let mut v = ext_vault(String::new(), &info, &[]);
        let derived = wallet::address_at(&v, 0)?; v.address = derived.clone();
        if !claimed.is_empty() && claimed != derived { return Err(format!("the record says its first address is {claimed}, but these keys give {derived}: the record and its keys do not agree, so it was not read")); }
        return Ok(BsmsIn { descriptor: info.descriptor, first_address: derived });
    }
    let desc = desc.replace("/**", "");
    let (threshold, keys) = wallet::keys_of(&desc)?;
    let descriptor = wallet::descriptor_for(threshold, &keys)?;
    Ok(BsmsIn { descriptor, first_address: claimed.to_string() })
}

/// Read a BSMS 1.0 descriptor record from a file.
#[tauri::command]
fn bsms_import() -> R<BsmsIn> {
    let path = files::FileDialog::new().set_title("Open a BSMS descriptor record").add_filter("BSMS", &["bsms", "txt"]).pick_file().ok_or("cancelled")?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let s = wallet::load()?;
    bsms_read(&text, &s.settings.network)
}

/// The same wallet, written the way another wallet writes it. A vault's descriptor is kept exactly as it was pasted, and
/// one pasted before that was true is stored in the canonical form (48' rather than 48h — and so a different checksum
/// from the one Sparrow or the SeedSigner shows). This replaces the TEXT only, and only when it is the same wallet.
#[tauri::command]
fn vault_ext_rewrite(name: String, text: String) -> R<Store> {
    let mut s = wallet::load()?;
    let v = s.vaults.iter_mut().find(|v| v.name == name).ok_or("no such vault")?;
    let stored = v.ext.clone().ok_or("this vault's keys are cards; its recovery line is its own")?;
    let (old, new) = (wallet::ext_parse(&stored)?.ok_or("stored descriptor")?, wallet::ext_parse(&text)?.ok_or("that names no extended keys")?);
    if old.canonical != new.canonical { return Err("that is a different wallet from this vault's, so it was not put in its place".into()); }
    if !text.trim().contains('#') { return Err("paste it with its checksum (the #… at the end), exactly as the other wallet shows it".into()); }
    v.ext = Some(new.descriptor.clone()); v.descriptor = new.descriptor;
    wallet::save(&s)?;
    Ok(s)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}


// ------------------------------------------------------------------ watcher --
mod watch {
    use crate::{chain, wallet};
    use tauri::{AppHandle, Emitter};
    use tauri_plugin_notification::NotificationExt;

    /// `kind`: "in" | "out" | "tx" (no net change) | "confirmed" — the window draws each differently
    #[derive(Clone, serde::Serialize)]
    pub struct Event { pub vault: String, pub kind: &'static str, pub title: String, pub body: String, pub txid: String }

    /// One pass over every vault: what changed since last time, as notifications.
    pub fn log(line: &str) {
        use std::io::Write;
        let p = wallet::store_path().with_file_name("watch.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let _ = writeln!(f, "{} {line}", chrono_now());
            if f.metadata().map(|m| m.len() > 2_000_000).unwrap_or(false) { let _ = std::fs::write(&p, ""); }
        }
    }
    fn chrono_now() -> String {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let (h, m, sec) = (((t + 10 * 3600) / 3600) % 24, (t / 60) % 60, t % 60); // Brisbane, UTC+10, no DST
        format!("{h:02}:{m:02}:{sec:02}")
    }

    /// How many syncs the screen has in flight. The watcher's pass waits while there are any: both read the same
    /// node over the same connections, and the person at the screen is the one waiting.
    pub static SYNCING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn yield_to_screen() { let t = std::time::Instant::now(); while SYNCING.load(std::sync::atomic::Ordering::SeqCst) > 0 && t.elapsed() < std::time::Duration::from_secs(180) { std::thread::sleep(std::time::Duration::from_millis(500)); } }

    pub fn pass() -> Vec<Event> {
        // a store that cannot be read (damaged, or locked) means no pass at all: nothing is compared, nothing is saved
        let s0 = match wallet::load() { Ok(s) => s, Err(e) => { if e != crate::lockbox::LOCKED { log(&format!("pass skipped: {e}")); } return Vec::new() } };
        let mut out = Vec::new();
        let vaults = s0.vaults.clone();
        // what each vault's scan found, written to the store ONCE at the end of the pass: a pass over fifty vaults used
        // to write the whole sealed store fifty times a minute
        let mut writes: Vec<(String, wallet::Seen, Vec<String>, (u32, u32, u32, u32))> = Vec::new();
        for (n, v) in vaults.iter().enumerate() {
            let tag = format!("vault {}", n + 1);   // the log is readable by anyone who can read the disk: no names, amounts or ids in it
            if v.liquid.is_some() { continue; }   // a Liquid wallet is read on its own sync; its sidechain is not this watcher's chain
            yield_to_screen();
            let servers = wallet::servers_for(&s0, &v.network);
            let sc = match wallet::scan(v, &servers, s0.settings.gap) { Ok(sc) => sc, Err(e) => { log(&format!("{tag}: scan failed: {e}")); continue } };
            // re-read after the slow part, so a sync that saved meanwhile is not erased (a read of an unchanged file is a copy, not a parse)
            let mut s = match wallet::load() { Ok(s) => s, Err(e) => { log(&format!("pass stopped: {e}")); break } };
            let seen = s.seen.entry(v.name.clone()).or_default();
            let now_txs: std::collections::HashMap<String, i32> = sc.history.iter().map(|(t, h, _)| (t.clone(), *h)).collect();
            let now_coins: std::collections::HashMap<String, u64> = sc.coins.iter().map(|c| (format!("{}:{}", c.txid, c.vout), c.value)).collect();
            // a confirmed transaction does not vanish; a scan that lost one came from a server that answered badly
            if let Some(gone) = seen.txs.iter().find(|(t, h)| **h > 0 && !now_txs.contains_key(*t)) {
                let _ = gone; log(&format!("{tag}: scan lost a confirmed transaction; ignoring this pass"));
                continue;
            }
            let before = out.len();
            if seen.primed {
                for (txid, h) in &now_txs {
                    let gained: u64 = now_coins.iter().filter(|(k, _)| k.starts_with(txid.as_str()) && !seen.coins.contains_key(*k)).map(|(_, v)| v).sum();
                    match seen.txs.get(txid) {
                        None => {
                            let lost: u64 = seen.coins.iter().filter(|(k, _)| !now_coins.contains_key(*k)).map(|(_, v)| v).sum();
                            let net = gained as i64 - lost as i64;
                            let short = format!("{}…{}", &txid[..8], &txid[txid.len() - 6..]);
                            if net == 0 {
                                out.push(Event { vault: v.name.clone(), kind: "tx", txid: txid.clone(), title: format!("{}: new transaction", v.name), body: format!("{short} · {}", if *h > 0 { "confirmed" } else { "in the mempool" }) });
                            } else if net > 0 {
                                out.push(Event { vault: v.name.clone(), kind: "in", txid: txid.clone(), title: format!("{}: {} sats arrived", v.name, fmt(net as u64)), body: format!("{short} · {}", if *h > 0 { "confirmed" } else { "waiting for a confirmation" }) });
                            } else {
                                out.push(Event { vault: v.name.clone(), kind: "out", txid: txid.clone(), title: format!("{}: {} sats sent", v.name, fmt((-net) as u64)), body: format!("{short} · {}", if *h > 0 { "confirmed" } else { "in the mempool" }) });
                            }
                        }
                        Some(prev) if *prev <= 0 && *h > 0 => {
                            out.push(Event { vault: v.name.clone(), kind: "confirmed", txid: txid.clone(), title: format!("{}: confirmed", v.name), body: format!("{}…{} is in block {}", &txid[..8], &txid[txid.len() - 6..], fmt(*h as u64)) });
                        }
                        _ => {}
                    }
                }
            }
            let primed_before = seen.primed;
            let seen_now = wallet::Seen { txs: now_txs, coins: now_coins, primed: true };
            let (n, sm, nc, smc) = (sc.next, sc.scan_max, sc.next_change, sc.scan_max_change);
            let name = v.name.clone();
            let fresh: Vec<String> = out[before..].iter().filter(|e| e.kind != "confirmed").map(|e| e.txid.clone()).collect();
            // nothing to write when the vault is as it was last seen and the scan moved nothing: most passes, most vaults
            let changed = s.seen.get(&v.name).map(|p| p.txs != seen_now.txs || p.coins != seen_now.coins || !p.primed).unwrap_or(true)
                || (v.next, v.scan_max, v.next_change, v.scan_max_change) != (n, sm, nc, smc) || !fresh.is_empty();
            if changed { writes.push((name, seen_now, fresh, (n, sm, nc, smc))); }
            log(&format!("{tag}: {} coins, {} txs, primed_before={primed_before}, events={}, changed={changed}", sc.coins.len(), sc.history.len(), out.len() - before));
        }
        if !writes.is_empty() {
            let count = writes.len();
            let r = wallet::update(move |s| {
                // a transaction first noticed from here: say so, and where "here" was, unless it was made here (then it already says)
                let (t, fix, exact) = (super::now(), if s.settings.location { crate::location::fresh(super::now(), 1800) } else { None }, s.settings.location_exact);
                for (name, seen_now, fresh, (n, sm, nc, smc)) in writes {
                    s.seen.insert(name.clone(), seen_now);
                    if let Some(vm) = s.vaults.iter_mut().find(|x| x.name == name) {
                        for txid in &fresh { crate::context::stamp(vm, txid, crate::context::build("seen", fix.clone(), exact, t), t); }
                        vm.next = n; vm.scan_max = sm; vm.next_change = nc; vm.scan_max_change = smc;
                    }
                }
            });
            log(&format!("pass: {count} vault(s) written in one save={}", r.as_ref().map(|_| "ok").unwrap_or("FAILED")));
        }
        out
    }

    fn fmt(n: u64) -> String {
        let s = n.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() { if i > 0 && (s.len() - i) % 3 == 0 { out.push(','); } out.push(ch); }
        out
    }

    pub fn start(app: AppHandle) {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(8));
            loop {
                if crate::net::offline() { std::thread::sleep(std::time::Duration::from_secs(20)); continue; }   // nothing goes out while offline, least of all on a timer
                let events = pass();
                for e in &events {
                    let r = app.notification().builder().title(&e.title).body(&e.body).show();
                    log(&format!("notify ({}): {}", e.kind, match &r { Ok(_) => "sent".to_string(), Err(e) => format!("FAILED {e}") }));
                    let _ = app.emit("vault-changed", &e.vault);
                    let _ = app.emit("vault-event", e);   // the window shows its own notice too: a Focus can silence the system one
                }
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        });
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_notification::init());
    // the wire to a key on a phone (transport.rs)
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let builder = builder.plugin(tauri_plugin_keylink::init());
    builder
        .setup(|app| {
            // an Android phone has no "user's data folder" to find by itself: the system tells the app where it lives
            #[cfg(target_os = "android")]
            { use tauri::Manager; if let Ok(data) = app.path().app_data_dir() { let docs = app.path().document_dir().unwrap_or_else(|_| data.join("Documents")); profiles::set_system_dirs(data, docs); } }
            std::thread::spawn(|| loop { std::thread::sleep(std::time::Duration::from_secs(30)); spark_auth::prune(); });
            let _ = profiles::migrate_legacy(now());   // the window asks again and is told what moved
            profiles::open_from_env(now());
            attach::clear_opened();
            net::attach(app.handle().clone());
            if let Ok(s) = wallet::load() { net::seed(s.settings.offline); }
            // the displays: a private profile does not draw while another is attached, so the window hears every change
            let hd = app.handle().clone();
            std::thread::spawn(move || { let mut last = profiles::guard::displays(); loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let now_d = profiles::guard::displays();
                if now_d != last { last = now_d; use tauri::Emitter; let _ = hd.emit("displays-changed", now_d); }
            } });   // a store that cannot be read yet is seeded by the window's first store_get
            watch::start(app.handle().clone());
            // when the Mac's screen locks, so does this: the key leaves memory and the window is told to forget what it knew
            let h = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(3));
                if lockbox::mac::screen_locked() && lockbox::sealed_mode() && std::env::var_os("A2K_STORE_KEY").is_none() && lockbox::unlocked() && lockbox::slots().ok().flatten().map(|s| s.with_screen).unwrap_or(true) {
                    lockbox::lock(); use tauri::Emitter; let _ = h.emit("app-locked", ());
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![search_all, profiles_list, profile_open, profile_close, profile_create, profile_update, profile_delete, profile_picture_pick, guard_displays, guard_sharing, guard_override, vault_move_start, move_land, persona_generate, persona_defaults, transfer_answer, transfer_unanswer, transfer_links, device_key_read, device_key_file, vault_create_signers, net_offline, drill_every, cost_method_set, vault_cost_method, vault_ext_rewrite, cards_other, prices_series, perf_log, cycle_curve, cycle_now, cycle_marks, location_status, location_preview, location_now, place_search, ctx_set, tx_map, tx_pdf, lock_status, lock_start, lock_open_mac, lock_open_card, lock_now, lock_add_card, lock_remove_card, lock_settings, open_url, vault_activity, tx_detail, node_status, device_locale, contact_save, contact_delete, contact_used, vault_receive_address, vault_key_seen, key_form_seen, vault_pdf, vault_shares_pdf, record_pdf, address_flow, vault_exposure, report_pdf, notify_test, spend_ceremony, spend_qr, spend_pdf, spend_import, seal_status, seal_write, seal_read, seal_unlock, seal_adopt, seal_preview, seal_restore, label_set, note_set, attach_paths, attach_pick, attach_bytes, attach_remove, attach_open, attach_have, attach_thumb, attach_fetch, icon_fetch, labels_sync, labels_export, labels_import, bsms_export, bsms_import, vault_addresses, message_sign_key, message_stage, message_finish, message_verify,
            cards_list, card_generate, attach_view, profiles_refresh, sync_face_refresh, sync_status, sync_enable, sync_rotate, sync_remove_card, sync_now, sync_removal_decide, store_backups, store_backup_bring, sync_tick, sync_check_files, sync_check, sync_disable, sync_find, sync_adopt, card_survey, card_tap, nk_firmware, nk_firmware_update, secret_preview, card_init_key_from, card_import, card_init_resume_check, key_setup_restart, card_reset, card_pin_change_pad, platform, ui_note, card_pin_judge, card_init_pins, card_init_check, card_init_harden, card_init_key, card_init_prove, key_setup_skip, store_get, vault_create, descriptor_parse, vault_restore, vault_recovery, vault_rename, vault_order, vault_forget, sp_watch, sp_rescan, sp_forget, sp_cancel, sp_address, vault_address_kind, statement_pick, statement_preview, statement_columns, statement_import, node_check, node_add, node_retire, node_import_pick, node_import, node_ledger_csv, activity_csv_save, clipboard_write, key_card_open, place_save, place_delete, key_place_set, spend_preview_own, spend_build_own, entity_save, entity_delete, vault_entity_set, icon_set, icon_pick, exchange_pick_preview, exchange_import, exchange_pick_raw, exchange_map_preview, spend_preview, disposal_set, arrival_set, muun_restore, muun_check, liquid_restore, spark_restore, spark_restore_words, spark_discover, spark_discovery_cancel, spark_enroll, spark_unlock, spark_forget, spark_memos, spark_owner_import, spark_reader_generate, spark_session_status, seed_wordlist, seed_check, xpub_restore,
            settings_set, vault_sync, vault_last, fees_get, servers_test, spend_build, spend_sign, spend_status, spend_broadcast, spend_export, spend_discard,
            engraver_find, engraver_jog, engraver_run, engraver_cancel, vault_shares_plates, share_rewrap,
            provenance_all, provenance_set, provenance_set_many, vault_provenance, coin_freeze, records_status, records_refresh, records_lookup
        ])
        .build(tauri::generate_context!())
        .expect("error while running Any Two Keys")
        .run(|_, event| { if let tauri::RunEvent::Exit = event { lockbox::lock(); } });   // readable copies handed to a viewer go when the app does
}

#[cfg(test)]
mod sheet_tests {
    use super::*;

    const KEY: &str = concat!("tx:", "abababababababababababababababababababababababababababababababab");

    fn vault() -> wallet::Vault {
        let mut v: wallet::Vault = serde_json::from_value(serde_json::json!({
            "name": "mineracks vault", "network": "mainnet", "threshold": 2, "descriptor": "wsh(multi(2,…))", "address": "bc1q…", "created": 1_789_000_000,
            "keys": [{ "name": "laptop", "serial": 1, "pubkey": "02aa" }, { "name": "keyring", "serial": 2, "pubkey": "02bb" }, { "name": "off-site", "serial": 3, "pubkey": "02cc" }],
        })).unwrap();
        v.labels.insert(KEY.into(), "Lets check if labelling still works".into());
        v.notes.insert(KEY.into(), "Ordered 17 Sep, invoice 4471.\nAsk Sam about the warranty.".into());
        v.files.insert(KEY.into(), vec![
            serde_json::json!({ "name": "invoice-4471.pdf", "mime": "application/pdf", "size": 217_344, "sha256": "ab".repeat(32), "t": 1 }),
        ]);
        v.more.insert(KEY.into(), serde_json::from_value(serde_json::json!({ "ctx": {
            "t": 1_789_600_000u64, "how": "made", "place": "445 Upper Edward Street, Spring Hill, Brisbane, Queensland 4000, Australia",
            "geo": { "lat": -27.462, "lon": 153.025, "acc": 110 },
            "device": { "name": "Piers’s MacBook PRO", "model": "MacBookPro17,1", "os": "macOS 27.0", "app": "0.1.0" } } })).unwrap());
        v
    }

    fn spend() -> activity::Detail {
        serde_json::from_value(serde_json::json!({
            "txid": "ab".repeat(32), "wtxid": "cd".repeat(32), "version": 2, "locktime": 0, "size": 380, "vsize": 189, "weight": 756, "rbf": true,
            "net": -5_190i64, "fee": 190u64, "fee_rate": 1.0053, "height": 967_531, "tip": 967_600, "block": "0000000000000000000112ab", "time": 1_789_600_120u32,
            "proof": "proved", "position": 1_757,
            "inputs": [{ "outpoint": "ee:1", "address": "bc1qvault", "sats": 20_000u64, "ours": 0, "sequence": 4_294_967_293u32, "witness": 4, "signers": ["laptop", "off-site"] }],
            "outputs": [{ "n": 0, "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", "sats": 5_000u64, "kind": "P2WPKH", "ours": null },
                        { "n": 1, "address": "bc1qvaultchange", "sats": 14_810u64, "kind": "P2WSH", "ours": 2_147_483_648u32 }],
            "hex": "0200000000010".repeat(60)
        })).unwrap()
    }

    /// The date on a printed sheet, against what Python's own UTC formatting gives for the same instants.
    #[test]
    fn the_date_on_a_sheet_is_the_right_one() {
        for (t, want) in [(1_789_600_120u64, "Wed 16 Sep 2026, 23:08"), (1_758_286_000, "Fri 19 Sep 2025, 12:46"), (0, "Thu 1 Jan 1970, 00:00"), (951_782_400, "Tue 29 Feb 2000, 00:00")] {
            assert_eq!(chrono_ish(t), want);
        }
    }

    /// The sheet a person will actually print, built without a network and read back by pypdf in `test/pdf-check.py`.
    #[test]
    fn a_transaction_sheet_says_what_the_screen_says() {
        let (v, d) = (vault(), spend());
        let contacts = vec![wallet::Contact { name: "hardware shop".into(), address: "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4".into(), network: "mainnet".into(), added: 1, used: 2, last_used: 1 }];
        let q = Some(activity::Quote { price: 164_500.0, basis: "hourly 2026-09-18 08:00 UTC".into() });
        let (title, subtitle, blocks) = tx_blocks(&v, &d, &contacts, "AUD", &q, &q, false);
        assert_eq!(title, "Lets check if labelling still works");
        assert!(subtitle.starts_with("mineracks vault · printed 20"));
        let flat = format!("{:?}", blocks.iter().map(|b| match b {
            export::Block::Facts(kv) => kv.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("|"),
            export::Block::Heading(h) => format!("#{h}"), export::Block::Para(p) => p.clone(), export::Block::Mono(m) => format!("hex:{}", m.len()),
            export::Block::Jpeg { caption, .. } => format!("img:{caption}"), export::Block::Rule => "---".into(), export::Block::Chart { title, .. } => format!("chart:{title}") }).collect::<Vec<_>>());
        for want in [
            "Amount=−5,190 sats", "Worth then=−8.54 AUD  (hourly 2026-09-18 08:00 UTC)",   // 5,190 sats at 164,500/BTC
            "To=bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4  (hardware shop)",        // the address book names it
            "Change=bc1qvaultchange  (mineracks vault · change #0)",
            "Fee=190 sats · 1.01 sat/vB", "Signed by=laptop and off-site",
            "Status=confirmed · 70 blocks deep", "When=Wed 16 Sep 2026, 23:08 UTC",
            "#Where and on what", "445 Upper Edward Street", "Position=-27.462, 153.025  (to about 110 m)", "Made on=Piers’s MacBook PRO",
            "#Your note", "Ask Sam about the warranty.", "invoice-4471.pdf · 212 KB",
            "Inclusion=proved", "position 1,757", "hex:780",
        ] { assert!(flat.contains(want), "the sheet does not say {want:?}\n{flat}"); }
        assert!(!flat.contains("#Label"), "the label is the title; it is not printed twice");

        // a deposit reads the other way round, and says where the money did NOT happen
        let mut dep = spend();
        dep.net = 9_171; dep.fee = Some(188); dep.fee_rate = None;
        dep.inputs[0].ours = None; dep.inputs[0].signers.clear();
        dep.outputs[0].ours = Some(0); dep.outputs[1].ours = Some(0);
        let mut v2 = vault();
        v2.more.get_mut(KEY).unwrap().get_mut("ctx").unwrap()["how"] = "seen".into();
        let (_, _, b2) = tx_blocks(&v2, &dep, &[], "AUD", &q, &q, false);
        let f2 = format!("{:?}", b2.iter().map(|b| match b { export::Block::Facts(kv) => kv.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("|"), export::Block::Para(p) => p.clone(), _ => String::new() }).collect::<Vec<_>>());
        assert!(f2.contains("Amount=+9,171 sats") && f2.contains("From=outside this vault · 1 input") && f2.contains("Fee=188 sats, paid by the sender"), "{f2}");
        assert!(f2.contains("First seen on=") && f2.contains("wherever the sender was"), "a deposit must not claim it was made here: {f2}");
        assert!(!f2.contains("Signed by"), "a deposit was not signed by our keys");

        // no label, no note, no place, no money: still a sheet, and its title says which transaction
        let bare: wallet::Vault = serde_json::from_value(serde_json::json!({ "name": "signet test vault", "network": "signet", "threshold": 2, "keys": [], "descriptor": "", "address": "", "created": 0 })).unwrap();
        let (t3, _, b3) = tx_blocks(&bare, &spend(), &[], "", &None, &None, false);
        assert_eq!(t3, "Wed 16 Sep 2026, 23:08 · −5,190 sats");
        let f3 = format!("{b3:?}").replace("Jpeg { data: [", "Jpeg { data: [… ");
        assert!(!f3.contains("Worth") && !f3.contains("Where and on what") && !f3.contains("Your note"), "nothing is invented for an empty record: {f3}");

        let pdf = export::doc(&title, &subtitle, &blocks).unwrap();
        let dir = std::env::temp_dir().join("a2k-pdf"); std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sheet.pdf"), &pdf).unwrap();
    }
}

#[cfg(test)]
mod bsms_tests {
    use super::*;
    fn fixture(k: &str) -> String { let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/ext-descriptors.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap(); f[k]["descriptor"].as_str().unwrap().to_string() }
    fn ext(desc: &str) -> Vault { let i = wallet::ext_parse(desc).unwrap().unwrap(); let mut v = ext_vault("t".into(), &i, &[]); v.address = wallet::address_at(&v, 0).unwrap(); v }

    #[test]
    fn a_bsms_record_of_extended_keys_is_the_bip129_template_and_reads_back_to_the_same_wallet() {
        let v = ext(&fixture("sortedmulti"));
        let rec = bsms_record(&v).unwrap();
        let lines: Vec<&str> = rec.lines().collect();
        assert_eq!(lines[0], "BSMS 1.0");
        assert!(lines[1].contains("/**") && !lines[1].contains("<0;1>") && !lines[1].contains('#'), "a template: each key ends /**");
        assert_eq!(lines[2], "/0/*,/1/*", "restricted to receive and change — never 'No path restrictions' for a wallet that has them");
        assert_eq!(lines[3], wallet::address_at(&v, 0).unwrap());
        let back = bsms_read(&rec, "mainnet").unwrap();
        let (a, b) = (wallet::ext_parse(&back.descriptor).unwrap().unwrap(), wallet::ext_parse(&fixture("sortedmulti")).unwrap().unwrap());
        assert_eq!(a.canonical, b.canonical, "the record reads back as the very same wallet");
    }
    #[test]
    fn a_record_whose_address_its_keys_do_not_give_is_refused() {
        let rec = bsms_record(&ext(&fixture("sortedmulti"))).unwrap();
        let other = wallet::address_at(&ext(&fixture("multi")), 0).unwrap();
        let lie = rec.replace(rec.lines().nth(3).unwrap(), &other);
        assert!(bsms_read(&lie, "mainnet").unwrap_err().contains("do not agree"));
    }
}

#[cfg(test)]
mod signers_vault_tests {
    use super::*;
    fn mixed() -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/mixed-descriptor.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap() }
    fn keys(order: [usize; 3]) -> Vec<SignerIn> {
        let f = mixed(); let cards: Vec<String> = f["cards"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
        let x = f["xkey"].as_str().unwrap().to_string();
        let all = vec![
            SignerIn { name: "seedsigner".into(), device: "seedsigner".into(), card: None, expression: Some(x), serial: 0 },
            SignerIn { name: "card one".into(), device: "yubikey".into(), card: Some(cards[0].clone()), expression: None, serial: 111 },
            SignerIn { name: "card two".into(), device: "nitrokey3".into(), card: Some(cards[1].clone()), expression: None, serial: 222 }];
        order.iter().map(|&i| SignerIn { name: all[i].name.clone(), device: all[i].device.clone(), card: all[i].card.clone(), expression: all[i].expression.clone(), serial: all[i].serial }).collect()
    }
    #[test]
    fn any_order_of_a_device_and_two_cards_makes_the_vault_embit_derives_and_each_name_stays_with_its_key() {
        let f = mixed();
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let v = signers_vault("m".into(), 2, &keys(order), "mainnet").unwrap();
            for (chain, base) in [("recv", 0u32), ("chg", wallet::CHANGE)] {
                for (i, want) in f[chain].as_array().unwrap().iter().enumerate() { assert_eq!(wallet::address_at(&v, base | i as u32).unwrap(), want.as_str().unwrap(), "{order:?} {chain} {i}"); }
            }
            let by = |n: &str| v.keys.iter().find(|k| k.name == n).unwrap().clone();
            assert_eq!((by("card one").pubkey, by("card one").device.as_deref(), by("card one").serial), (f["cards"][0].as_str().unwrap().to_string(), Some("yubikey"), 111), "{order:?}");
            assert_eq!(by("card two").device.as_deref(), Some("nitrokey3"));
            assert!(by("seedsigner").pubkey.starts_with("[c9ad277c/48h/0h/0h/2h]xpub"), "{}", by("seedsigner").pubkey);
        }
    }
    /// One made-up coin at receive index 3 of the mixed vault; the spend pays 30,000 sats away with change to change index 2.
    fn mixed_spend() -> (Vault, wallet::Built) {
        let v = signers_vault("m".into(), 2, &keys([0, 1, 2]), "mainnet").unwrap();
        let coin = wallet::CoinAt { txid: "aa".repeat(32), vout: 1, value: 100_000, height: 900_000, index: 3 };
        let to = "bc1q08zdgswgey4kqeau8af0v7ak8e72aqdpnhhsc45uqdush8qs44zs4zwyh7";   // another wallet's (ext-descriptors.json, sortedmulti receive 0)
        let b = wallet::build(&v, &[coin], wallet::CHANGE | 2, to, 30_000, 2.0, false, None).unwrap();
        (v, b)
    }
    /// Writes the unsigned spend for the fixture generator (tools/mixed-sign-fixture.py) to sign with embit.
    #[test] #[ignore]
    fn emit_mixed_spend() { println!("PSBT {}", mixed_spend().1.psbt); }

    /// The whole round trip a SeedSigner makes, with embit — the library SeedSigner signs with — standing in for it:
    /// our PSBT tells it enough to find its key and see change as change; it hands back only its signature; a card
    /// signs too; the app merges both, checks each against its own sighash, and finalises.
    #[test]
    fn a_spend_signed_by_the_seedsigner_and_a_card_merges_checks_and_finalises() {
        use std::str::FromStr;
        let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/mixed-signed.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let (v, b) = mixed_spend();
        assert_eq!(b.psbt, f["unsigned"].as_str().unwrap(), "the spend is built exactly as the fixture was signed");
        let p = bitcoin::psbt::Psbt::from_str(&b.psbt).unwrap();
        let fp = bitcoin::bip32::Fingerprint::from_str("c9ad277c").unwrap();
        assert!(p.inputs[0].bip32_derivation.values().any(|(f, path)| *f == fp && path.to_string() == "48'/0'/0'/2'/0/3"), "the device finds its key at its full path");
        assert!(p.outputs[1].bip32_derivation.values().any(|(f, path)| *f == fp && path.to_string() == "48'/0'/0'/2'/1/2"), "change carries the device's path, so it can see it is change");
        assert!(p.outputs[0].bip32_derivation.is_empty(), "the payment is not ours");
        // the device's answer, minimal as a SeedSigner's is: no witness UTXO, no script
        let dev = export::parse(f["device_minimal"].as_str().unwrap().as_bytes()).unwrap();
        assert!(dev.inputs[0].witness_utxo.is_none() && dev.inputs[0].partial_sigs.len() == 1);
        let merged = wallet::adopt(&v, dev.clone(), Some(&b.psbt)).unwrap();
        let c = wallet::ceremony(&v, &merged).unwrap();
        assert_eq!((c.have, c.ready), (1, false));
        assert_eq!(c.keys.iter().find(|k| k.name == "seedsigner").unwrap().signed, 1, "the signature is the device's, by name");
        // alone, with nothing in progress, a minimal answer cannot be checked and is refused rather than trusted
        assert!(wallet::adopt(&v, dev, None).is_err());
        let card = export::parse(f["card_one"].as_str().unwrap().as_bytes()).unwrap();
        let both = wallet::adopt(&v, card, Some(&merged)).unwrap();
        let c = wallet::ceremony(&v, &both).unwrap();
        assert_eq!((c.have, c.need, c.ready), (2, 2, true));
        assert_eq!(c.keys.iter().filter(|k| k.signed == 1).map(|k| k.name.as_str()).collect::<Vec<_>>(), ["seedsigner", "card one"]);
        let tx = wallet::finalize(&both).unwrap();
        assert_eq!(bitcoin::consensus::encode::serialize_hex(&tx), f["final_tx"].as_str().unwrap_or(""), "the finished transaction is byte-for-byte what embit expects");
    }
    /// A card's key is derived from nothing, so miniscript gives it an origin with an EMPTY path. A SeedSigner reads
    /// the path of the FIRST key on a change output two levels from its end — `"m".split("/")[-2]` — and threw
    /// `IndexError: list index out of range` on Piers's bench (2026-09-23), stopping before it could show the spend.
    /// Keys with no derivation are left out; every derivation that survives is one a signer can act on.
    #[test]
    fn no_key_is_given_a_derivation_it_does_not_have_so_a_device_can_read_every_path_it_finds() {
        use std::str::FromStr;
        let p = bitcoin::psbt::Psbt::from_str(&mixed_spend().1.psbt).unwrap();
        let every = p.inputs.iter().map(|i| &i.bip32_derivation).chain(p.outputs.iter().map(|o| &o.bip32_derivation));
        let mut seen = 0;
        for d in every {
            for (key, (_, path)) in d {
                assert!(!path.is_empty(), "{key} carries an empty path — the device reads \"m\" and crashes");
                // what psbt_views.py:123 does with it: the last two levels must be there to read
                assert!(path.len() >= 2 && matches!(path[path.len() - 2].to_string().as_str(), "0" | "1"), "{key}: {path}");
                seen += 1;
            }
        }
        assert_eq!(seen, 2, "one derivation on the input and one on change — the device's key, and no other");
    }
    /// A spend built before the fix is still in Piers's store, and it is the PSBT the device reads — so it is
    /// repaired where it lies (`spend_ceremony`, `spend_qr`) rather than rebuilt. The signatures already on it must
    /// survive that: `bip32_derivation` is covered by no sighash.
    #[test]
    fn a_spend_staged_before_the_fix_is_repaired_where_it_lies_and_keeps_its_signatures() {
        use std::str::FromStr;
        let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/mixed-signed.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let (v, b) = mixed_spend();
        // put the empty paths back, as the old build wrote them
        let mut old = bitcoin::psbt::Psbt::from_str(&b.psbt).unwrap();
        let card = bitcoin::PublicKey::from_str(&v.keys.iter().find(|k| k.serial == 111).unwrap().pubkey).unwrap();
        let none = (bitcoin::bip32::Fingerprint::from_str("d2e05f32").unwrap(), bitcoin::bip32::DerivationPath::master());
        old.outputs[1].bip32_derivation.insert(card.inner, none.clone());
        old.inputs[0].bip32_derivation.insert(card.inner, none);
        let paths: Vec<String> = old.outputs[1].bip32_derivation.values().map(|(_, p)| p.to_string()).collect();
        assert!(paths.iter().any(|p| p.is_empty()), "the old shape: an empty path on change — {paths:?}");
        assert_eq!(paths[0], "", "and it sorts FIRST, which is the one the device reads");
        let staged = wallet::adopt(&v, export::parse(f["device_minimal"].as_str().unwrap().as_bytes()).unwrap(), Some(&old.to_string())).unwrap();
        let before = wallet::ceremony(&v, &staged).unwrap();
        let fixed = wallet::without_pathless(&staged).expect("it had entries to drop");
        let after = wallet::ceremony(&v, &fixed).unwrap();
        assert_eq!((before.have, after.have), (1, 1), "the signature already on it survives the repair");
        let p = bitcoin::psbt::Psbt::from_str(&fixed).unwrap();
        for d in p.inputs.iter().map(|i| &i.bip32_derivation).chain(p.outputs.iter().map(|o| &o.bip32_derivation)) {
            for (_, (_, path)) in d { assert!(path.len() >= 2, "{path} would still crash the device"); }
        }
        assert!(wallet::without_pathless(&fixed).is_none(), "a clean spend is left alone, so nothing is rewritten on every poll");
    }
    /// SeedSigner will not verify change until it has shown the wallet's cosigner fingerprints, and a fixed key has
    /// no origin to take one from: `hexlify(None)` → `TypeError: a bytes-like object is required, not 'NoneType'`
    /// (`seed_views.py:2067`, on the bench 2026-09-23). The line we SHOW gives each fixed key the origin it implies.
    /// It must remain the very same wallet: same addresses, same vault when read back.
    #[test]
    fn the_line_shown_to_a_device_names_every_key_and_is_still_the_same_wallet() {
        use std::str::FromStr;
        let v = signers_vault("m".into(), 2, &keys([0, 1, 2]), "mainnet").unwrap();
        let stored = v.ext.clone().unwrap();
        let shown = wallet::recovery_line(&v);
        assert!(stored.contains(",02") || stored.contains(",03"), "as stored, a card's key is written plainly: {stored}");
        assert!(!shown.contains(",02") && !shown.contains(",03"), "as shown, every key carries an origin: {shown}");
        assert_eq!(shown.matches('[').count(), 3, "one origin per key, including both cards: {shown}");
        // the fingerprint given to a fixed key is the one a master holding exactly that key would have
        for k in v.keys.iter().filter(|k| k.serial > 0) {
            let pk = bitcoin::PublicKey::from_str(&k.pubkey).unwrap();
            let want = format!("[{}]{}", hex::encode(&pk.pubkey_hash()[..4]), k.pubkey);
            assert!(shown.contains(&want), "{} should appear as {want} in {shown}", k.name);
        }
        let back = wallet::ext_parse(&shown).unwrap().unwrap();
        assert_eq!(back.canonical, wallet::ext_parse(&stored).unwrap().unwrap().canonical, "read back, it is the same vault, not a new one");
        let same = ext_vault("shown".into(), &back, &[]);
        for i in [0u32, 1, 2, wallet::CHANGE, wallet::CHANGE | 1] {
            assert_eq!(wallet::address_at(&same, i).unwrap(), wallet::address_at(&v, i).unwrap(), "address {i} must not move");
        }
    }
    /// Send shows what a spend would do before anything is built. If it worked that out separately from `build`,
    /// the two would drift and the screen would describe a different spend from the one signed — so they are the
    /// same function, and this holds them to it.
    #[test]
    fn what_send_shows_is_the_very_choice_that_gets_built() {
        let v = signers_vault("m".into(), 2, &keys([0, 1, 2]), "mainnet").unwrap();
        let coins: Vec<wallet::CoinAt> = [(9_430u64, 3u32), (2_000, 4), (50_000, 5)].iter().enumerate()
            .map(|(i, (value, index))| wallet::CoinAt { txid: format!("{:02x}", i + 0xa0).repeat(32), vout: 1, value: *value, height: 900_000, index: *index }).collect();
        let to = "bc1q08zdgswgey4kqeau8af0v7ak8e72aqdpnhhsc45uqdush8qs44zs4zwyh7";
        for (amount, all) in [(2_000u64, false), (30_000, false), (0, true)] {
            let c = wallet::select(&v, &coins, wallet::CHANGE | 2, to, amount, 2.0, all, None).unwrap();
            let b = wallet::build(&v, &coins, wallet::CHANGE | 2, to, amount, 2.0, all, None).unwrap();
            assert_eq!((c.chosen.len(), c.fee, c.change, c.vsize), (b.inputs, b.fee, b.change, b.vsize), "amount {amount}");
            assert_eq!(c.chosen, b.chosen, "the very same coins, in the same order");
            // what leaves is the payment and the fee; the change is still yours, so it is not part of it
            assert_eq!(c.leaving, c.send + c.fee, "amount {amount}");
            assert_eq!(c.spending, c.leaving + c.change, "every sat of the coins taken is accounted for");
            if !all { assert_eq!(c.send, amount); }
        }
    }
    /// A watched Muun vault answers with Muun's own addresses. This pins the wiring that a descriptor would
    /// normally carry: which scheme a position means, and which chain is which — Muun counts `m/1h/1h/0` as CHANGE
    /// and `m/1h/1h/1` as the addresses it hands out, the opposite way round from everyone else.
    #[test]
    fn a_watched_muun_vault_derives_the_addresses_muun_itself_derives() {
        let mut v = signers_vault("m".into(), 2, &keys([0, 1, 2]), "mainnet").unwrap();
        v.ext = None;
        v.keys.clear();
        v.network = "regtest".into();
        v.muun = Some(wallet::Muun {
            user: "tpubDBf5wCeqg3KrLJiXaveDzD5JtFJ1ss9NVvFMx4RYS73SjwPEEawcAQ7V1B5DGM4gunWDeYNrnkc49sUaf7mS1wUKiJJQD6WEctExUQoLvrg".into(),
            cosign: "tpubDB22PFkUaHoB7sgxh7exCivV5rAevVSzbB8WkFCCdbHq39r8xnYexiot4NGbi8PM6E1ySVeaHsoDeMYb6EMndpFrzVmuX8iQNExzwNpU61B".into(),
            birthday: 0, fp_user: String::new(), fp_cosign: String::new() });
        // scheme 2 of [v2, v3, v4, v5] is v4; position 2 on the chain Muun hands out
        let v4 = (2u32 << wallet::SCHEME_SHIFT) | 2;
        assert_eq!(wallet::address_at(&v, v4).unwrap(), "bcrt1qrs3vk4dzv70syck2qdz3g06tgckq4pftenuk5p77st9glnskpvtqe2tvvk");
        let v5 = (3u32 << wallet::SCHEME_SHIFT) | 17;
        assert_eq!(wallet::address_at(&v, v5).unwrap(), "bcrt1pvqngr85tm8hmsv2hjyrejlpsy7u65f7vke8mmrxnyuj3aj3xsapqvh8yrf");
        // the change flag reaches Muun's OTHER chain, so change is watched and not read as a payment away
        let chg = wallet::address_at(&v, v4 | wallet::CHANGE).unwrap();
        assert_ne!(chg, wallet::address_at(&v, v4).unwrap());
        let (user, cosign) = (v.muun.clone().unwrap().user, v.muun.clone().unwrap().cosign);
        use std::str::FromStr;
        assert_eq!(chg, muun::address_at(&bitcoin::bip32::Xpub::from_str(&user).unwrap(), &bitcoin::bip32::Xpub::from_str(&cosign).unwrap(),
                   muun::Scheme::V4, 0, 2, bitcoin::Network::Regtest).unwrap().to_string(), "our change flag is Muun's chain 0");
        // and it cannot be spent from here, however it is asked — refused by the arithmetic itself, not only by a
        // guard on a command, so no new command can forget to ask
        assert!(wallet::descriptor_at(&v, 0).unwrap_err().contains("watched"));
        let coin = wallet::CoinAt { txid: "aa".repeat(32), vout: 0, value: 100_000, height: 900_000, index: v4 };
        assert!(wallet::select(&v, &[coin], v4 | wallet::CHANGE, "bc1q08zdgswgey4kqeau8af0v7ak8e72aqdpnhhsc45uqdush8qs44zs4zwyh7", 1_000, 2.0, false, None).is_err(),
                "a watched wallet cannot build a spend");
        // but it MUST still be readable: the whole point is watching it. Every scheme's scripts are recognised as
        // ours, on both chains — this is what a guard on the wrong function broke once (2026-09-24, on the bench).
        let table = wallet::ours_table(&v).unwrap();
        for scheme in 0..wallet::MUUN_SCHEMES.len() as u32 {
            for chain in [0, wallet::CHANGE] {
                let idx = (scheme << wallet::SCHEME_SHIFT) | chain;
                let spk = wallet::script_at(&v, idx).unwrap();
                assert_eq!(table(&spk), Some(idx), "scheme {scheme} chain {chain} must be recognised as ours");
            }
        }
    }
    /// A wallet watched from one exported key, against BIP 84's own published vectors (fetched from the BIP, not
    /// recalled): the same account key gives the receive and change addresses the standard states. A plain xpub is
    /// watched for every kind at once, so a key exported without its script type still finds its coins.
    #[test]
    fn a_wallet_watched_from_an_exported_key_gives_the_addresses_the_standard_states() {
        const ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
        let key = signers::standard_xpub(ZPUB).unwrap();
        let mut v = signers_vault("m".into(), 2, &keys([0, 1, 2]), "mainnet").unwrap();
        v.ext = None; v.keys.clear(); v.threshold = 1;
        v.watch = Some(wallet::Watch { key: key.clone(), kinds: vec!["wpkh".into()], said: "zpub".into() , sp: None });
        assert_eq!(wallet::address_at(&v, 0).unwrap(), "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu", "BIP 84 first receiving address");
        assert_eq!(wallet::address_at(&v, wallet::CHANGE).unwrap(), "bc1q8c6fshw2dlwun7ekn9qwf37cu2rn755upcp6el", "BIP 84 first change address");
        // a plain xpub says nothing about its script type, so every kind is watched and each gives its own address
        v.watch = Some(wallet::Watch { key, kinds: vec!["pkh".into(), "shwpkh".into(), "wpkh".into(), "tr".into()], said: String::new(), sp: None });
        assert_eq!(wallet::schemes(&v), 4);
        let at = |k: u32| wallet::address_at(&v, k << wallet::SCHEME_SHIFT).unwrap();
        assert!(at(0).starts_with('1'), "legacy: {}", at(0));
        assert!(at(1).starts_with('3'), "wrapped segwit: {}", at(1));
        assert_eq!(at(2), "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu", "the same key, read as BIP 84");
        assert!(at(3).starts_with("bc1p"), "taproot: {}", at(3));
        let table = wallet::ours_table(&v).unwrap();
        for k in 0..4u32 { let spk = wallet::script_at(&v, k << wallet::SCHEME_SHIFT).unwrap(); assert_eq!(table(&spk), Some(k << wallet::SCHEME_SHIFT), "kind {k} is recognised as ours"); }
        // and the scan must WALK every one of them. It did not: a wallet watched from a plain xpub was scanned for
        // the legacy kind alone, so one holding 153,181 sats read as empty (2026-09-25).
        assert_eq!(wallet::scan_bases(&v), vec![0, 1 << wallet::SCHEME_SHIFT, 2 << wallet::SCHEME_SHIFT, 3 << wallet::SCHEME_SHIFT]);
        v.watch = None;
        assert_eq!(wallet::scan_bases(&v), vec![0], "an ordinary vault is the single walk it always was");
    }
    #[test]
    fn it_refuses_what_it_should() {
        let k = keys([0, 1, 2]);
        assert!(signers_vault("m".into(), 2, &k, "signet").unwrap_err().contains("is for mainnet"), "a mainnet key in a test-network vault");
        let cards_only: Vec<SignerIn> = k.into_iter().filter(|x| x.card.is_some()).collect();
        assert!(signers_vault("m".into(), 2, &cards_only, "mainnet").unwrap_err().contains("every key here is a card"));
        let mut twice = keys([0, 1, 2]); twice[2].card = twice[1].card.clone();
        assert!(signers_vault("m".into(), 2, &twice, "mainnet").is_err(), "the same key twice");
    }
}


#[cfg(test)]
mod perf_probe {
    use super::*;
    /// The public "abandon … about" test wallet (BIP 84), which has real history on mainnet: its descriptor was derived
    /// with embit from the mnemonic, not recalled.
    const ABANDON: &str = "wpkh([73c5da0a/84h/0h/0h]xpub6CatWdiZiodmUeTDp8LT5or8nmbKNcuyvz7WyksVFkKB4RHwCD3XyuvPEbvqAQY3rAPshWcMLoP2fMFMKHPJ4ZeZXYVUhLv1VMrjPC7PW6V/<0;1>/*)";
    /// The scan as it was: one history request, and one unspent request per used address, address by address.
    fn scan_one_by_one(v: &Vault, servers: &chain::Servers, gap: u32) -> wallet::Scanned {
        let mut coins = Vec::new(); let mut history = Vec::new();
        let mut chain_ = |base: u32| {
            let (mut last, mut next, mut i) = (None::<u32>, None::<u32>, 0u32);
            loop {
                let spk = wallet::script_of(&wallet::descriptor_at(v, base | i).unwrap()).unwrap();
                let h = chain::history(servers, &spk).unwrap();
                if !h.is_empty() { last = Some(i); for it in h { history.push((it.txid, it.height, base | i)); } for c in chain::coins(servers, &spk).unwrap() { coins.push(wallet::CoinAt { txid: c.txid, vout: c.vout, value: c.value, height: c.height, index: base | i }); } }
                else if next.is_none() { next = Some(i); }
                if i >= last.map(|u| u + gap).unwrap_or(gap - 1) { break; }
                i += 1;
            }
            (next.unwrap_or(i + 1), i)
        };
        let (next, scan_max) = chain_(0); let (next_change, scan_max_change) = chain_(wallet::CHANGE);
        wallet::Scanned { coins, history, next, scan_max, next_change, scan_max_change }
    }
    #[test] #[ignore]
    fn the_batched_scan_finds_exactly_what_the_one_by_one_scan_found_on_a_real_wallet() {
        let info = wallet::ext_parse(ABANDON).unwrap().unwrap();
        let v = ext_vault("abandon".into(), &info, &[]);
        let servers = chain::defaults(bitcoin::Network::Bitcoin);
        let t = std::time::Instant::now(); let old = scan_one_by_one(&v, &servers, 20); let t_old = t.elapsed();
        let t = std::time::Instant::now(); let new = wallet::scan(&v, &servers, 20).unwrap(); let t_new = t.elapsed();
        let t = std::time::Instant::now(); let again = wallet::scan(&v, &servers, 20).unwrap(); let t_again = t.elapsed();
        let key = |s: &wallet::Scanned| { let mut c: Vec<_> = s.coins.iter().map(|c| (c.txid.clone(), c.vout, c.value, c.index)).collect(); c.sort(); (s.history.clone(), c, s.next, s.scan_max, s.next_change, s.scan_max_change) };
        assert_eq!(key(&old), key(&new), "the same addresses, history, coins and next positions");
        assert_eq!(key(&new), key(&again));
        let hist: Vec<(String, i32)> = { let mut h: Vec<(String, i32)> = new.history.iter().map(|(t, h, _)| (t.clone(), *h)).collect(); h.sort_by_key(|x| if x.1 <= 0 { i32::MAX } else { x.1 }); h.dedup_by(|a, b| a.0 == b.0); h };
        // the chain cache, under a throwaway key in a throwaway folder
        let dir = std::env::temp_dir().join(format!("a2k-perf-{}", std::process::id())); let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::set_var("A2K_DATA_DIR", &dir); std::env::set_var("A2K_STORE_KEY", "11".repeat(32)); }
        let t = std::time::Instant::now(); let a = activity::build(&v, &servers, &hist, "", "").unwrap(); let t_act = t.elapsed();
        let t = std::time::Instant::now(); let b = activity::build(&v, &servers, &hist, "", "").unwrap(); let t_warm = t.elapsed();
        assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap(), "the cache answers exactly what the network did");
        // with money: hourly prices for every transaction, and today's
        let t = std::time::Instant::now(); let f1 = activity::build(&v, &servers, &hist, "AUD", activity::PRICES).unwrap(); let t_f1 = t.elapsed();
        // the background fill works at the service's pace; wait for it, then open again
        let t = std::time::Instant::now(); let mut filled = 0;
        while t.elapsed() < std::time::Duration::from_secs(240) { std::thread::sleep(std::time::Duration::from_secs(5)); let n = activity::build(&v, &servers, &hist, "AUD", activity::PRICES).unwrap(); filled = n.rows.iter().filter(|r| r.quote.is_some()).count(); if n.note.as_deref().map_or(true, |x| !x.contains("background")) { break; } }
        eprintln!("PERF background fill done in {:?} ({filled} priced)", t.elapsed());
        let t = std::time::Instant::now(); let f2 = activity::build(&v, &servers, &hist, "AUD", activity::PRICES).unwrap(); let t_f2 = t.elapsed();
        let priced = |a: &activity::Activity| a.rows.iter().filter(|r| r.quote.is_some()).count();
        eprintln!("PERF with AUD: cold {t_f1:?} ({} of {} priced, note {:?}) · again {t_f2:?} ({} priced, note {:?})", priced(&f1), f1.rows.len(), f1.note, priced(&f2), f2.note);
        eprintln!("PERF activity cold {t_act:?} · warm (from the chain cache) {t_warm:?} · cache file {} bytes", std::fs::metadata(dir.join("chain.db")).map(|m| m.len()).unwrap_or(0));
        eprintln!("PERF {} history items, {} coins, recv next {} / change next {} · one-by-one {t_old:?} · batched {t_new:?} · again {t_again:?} · activity of {} txs {t_act:?}",
            new.history.len(), new.coins.len(), new.next, new.next_change, a.rows.len());
    }
}

#[cfg(test)]
mod shares_tests {
    use super::*;
    /// A vault's recovery line → shares → any two of them through Restore's own parser → the same vault: its kind,
    /// its keys, its first address. For a vault of extended keys, and for a card vault, whose line carries cc=.
    #[test]
    fn a_split_recovery_line_restores_the_same_vault_from_any_two_shares() {
        let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/ext-descriptors.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let info = wallet::ext_parse(f["sortedmulti"]["descriptor"].as_str().unwrap()).unwrap().unwrap();
        let mut ext = ext_vault("x".into(), &info, &[]); ext.address = wallet::address_at(&ext, 0).unwrap();
        let cards = ["03375055e53d2e4acd7245ef554e054fffe4bae7385adbb019afdd924337b2e6f2", "032c2bc9f764a1265f0fd69c0bcb90b4429007f975858fc8b4df65cd0211ffb8fe", "038410f240613b33fe73d968f331ca82eb1fbd018c6189f89f8c5f9b9fb26f6a47"];
        let d = wallet::descriptor_for(2, &cards.iter().map(|c| c.to_string()).collect::<Vec<_>>()).unwrap();
        let card = Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name: "c".into(), network: "mainnet".into(), threshold: 2, keys: cards.iter().map(|k| wallet::KeyRef { name: String::new(), serial: 0, pubkey: k.to_string(), device: None }).collect(),
            descriptor: d, address: String::new(), created: 0, chain_code: Some("ab".repeat(32)), next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None };
        let dir = std::env::temp_dir().join(format!("a2k-shares-{}", std::process::id())); let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::set_var("A2K_DATA_DIR", &dir); }
        let mut s = wallet::Store::default(); s.settings.network = "mainnet".into(); wallet::save(&s).unwrap();
        for v in [&ext, &card] {
            let line = wallet::recovery_line(v);
            let sh = sskrdesc::split(&line, 2, 3).unwrap();
            let p = descriptor_parse(format!("{}\n{}", sh[2], sh[0])).unwrap();
            assert_eq!(p.address, wallet::address_at(v, 0).unwrap(), "{}", v.name);
            assert_eq!(p.threshold, 2);
            assert!(descriptor_parse(sh[1].clone()).err().unwrap().contains("1 of 2 shares"));
            // the sheet builds, its code dense but within what a sturdy QR holds
            let sheet = export::Sheet { title: "t".into(), facts: vec![], rows: vec![], codes: vec![sh[0].to_uppercase()], sturdy: true, code_hint: String::new(), text_heading: String::new(), text: sh[0].to_uppercase(), note: String::new() };
            assert!(export::pdf(&sheet).is_ok(), "a share's sheet with its QR");
        }
    }
}

#[cfg(test)]
mod record_sheet_tests {
    use super::*;
    #[test]
    fn a_record_sheet_with_a_chart_is_a_pdf_that_carries_its_figures() {
        use export::Block;
        let blocks = vec![Block::Facts(vec![("Cost basis".into(), "$10.00".into()), ("Worth now".into(), "$12.00".into())]),
            Block::Chart { title: "Worth and cost basis, in AUD".into(), series: vec![("Worth".into(), export::VALUE_RGB, vec![(0.0, 10.0), (86400.0, 11.0), (172800.0, 12.0)], false), ("Cost basis".into(), export::COST_RGB, vec![(0.0, 10.0), (172800.0, 10.0)], true)],
                lo: 0.0, hi: 13.0, lo_label: "$0".into(), hi_label: "$13".into(), from_label: "1 Jan".into(), to_label: "3 Jan".into() },
            Block::Heading("Your note".into()), Block::Para("change from the car".into())];
        let pdf = export::doc("Coin 758adfd2…:0", "demo vault · mainnet", &blocks).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(pdf.starts_with(b"%PDF-1.4") && text.contains("%%EOF"));
        // fact labels print in capitals
        for want in ["(COST BASIS)", "($10.00)", "(WORTH NOW)", "($12.00)", "(Worth)", "($13)", "(change from the car)", "RG"] { assert!(text.contains(want), "{want}"); }
        // the worth line is drawn as a path: a move and at least two lines
        assert!(text.contains(" m ") && text.matches(" l ").count() >= 3);
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    /// A payment from one of this person's vaults to another is recognised from either end: the output is marked as
    /// the other vault's (with its address position), and the transaction names that vault as its other end.
    #[test]
    fn a_payment_into_another_of_this_persons_vaults_is_marked_as_a_transfer() {
        let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/ext-descriptors.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let mk = |k: &str, n: &str| { let i = wallet::ext_parse(f[k]["descriptor"].as_str().unwrap()).unwrap().unwrap(); ext_vault(n.into(), &i, &[]) };
        let (a, b) = (mk("sortedmulti", "spending vault"), mk("multi", "savings vault"));
        let mut s = wallet::Store::default(); s.vaults = vec![a.clone(), b.clone()];
        let to_b = f["multi"]["recv"][0].as_str().unwrap();
        let mut d: activity::Detail = serde_json::from_value(serde_json::json!({ "txid": "ab".repeat(32), "wtxid": "ab".repeat(32), "version": 2, "locktime": 0, "size": 1, "vsize": 1, "weight": 4, "rbf": false,
            "net": -30000, "fee": 200, "fee_rate": 1.0, "height": 1, "tip": 1, "block": null, "time": null, "proof": "unconfirmed", "position": null, "hex": "",
            "inputs": [{ "outpoint": "cd".repeat(32) + ":0", "address": f["sortedmulti"]["recv"][0], "sats": 30200, "ours": 0, "sequence": 0, "witness": 4, "signers": [] }],
            "outputs": [{ "n": 0, "address": to_b, "sats": 30000, "kind": "P2WSH", "ours": null }, { "n": 1, "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", "sats": 1, "kind": "P2WPKH", "ours": null }] })).unwrap();
        mark_peers(&s, &a, &mut d);
        assert_eq!(d.outputs[0].peer, Some(("savings vault".to_string(), 0)), "the other vault's address, at its position");
        assert_eq!(d.outputs[1].peer, None, "a stranger's address is nobody's vault");
        assert_eq!(d.peers, vec!["savings vault".to_string()]);
        // a vault on another network is never a transfer partner, even with the same keys
        let mut c = b.clone(); c.name = "signet twin".into(); c.network = "signet".into(); s.vaults.push(c);
        let mut d2 = d; d2.peers.clear(); for o in d2.outputs.iter_mut() { o.peer = None; }
        mark_peers(&s, &a, &mut d2);
        assert_eq!(d2.peers, vec!["savings vault".to_string()]);
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    /// The blocks the window sends, as JSON, become a PDF: facts, a heading, a paragraph, a chart.
    #[test]
    fn a_report_laid_out_by_the_window_prints() {
        let blocks: Vec<BlockIn> = serde_json::from_value(serde_json::json!([
            { "kind": "facts", "rows": [["Holding", "9,430 sats in 1 coin"], ["Worth now", "$10.77"]] },
            { "kind": "chart", "chart": { "title": "Balance, in sats", "lo": 0.0, "hi": 21000.0, "lo_label": "0 sats", "hi_label": "21,000 sats", "from_label": "17/09/2026", "to_label": "22/09/2026",
                "series": [{ "name": "Balance", "color": "value", "step": true, "pts": [[1.0, 0.0], [2.0, 20000.0], [3.0, 9430.0]] }] } },
            { "kind": "heading", "text": "Transactions (4)" },
            { "kind": "para", "text": "The recovery line is not in this report." }])).unwrap();
        let out: Vec<export::Block> = blocks.into_iter().map(|b| match b {
            BlockIn::Facts { rows } => export::Block::Facts(rows), BlockIn::Heading { text } => export::Block::Heading(text), BlockIn::Para { text } => export::Block::Para(text),
            BlockIn::Chart { chart: c } => export::Block::Chart { title: c.title, series: c.series.into_iter().map(|s| (s.name, export::VALUE_RGB, s.pts, s.step)).collect(), lo: c.lo, hi: c.hi, lo_label: c.lo_label, hi_label: c.hi_label, from_label: c.from_label, to_label: c.to_label } }).collect();
        let pdf = export::doc("demo vault", "Vault report", &out).unwrap();
        if let Ok(o) = std::env::var("A2K_REPORT_OUT") { std::fs::write(o, &pdf).unwrap(); }   // to look at it
        let text = String::from_utf8_lossy(&pdf);
        for want in ["(HOLDING)", "(9,430 sats in 1 coin)", "(BALANCE, IN SATS)", "(TRANSACTIONS \\(4\\))", "(The recovery line is not in this report.)"] { assert!(text.contains(want), "{want}"); }
    }
}

#[cfg(test)]
mod metal_tests {
    use super::*;

    #[test]
    fn plate_text_round_trips_through_rewrap() {
        // base32 of the bytes 0x00..0x0f, no padding, as plate.ShareText writes it
        let bytes: Vec<u8> = (0u8..16).collect();
        let text = "AAAQEAYEAUDAOCAJBIFQYDIOB4";
        assert_eq!(base32_decode(text).unwrap(), bytes);
        assert_eq!(base32_decode("aaaq"), None, "lowercase is normalised by the command, not here");
        let ur = ur::ur::encode(&bytes, &ur::Type::Custom("envelope"));
        let (_, back) = ur::ur::decode(&ur).unwrap();
        assert_eq!(back, bytes);
    }
}
