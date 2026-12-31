//! Vaults: fixed-key descriptors over card keys, the store, building and finalising spends.
use std::collections::HashMap;
use bitcoin::hashes::Hash;
use bitcoin::psbt::Psbt;
use bitcoin::secp256k1::{ecdsa, PublicKey, Secp256k1};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::{absolute, transaction, Address, Amount, Network, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};
use miniscript::descriptor::Descriptor;
use miniscript::psbt::PsbtExt;
use miniscript::{DescriptorPublicKey, ForEachKey};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

use crate::chain::{self, Servers};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyRef { pub name: String, pub serial: u32, pub pubkey: String,
    /// which signing device holds it, from the app's catalogue ("yubikey", "seedsigner", "coldcard-mk4", …)
    #[serde(default)] pub device: Option<String> }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Vault {
    pub name: String,
    pub network: String,       // "mainnet" | "signet"
    pub threshold: usize,
    pub keys: Vec<KeyRef>,
    pub descriptor: String,
    pub address: String,
    pub created: u64,
    #[serde(default)] pub chain_code: Option<String>,   // hex; present = rotating addresses (hd.rs)
    #[serde(default)] pub next: u32,                     // first unused index, from the last scan
    #[serde(default)] pub scan_max: u32,                 // highest index the last scan looked at
    #[serde(default)] pub next_change: u32,              // first unused change position (change chain = CHANGE | pos)
    #[serde(default)] pub scan_max_change: u32,
    /// BIP 329 style labels: "addr:<address>", "tx:<txid>", "out:<txid:vout>"
    #[serde(default)] pub labels: std::collections::HashMap<String, String>,
    /// when each label last changed (unix seconds), including deletions, so two computers merge newest-wins (labels.rs)
    #[serde(default)] pub label_meta: std::collections::HashMap<String, u64>,
    /// Long text per record key, and the attachment list of each record kept as the opaque JSON it arrived as:
    /// both ride in the same synced record as the label (labels.rs), so a build that does not draw them must not drop them.
    #[serde(default)] pub notes: std::collections::HashMap<String, String>,
    #[serde(default)] pub files: std::collections::HashMap<String, Vec<serde_json::Value>>,
    /// the rest of each synced record, kept whole: `ctx` (where / on what / with which keys) and anything a newer build adds
    #[serde(default)] pub more: std::collections::HashMap<String, serde_json::Map<String, serde_json::Value>>,
    /// last time the labels were confirmed in step with the label host; 0 = never
    #[serde(default)] pub labels_synced: u64,
    #[serde(default)] pub seal: Seal,
    /// A wallet watched from one extended key — an ordinary xpub export, with no way to spend.
    #[serde(default)] pub watch: Option<Watch>,
    /// A **watched** Spark wallet (Wallet of Satoshi's self-custody mode, and anything else on Spark). It holds no
    /// coins on the chain, so this vault has no addresses and nothing our own node can check: its figures are
    /// Spark's word, and the screens say so.
    #[serde(default)] pub spark: Option<Spark>,
    /// A **watched** Muun wallet: the two keys out of its Emergency Kit. Not a descriptor — a Muun wallet pays to
    /// four kinds of address from the same pair, so it is derived rather than written (see `muun.rs`).
    #[serde(default)] pub muun: Option<Muun>,
    /// A **watched** Liquid wallet (Aqua's spending accounts, Green single-sig): account key plus SLIP-77 blinding
    /// key, both derived from the words once; the outputs are unblinded here (see `liquid.rs`).
    #[serde(default)] pub liquid: Option<crate::liquid::Liquid>,
    /// a closed custodial wallet, imported from the statement its custodian gave (statement.rs): its rows are the facts
    #[serde(default)] pub statement: Option<crate::statement::Statement>,
    /// a Lightning node the person runs, read through a read-only credential kept sealed apart (node.rs)
    #[serde(default)] pub node: Option<crate::node::Node>,
    /// A vault whose keys are EXTENDED keys held by other signers (a SeedSigner, a Coldcard, Sparrow): the standard
    /// wallet descriptor exactly as it came, multipath `<0;1>/*` for receive and change. Present = every address comes
    /// from here by ordinary BIP32, and none of the card machinery (chain code, seal, card signing) applies.
    #[serde(default)] pub ext: Option<String>,
    /// this vault's own method, when it belongs to a different taxpayer from the app's (a company's, a client's)
    #[serde(default)] pub cost_method: Option<String>,
    /// the legal owner — a person, a company, a trust, an SMSF — by Entity id; None is unassigned, never hidden
    #[serde(default)] pub entity: Option<String>,
    /// an exchange account, read from the statements the exchange gives (exchange.rs); nothing here can be spent
    #[serde(default)] pub exchange: Option<crate::exchange::Exchange>,
    /// provenance (provenance.rs): the status a coin of this vault carries when nothing else classifies it —
    /// "kyc" | "known" | "private"; None = unclassified until the person says
    #[serde(default)] pub provenance_default: Option<String>,
    /// what Send, Combine and Split do when a build would mix statuses: "none" | "warn" | "refuse"; None = warn
    #[serde(default)] pub provenance_policy: Option<String>,
}

/// The recovery record split across the cards (seal.rs). Shares are made once so cards sealed on different days agree.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Seal {
    #[serde(default)] pub shares: Vec<String>,   // hex, share i belongs to keys[i] (x = i + 1)
    #[serde(default)] pub sealed: Vec<String>,   // public keys of the cards seen carrying their share
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub network: String,
    pub custom: bool,
    pub electrum: String,
    pub explorer: String,
    /// how many unused addresses past the last used one a scan looks at, per chain
    #[serde(default = "default_gap")] pub gap: u32,
    /// currency the Home screen values mainnet coins in: "auto", an ISO code, or empty for none
    #[serde(default = "default_fiat")] pub fiat: String,
    /// price service when the person runs their own servers; empty there = no fiat
    #[serde(default)] pub prices: String,
    /// the VSS host the vaults' labels are backed up to, encrypted; empty = off
    #[serde(default = "default_vss")] pub vss: String,
    /// the BlindBit oracle silent payment tweaks are read from (sp.rs); empty = silent payments off
    #[serde(default = "default_sp_oracle")] pub sp_oracle: String,
    /// keep where each transaction was made (system Location Services); off until the person turns it on
    #[serde(default)] pub location: bool,
    /// keep the place exactly rather than to about 110 m
    #[serde(default)] pub location_exact: bool,
    /// the one .pmtiles file the little maps are drawn from; empty = no maps
    #[serde(default = "default_tiles")] pub tiles: String,
    /// the place-search host (Photon); empty = the place is plain text
    #[serde(default = "default_geocode")] pub geocode: String,
    /// work offline: no request leaves the app until this is turned off again
    #[serde(default)] pub offline: bool,
    /// keep the public-records snapshot (records.rs) from bitcoin.mineracks.com/records/ — one request a day that names
    /// no address; coins are matched on this device. Off = never fetched, nothing matched.
    #[serde(default = "default_public_records")] pub public_records: bool,
    /// how often a vault should be proved recoverable from its cards, in days; 0 = never ask
    #[serde(default = "default_drill")] pub drill_days: u32,
    /// how a disposal's cost is found: "utxo" (the coins actually spent, as the chain records them), "fifo", "average"
    #[serde(default = "default_method")] pub cost_method: String,
}
/// A store made from nothing — a new profile's, a test's — starts on the same defaults a file with the fields left
/// out would read: the device's currency, the app's hosts, a 20-address gap, drills every 90 days. The derived
/// Default gave empty strings and zeros instead, which read as "no currency, no maps, never drill" and were then
/// SAVED that way (default_on_error_becomes_saved_empty_state).
impl Default for Settings {
    fn default() -> Self { serde_json::from_str(r#"{"network":"","custom":false,"electrum":"","explorer":""}"#).expect("the empty settings parse") }
}
pub fn default_public_records() -> bool { true }
pub fn default_geocode() -> String { "https://geocode.mineracks.com".into() }
pub fn default_tiles() -> String { "https://tiles.mineracks.com/planet.pmtiles".into() }
pub fn default_vss() -> String { crate::labels::DEFAULT_VSS.into() }
pub fn default_sp_oracle() -> String { "https://sp.mineracks.com".into() }
pub fn default_fiat() -> String { "auto".into() }   // "auto" = from the device's region; "" = none; else an ISO code
pub fn default_gap() -> u32 { GAP }
/// 90 days. A key that has died, been wiped or had its PIN locked out fails SILENTLY: nothing tells you until the
/// day you need it. The interval is a guess at how long is tolerable to have been wrong for, not a wear estimate.
pub fn default_drill() -> u32 { 90 }
/// The coins a transaction actually spent: specific identification, with the chain as the record. Accepted in
/// Australia ("your selection of the identity", with records) and the US (specific identification); see
/// roadmap/anytwokeys/ACCOUNTING.md for the sources and for where it is NOT the rule (the UK pools).
pub fn default_method() -> String { "utxo".into() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedMessage { pub vault: String, pub address: String, pub message: String, pub index: u32 }

/// A saved destination. Addresses are per network; `used` counts payments made to it from this app.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact { pub name: String, pub address: String, pub network: String, #[serde(default)] pub added: u64, #[serde(default)] pub used: u32, #[serde(default)] pub last_used: u64 }

/// The address as the network spells it (bech32 lower-cased), or why it is not one for this network.
pub fn checked_address(address: &str, network: &str) -> Result<String, String> {
    let a = Address::from_str(address.trim()).map_err(|_| "that is not a Bitcoin address".to_string())?
        .require_network(network_of(network)).map_err(|_| format!("that address is not a {network} address"))?;
    Ok(a.to_string())
}

/// What the watcher last saw for a vault: txid → height, and the coins it held.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Seen { pub txs: std::collections::HashMap<String, i32>, pub coins: std::collections::HashMap<String, u64>, pub primed: bool }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Store {
    /// The file this store was read from. Never written down. A store is only ever saved back to the profile it
    /// came from: work that began in one profile and finishes after another was opened (a sync, a scan) must fail
    /// rather than write one profile's vaults over another's. `None`: a store that was built, not read.
    #[serde(skip)] pub from: Option<std::path::PathBuf>,
    /// The person’s answers about transfers; derived matches belong in the encrypted cache.
    #[serde(default)] pub transfer_answers: std::collections::BTreeMap<String, crate::transfers::Answer>,
    pub vaults: Vec<Vault>,
    pub settings: Settings,
    pub last_psbt: Option<String>,
    /// when `last_psbt` is a BIP 322 proof rather than a spend
    #[serde(default)] pub last_message: Option<StagedMessage>,
    #[serde(default)] pub seen: std::collections::HashMap<String, Seen>,
    /// the address book: places this person pays more than once
    #[serde(default)] pub contacts: Vec<Contact>,
    /// where keys are kept: one location may hold a key of several vaults, which is the point of naming it once
    #[serde(default)] pub places: Vec<Place>,
    /// key public key → the id of the place it is kept
    #[serde(default)] pub key_place: std::collections::HashMap<String, String>,
    /// the legal owners; a vault belongs to one
    #[serde(default)] pub entities: Vec<Entity>,
    /// an icon for an entity, a place or a key: keyed entity:<id> / place:<id> / key:<pubkey>; the value is glyph:<name> or img:<sha256 of an attachment>
    #[serde(default)] pub icons: std::collections::HashMap<String, String>,
    /// records that belong to no vault — a place's label, note and files; kept on this computer, not in a vault's backup
    #[serde(default)] pub records: Records,
    /// public key → YubiKey form factor, learnt when the card is plugged in, so a Nano is drawn as one
    #[serde(default)] pub forms: std::collections::HashMap<String, u8>,
    /// when this computer FIRST saw each key, by public key. A YubiKey carries no manufacture date, so this is the
    /// only age this app can honestly claim: how long it has known the key, which is a floor and never its real age.
    #[serde(default)] pub key_first: std::collections::HashMap<String, u64>,
    /// the firmware each key reported, by public key. Yubico does not allow firmware to be changed on a key that
    /// already exists, so a version once seen stays true — which is what makes it safe to answer for a key that is
    /// not plugged in, and it is the only way an off-site key can be checked against an advisory at all.
    #[serde(default)] pub key_fw: std::collections::HashMap<String, String>,
    /// keys set up here (PINs chosen, signing key made, first signature checked) that are not in a vault yet, by
    /// public key: the name given at setup, so making a vault with one is a single click and not a second ceremony
    #[serde(default)] pub key_ready: std::collections::HashMap<String, KeyReady>,
    /// serials of new keys the person asked not to be offered setup for again
    #[serde(default)] pub key_skip: Vec<u32>,
    /// serials whose two PINs were set here but whose setup was not finished. Such a key still LOOKS untouched to
    /// anything that reads it without a PIN, and offering it the factory PINs again would spend a try for nothing.
    #[serde(default)] pub key_begun: Vec<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyReady { pub name: String, pub serial: u32, pub at: u64, #[serde(default)] pub offkey: bool }

pub fn network_of(s: &str) -> Network {
    match s {
        "mainnet" => Network::Bitcoin,
        // the vault kinds read from other wallets carry their own vectors on regtest; a store never holds one
        "regtest" => Network::Regtest,
        _ => Network::Signet,
    }
}

pub fn store_path() -> std::path::PathBuf { crate::lockbox::dir().join("store.json") }

/// A store that is not there yet is an empty one. A store that is there and cannot be read is an ERROR, never an
/// empty one: the next save would write that emptiness over every vault, label and contact on this computer.
/// Once this computer seals what it keeps (lockbox.rs) the store is `store.enc`, and reading it needs the app unlocked.
pub fn load() -> Result<Store, String> {
    let p = store_path();
    let bytes = if crate::lockbox::sealed_mode() {
        let key = crate::lockbox::key()?;   // locked is locked, whatever is or is not on disk
        let enc = p.with_extension("enc");
        match std::fs::metadata(&enc) {
            // the file as it was last parsed is the file: opening and parsing a few megabytes for every command, forty
            // times over when the overview loads every vault at once, was most of what a sync cost
            Ok(m) => { if let Some(mut s) = parsed(&enc, &m, &key) { s.from = Some(p.clone()); return Ok(s); } }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("the app's own file could not be read ({}): {e}", enc.display())),
        }
        match std::fs::read(&enc) {
            Ok(blob) => {
                let plain = crate::lockbox::open_with(&key, "store", &blob).map_err(|e| format!("the app's own file was left alone ({}): {e}", enc.display()))?;
                let mut s: Store = parse_store(&plain).map_err(|e| format!("the app's own file is damaged and was left alone: {e}"))?;
                if s.settings.network.is_empty() { s.settings.network = "signet".into(); }
                if let Ok(m) = std::fs::metadata(&enc) { keep_parsed(&enc, &m, &key, &s); }
                s.from = Some(p.clone());
                return Ok(s);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("the app's own file could not be read ({}): {e}", enc.display())),
        }
    } else { None };
    // no sealed store: the readable one, if there is one — before the move to sealed files, or part-way through it.
    // Once that move is finished a readable store.json is never read again: anyone who can write a file could
    // otherwise hand this app a store of their own, with their own addresses in it.
    let finished = crate::lockbox::slots()?.map(|s| s.migrated).unwrap_or(false);
    let bytes = match bytes { Some(b) => Some(b), None if finished => None, None => match std::fs::read(&p) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("the app's own file could not be read ({}): {e}", p.display())),
    } };
    let mut s: Store = match bytes { None => Store::default(), Some(b) => parse_store(&b).map_err(|e| format!("the app's own file is damaged and was left alone: {e}"))? };
    if s.settings.network.is_empty() { s.settings.network = "signet".into(); }
    s.from = Some(p);
    Ok(s)
}
pub fn parse_store(bytes: &[u8]) -> Result<Store, String> { serde_json::from_slice(bytes).map_err(|e| e.to_string()) }

// The sealed store as last parsed, with the file's identity (path, size, modification time) it came from and a
// fingerprint of the key that opened it. A read with the same key finds the file unchanged and hands back a copy; any
// write — ours through `save`, or anyone else's — changes the identity and the next read parses afresh. A different
// key gets no copy: what it could not open, it is not handed. Never consulted while locked: `load` asks for the key first.
type Parsed = (std::path::PathBuf, u64, std::time::SystemTime, [u8; 32], Store);
static PARSED: std::sync::Mutex<Option<Parsed>> = std::sync::Mutex::new(None);
fn key_tag(key: &[u8; 32]) -> [u8; 32] { use bitcoin::hashes::{sha256, Hash, HashEngine}; let mut e = sha256::Hash::engine(); e.input(b"a2k parsed-store tag"); e.input(key); sha256::Hash::from_engine(e).to_byte_array() }
fn parsed(path: &std::path::Path, m: &std::fs::Metadata, key: &[u8; 32]) -> Option<Store> {
    let g = PARSED.lock().ok()?;
    let (p, len, mt, tag, s) = g.as_ref()?;
    if p == path && *len == m.len() && Some(*mt) == m.modified().ok() && *tag == key_tag(key) { Some(s.clone()) } else { None }
}
fn keep_parsed(path: &std::path::Path, m: &std::fs::Metadata, key: &[u8; 32], s: &Store) {
    if let (Ok(mt), Ok(mut g)) = (m.modified(), PARSED.lock()) { *g = Some((path.to_path_buf(), m.len(), mt, key_tag(key), s.clone())); }
}

static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Load, change, save, under one lock: for the short write after a long scan, so two threads that both
/// scanned cannot erase each other's marks. Never hold it across network calls.
pub fn update<F: FnOnce(&mut Store)>(f: F) -> Result<Store, String> {
    let _g = STORE_LOCK.lock().map_err(|_| "store lock poisoned".to_string())?;
    let mut s = load()?;
    let before = s.vaults.len();
    f(&mut s);
    if s.vaults.len() < before { keep_copy(Some("before-removal")); }   // whatever takes a vault away, the file as it was is kept
    save(&s)?;
    Ok(s)
}

// ---------------------------------------------------- earlier copies, kept here --
// The store is one file, and a wrong write to it loses everything in it. So before it is written, the file as it
// stands is copied into `backups/` beside it: once a day (the first write of the day keeps yesterday's last state),
// and again whenever a write is about to leave fewer vaults than before. The copies are the file itself, sealed
// under the same key, so they are no easier to read than the store. Old ones are thinned, never the newest.
fn store_file() -> std::path::PathBuf { let p = store_path(); if crate::lockbox::sealed_mode() { p.with_extension("enc") } else { p } }
fn backups_dir() -> std::path::PathBuf { store_path().parent().map(|d| d.join("backups")).unwrap_or_else(|| std::path::PathBuf::from("backups")) }
fn keep_copy(tag: Option<&str>) {
    let f = store_file(); if !f.exists() { return; }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d, ..) = crate::persona::ymd(t as u32);
    let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("json").to_string();
    let name = match tag { Some(tag) => format!("store-{y:04}-{m:02}-{d:02}-{tag}-{t}.{ext}"), None => format!("store-{y:04}-{m:02}-{d:02}.{ext}") };
    let dir = backups_dir(); let to = dir.join(name);
    if to.exists() || std::fs::create_dir_all(&dir).is_err() { return; }
    let _ = std::fs::copy(&f, &to);
    // thin: the newest 14 daily copies and the newest 10 taken before a removal
    let mut names: Vec<String> = std::fs::read_dir(&dir).map(|rd| rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.starts_with("store-")).collect()).unwrap_or_default();
    names.sort();
    let (tagged, daily): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| n.contains("-before-"));
    for (list, keep) in [(daily, 14usize), (tagged, 10usize)] { if list.len() > keep { for n in &list[..list.len() - keep] { let _ = std::fs::remove_file(dir.join(n)); } } }
}
fn vault_identity(v: &Vault) -> (String, String, u64) { (v.descriptor.clone(), v.ext.clone().unwrap_or_default(), v.created) }
fn read_copy(path: &std::path::Path) -> Result<Store, String> {
    let blob = std::fs::read(path).map_err(|e| format!("the copy could not be read: {e}"))?;
    if path.extension().and_then(|e| e.to_str()) == Some("enc") {
        let key = crate::lockbox::key()?;
        let plain = crate::lockbox::open_with(&key, "store", &blob).map_err(|e| format!("the copy could not be opened with this profile's key: {e}"))?;
        parse_store(&plain)
    } else { parse_store(&blob) }
}
#[derive(serde::Serialize, Clone, Debug, Default)]
pub struct BackupInfo { pub file: String, pub day: String, pub before_removal: bool, pub bytes: u64, pub vaults: Vec<String>, pub missing: Vec<String>, pub unreadable: Option<String> }
/// The copies kept here, newest first, each with the vaults it holds and which of them are not in the store now.
pub fn backups() -> Result<Vec<BackupInfo>, String> {
    let now: std::collections::BTreeSet<(String, String, u64)> = load()?.vaults.iter().map(vault_identity).collect();
    let dir = backups_dir();
    let mut names: Vec<String> = std::fs::read_dir(&dir).map(|rd| rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.starts_with("store-")).collect()).unwrap_or_default();
    names.sort(); names.reverse();
    Ok(names.into_iter().map(|file| {
        let path = dir.join(&file);
        let mut info = BackupInfo { day: file.get(6..16).unwrap_or("").to_string(), before_removal: file.contains("-before-"), bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0), file, ..Default::default() };
        match read_copy(&path) {
            Ok(s) => { info.vaults = s.vaults.iter().map(|v| v.name.clone()).collect(); info.missing = s.vaults.iter().filter(|v| !now.contains(&vault_identity(v))).map(|v| v.name.clone()).collect(); }
            Err(e) => info.unreadable = Some(e),
        }
        info
    }).collect())
}
/// Bring vaults back from a copy WITHOUT putting the copy over the store: the named vaults that are not here now are
/// added to what is here, and everything else stays exactly as it is. A name already used by a different vault gets
/// "(from backup)" after it.
pub fn bring_back(file: &str, names: &[String]) -> Result<Store, String> {
    if file.contains('/') || file.contains('\\') || !file.starts_with("store-") { return Err("that is not one of this profile's copies".into()); }
    let copy = read_copy(&backups_dir().join(file))?;
    update(|s| {
        let here: std::collections::BTreeSet<(String, String, u64)> = s.vaults.iter().map(vault_identity).collect();
        for v in copy.vaults.iter().filter(|v| names.contains(&v.name) && !here.contains(&vault_identity(v))) {
            let mut v = v.clone();
            if s.vaults.iter().any(|x| x.name == v.name) { v.name = format!("{} (from backup)", v.name); }
            s.vaults.push(v);
        }
    })
}

pub fn save(s: &Store) -> Result<(), String> {
    crate::sync::DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);   // something may have changed that other devices should hear of
    let p = store_path();
    if let Some(from) = &s.from { if *from != p { return Err("another profile was opened while this was being worked on; nothing was written, so that neither profile's vaults are put over the other's".into()); } }
    let text = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    keep_copy(None);
    if crate::lockbox::sealed_mode() {
        let finished = crate::lockbox::slots()?.map(|s| s.migrated).unwrap_or(false);
        if !finished && p.exists() { return Err("this computer is part-way through sealing its files; open the app again to finish before anything is saved".into()); }
        return crate::lockbox::write_sealed(&p.with_extension("enc"), "store", text.as_bytes());
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// The servers for a network: the user's own when they set some for the network Settings is
/// on, otherwise ours for that chain. An Electrum server serves one chain, so the custom pair
/// only applies to the network it was entered under.
pub fn servers_for(s: &Store, network: &str) -> Servers {
    if s.settings.custom && !s.settings.electrum.is_empty() && s.settings.network == network {
        Servers { electrum: s.settings.electrum.clone(), explorer: if s.settings.explorer.is_empty() { chain::defaults(network_of(network)).explorer } else { s.settings.explorer.clone() } }
    } else {
        chain::defaults(network_of(network))
    }
}

pub fn servers(s: &Store) -> Servers { servers_for(s, &s.settings.network) }

/// The descriptor for k of the given compressed pubkeys (hex). One key → wpkh; more → wsh(sortedmulti).
pub fn descriptor_for(threshold: usize, pubkeys: &[String]) -> Result<String, String> {
    if pubkeys.is_empty() { return Err("no keys".into()); }
    if threshold < 1 || threshold > pubkeys.len() { return Err("threshold out of range".into()); }
    for p in pubkeys { PublicKey::from_str(p).map_err(|_| format!("not a public key: {p}"))?; }
    let body = if pubkeys.len() == 1 { format!("wpkh({})", pubkeys[0]) } else { format!("wsh(sortedmulti({},{}))", threshold, pubkeys.join(",")) };
    let d = Descriptor::<DescriptorPublicKey>::from_str(&body).map_err(|e| format!("descriptor: {e}"))?;
    Ok(d.to_string())   // carries the checksum
}

pub fn parse(desc: &str) -> Result<Descriptor<DescriptorPublicKey>, String> {
    Descriptor::<DescriptorPublicKey>::from_str(desc.trim()).map_err(|e| format!("descriptor: {e}"))
}

pub fn address_of(desc: &str, network: Network) -> Result<Address, String> {
    let d = parse(desc)?;
    let d = d.at_derivation_index(0).map_err(|e| e.to_string())?;
    d.address(network).map_err(|e| e.to_string())
}

pub fn script_of(desc: &str) -> Result<ScriptBuf, String> {
    let d = parse(desc)?.at_derivation_index(0).map_err(|e| e.to_string())?;
    Ok(d.script_pubkey())
}

/// Keys named in a descriptor (compressed hex), and its threshold.
pub fn keys_of(desc: &str) -> Result<(usize, Vec<String>), String> {
    let s = desc.trim();
    let inner = s.split('#').next().unwrap_or(s);
    // multi() is NOT sortedmulti(): its key order is part of the script. Rebuilding one as sortedmulti would give
    // different addresses and watch the wrong ones, silently. Any Two Keys' own vaults are sortedmulti; a multi() over
    // extended keys goes the faithful way (ext_parse), and one over fixed keys is refused rather than changed.
    if inner.starts_with("wsh(multi(") {
        return Err("this descriptor is multi(), where the order of the keys is part of every address; this app only rebuilds sortedmulti() from fixed keys, and changing one into the other would watch the wrong addresses".into());
    }
    if let Some(rest) = inner.strip_prefix("wsh(sortedmulti(") {
        let rest = rest.trim_end_matches(')');
        let mut parts = rest.split(',');
        let k: usize = parts.next().unwrap_or("0").trim().parse().map_err(|_| "threshold".to_string())?;
        let keys: Vec<String> = parts.map(|p| p.trim().to_lowercase()).collect();
        return Ok((k, keys));
    }
    if let Some(rest) = inner.strip_prefix("wpkh(") {
        return Ok((1, vec![rest.trim_end_matches(')').trim().to_lowercase()]));
    }
    Err("only wpkh(key) and wsh(sortedmulti(k,keys…)) over fixed keys are supported".into())
}

pub const GAP: u32 = 20;
/// Change addresses live on their own chain: index = CHANGE | position. Receive addresses are plain positions.
pub const CHANGE: u32 = 0x8000_0000;
pub fn is_change(index: u32) -> bool { index & CHANGE != 0 }
pub fn position(index: u32) -> u32 { index & !CHANGE }

/// Does this vault give a FRESH address for every deposit? A card vault does when it has a chain code; an
/// extended-key vault always does, by BIP32. Ask this for "rotating" — and ask `cc_of` only when the chain code's
/// VALUE is needed for the card arithmetic. Using the one for the other made an extended-key vault scan a single
/// address, skip its change chain, hand out the same receive address every time, and not recognise its own change.
/// A wallet watched from ONE extended key, as most wallets offer to export it. An account xpub does not say which
/// kind of address it is for: `ypub`/`zpub` do (SLIP-132), a plain `xpub` does not, and wallets export a plain one
/// for all of them. Guessing would silently show a wrong balance, so a plain key is watched for EVERY standard
/// kind at once — the same way a Muun wallet's four are.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Watch {
    /// the account key, always written as a plain xpub/tpub — the kind lives beside it, not in version bytes
    pub key: String,
    /// "pkh" (BIP 44) · "shwpkh" (BIP 49) · "wpkh" (BIP 84) · "tr" (BIP 86)
    pub kinds: Vec<String>,
    /// what the key said about itself, if anything: "zpub", "ypub", or empty when it was a plain xpub
    #[serde(default)] pub said: String,
    /// silent payments (BIP 352) this wallet also receives, once its words have been shown once (sp.rs)
    #[serde(default)] pub sp: Option<SilentPay>,
}

/// The public half of a wallet's silent payment keys, and what the scan has found so far. The scan PRIVATE key is
/// not here: it lives in its own sealed file (sp.rs), because this whole store is handed to the window.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SilentPay {
    /// B_spend and B_scan, compressed hex: together they are the `sp1…` address
    pub spend: String,
    pub scan_pub: String,
    /// the block the scan starts from (the wallet's birthday) and the last block it has read
    pub from: u32,
    pub scanned: u32,
    #[serde(default)] pub found: Vec<crate::sp::Found>,
}

/// A place a key is kept. The name is the person's ("the safe", "Mum's"); the address and position are optional, for
/// the map. Notes about it live here too, since the place is one thing however many keys it holds.
/// The record card's three maps, for things that belong to the app rather than to one vault.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Records {
    #[serde(default)] pub labels: std::collections::HashMap<String, String>,
    #[serde(default)] pub label_meta: std::collections::HashMap<String, u64>,
    #[serde(default)] pub notes: std::collections::HashMap<String, String>,
    #[serde(default)] pub files: std::collections::HashMap<String, Vec<serde_json::Value>>,
}

/// A legal owner of vaults: what each tax return is about.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Entity {
    pub id: String,
    pub name: String,
    /// person | company | trust | smsf | other
    #[serde(default)] pub kind: String,
    #[serde(default)] pub note: String,
    #[serde(default)] pub added: u64,
    /// a person's date of birth, YYYY-MM-DD (empty if not given): age matters when they are a fund's member or a trust's beneficiary
    #[serde(default)] pub born: String,
    /// a super fund's members: a fund's capital gain is exempt in the proportion its assets support retirement-phase
    /// pensions, so the report needs who is in which phase and how much of the fund is theirs
    #[serde(default)] pub members: Vec<Member>,
}

/// One member of a self-managed super fund, or one beneficiary of a trust.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Member {
    pub name: String,
    /// the entity this is, when they are in the entities list (its id); their name and date of birth then come from it
    #[serde(default)] pub entity: String,
    /// date of birth, YYYY-MM-DD (empty if not given) — age decides what phase a fund member CAN be in, and whether a
    /// trust beneficiary is a minor
    #[serde(default)] pub born: String,
    /// a fund member: accumulation | ttr (transition-to-retirement, not retirement phase) | retirement
    #[serde(default)] pub phase: String,
    /// a trust beneficiary: person | company | trust | smsf — what they are decides the discount they get
    #[serde(default)] pub kind: String,
    /// a member's share of the fund's balance, or a beneficiary's share of the net capital gain, per cent (0 if not given)
    #[serde(default)] pub share: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Place {
    pub id: String,
    pub name: String,
    #[serde(default)] pub note: String,
    #[serde(default)] pub place: String,
    #[serde(default)] pub lat: Option<f64>,
    #[serde(default)] pub lon: Option<f64>,
    #[serde(default)] pub added: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Spark {
    /// the wallet's own `spark1…` address, as its owner reads it in their app
    pub address: String,
    /// the identity public key inside it, hex — what an operator answers questions about
    pub identity: String,
    #[serde(default)] pub reader_pubkey: String,
    #[serde(default)] pub reader_card: String,
    #[serde(default)] pub authenticated: bool,
    /// what the Lightning service provider held about a transfer — the invoice's description — by transfer id,
    /// read with the owner's words and kept here so the words are not needed again for these rows
    #[serde(default)] pub memos: std::collections::BTreeMap<String, String>,
    /// the serial of a card whose signing slot holds the wallet's OWN key (written from its words): it opens both
    /// Spark and the Lightning service provider, so descriptions arrive with every sync; it can also sign for the
    /// wallet, which the person accepted when writing it
    #[serde(default)] pub owner_card: String,
    /// Which slot on that card holds it: the signature slot, or the authentication slot when the card's signature slot
    /// was already taken (by this wallet's reader key, say). Absent in stores written before 8 Nov 2026: signature.
    #[serde(default)] pub owner_slot: Option<crate::cards::Slot>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Muun {
    /// the owner's account key at m/1h/1h, and Muun's, as xpubs — never the private halves
    pub user: String,
    pub cosign: String,
    /// Muun's own birthday for the wallet: which block to look from
    #[serde(default)] pub birthday: u16,
    /// the master fingerprints the kit's own descriptors name — what says the recovery code was the right one
    #[serde(default)] pub fp_user: String,
    #[serde(default)] pub fp_cosign: String,
}

/// A Muun wallet has no single script per position: it pays to v2, v3, v4 and v5 addresses from the same keys, on
/// two chains. One `index` names all three — the scheme in bits 28-30, our change flag in bit 31, the position
/// below — so every screen that already speaks in indexes (coins, history, labels) keeps working untouched.
pub const SCHEME_SHIFT: u32 = 28;
pub const SCHEME_MASK: u32 = 0x7000_0000;
pub const POS_MASK: u32 = 0x0FFF_FFFF;
/// scheme 7 is no kind and no Muun scheme: a watched wallet's silent payment outputs, numbered as found
pub const SP_SCHEME: u32 = 7 << SCHEME_SHIFT;
/// What Muun's own recovery tool sweeps. v1 exists in their code but no tree generates it, so a v1 address would be
/// unswept by Muun itself; it is left out here for the same reason, and said out loud rather than silently.
pub const MUUN_SCHEMES: [crate::muun::Scheme; 4] = [crate::muun::Scheme::V2, crate::muun::Scheme::V3, crate::muun::Scheme::V4, crate::muun::Scheme::V5];

/// Where each walk of the chain starts: one per kind of address this vault uses. Getting this wrong is silent — the
/// kinds that are not walked simply never appear — which is exactly what happened to a wallet watched from a plain
/// xpub (2026-09-25): only the legacy kind was scanned, and a wallet holding 153,181 sats read as empty.
pub fn scan_bases(v: &Vault) -> Vec<u32> { (0..schemes(v) as u32).map(|s| s << SCHEME_SHIFT).collect() }

/// How many kinds of address one position carries. One for an ordinary wallet; a Muun wallet has four schemes, and
/// a wallet watched from a plain xpub has as many as the key could mean.
pub fn schemes(v: &Vault) -> usize {
    if v.muun.is_some() { MUUN_SCHEMES.len() } else { v.watch.as_ref().map(|w| w.kinds.len().max(1)).unwrap_or(1) }
}

/// A silent payment output this wallet was found to own: pay-to-taproot of the key the sender derived for it.
fn sp_script(w: &Watch, index: u32) -> Result<ScriptBuf, String> {
    let f = w.sp.as_ref().and_then(|sp| sp.found.get((index & POS_MASK) as usize)).ok_or("no such silent payment output")?;
    let key = bitcoin::XOnlyPublicKey::from_slice(&hex::decode(&f.key).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(ScriptBuf::new_p2tr_tweaked(bitcoin::key::TweakedPublicKey::dangerous_assume_tweaked(key)))
}

/// The address a watched extended key gives at one kind and position.
fn watch_script(w: &Watch, index: u32, network: &str) -> Result<ScriptBuf, String> {
    use std::str::FromStr;
    let xpub = bitcoin::bip32::Xpub::from_str(&w.key).map_err(|e| format!("this vault's key is damaged: {e}"))?;
    let kind = w.kinds.get(((index & SCHEME_MASK) >> SCHEME_SHIFT) as usize).map(|s| s.as_str()).unwrap_or("wpkh");
    let chain = if index & CHANGE != 0 { 1 } else { 0 };
    let secp = bitcoin::secp256k1::Secp256k1::new();
    let path = [bitcoin::bip32::ChildNumber::from_normal_idx(chain).map_err(|e| e.to_string())?,
                bitcoin::bip32::ChildNumber::from_normal_idx(index & POS_MASK).map_err(|e| e.to_string())?];
    let pk = bitcoin::PublicKey::new(xpub.derive_pub(&secp, &path).map_err(|e| e.to_string())?.public_key);
    let net = network_of(network);
    Ok(match kind {
        "pkh" => Address::p2pkh(pk, net).script_pubkey(),
        "shwpkh" => Address::p2shwpkh(&bitcoin::CompressedPublicKey(pk.inner), net).script_pubkey(),
        "tr" => Address::p2tr(&secp, pk.inner.x_only_public_key().0, None, net).script_pubkey(),
        _ => Address::p2wpkh(&bitcoin::CompressedPublicKey(pk.inner), net).script_pubkey(),
    })
}

pub fn rotates(v: &Vault) -> bool { v.spark.is_none() && (v.ext.is_some() || v.chain_code.is_some() || v.muun.is_some() || v.watch.is_some()) }

/// The address a Muun index names. Muun counts its chains the other way round from everyone else: `m/1h/1h/0` is
/// CHANGE and `m/1h/1h/1` is what it hands out to be paid to (their `address_generator.go`). Reading that backwards
/// would have watched the wrong half of the wallet.
fn muun_script(m: &Muun, index: u32, network: &str) -> Result<ScriptBuf, String> {
    use std::str::FromStr;
    let user = bitcoin::bip32::Xpub::from_str(&m.user).map_err(|e| format!("this vault's owner key is damaged: {e}"))?;
    let cosign = bitcoin::bip32::Xpub::from_str(&m.cosign).map_err(|e| format!("this vault's Muun key is damaged: {e}"))?;
    let scheme = MUUN_SCHEMES[(((index & SCHEME_MASK) >> SCHEME_SHIFT) as usize).min(MUUN_SCHEMES.len() - 1)];
    let chain = if index & CHANGE != 0 { 0 } else { 1 };
    Ok(crate::muun::address_at(&user, &cosign, scheme, chain, index & POS_MASK, network_of(network))?.script_pubkey())
}

pub fn cc_of(v: &Vault) -> Option<[u8; 32]> {
    let h = v.chain_code.as_ref()?;
    let b = hex::decode(h).ok()?;
    b.try_into().ok()
}

/// The cosigner keys for address `index`: the card keys, or their multiplicative children.
pub fn keys_at(v: &Vault, index: u32) -> Result<Vec<String>, String> {
    if let Some(ext) = &v.ext { return ext_keys_at(ext, index); }
    match cc_of(v) {
        None => Ok(v.keys.iter().map(|k| k.pubkey.clone()).collect()),
        Some(cc) => v.keys.iter().map(|k| {
            let q = PublicKey::from_str(&k.pubkey).map_err(|e| e.to_string())?;
            Ok(hex::encode(crate::hd::child_pubkey(&cc, &q, index).serialize()))
        }).collect(),
    }
}

// ---------- addresses, derived once ----------
// Deriving an address from descriptor TEXT costs ~10 ms (the text is parsed, every xpub base58-decoded and
// checksummed, then printed and parsed again). Every scan, every "is this output ours?" and every address list did
// that afresh, in loops. A vault's scripts never change, so each is derived once per run and kept both ways.
#[derive(Default)]
struct Derived { fwd: HashMap<u32, ScriptBuf>, rev: HashMap<ScriptBuf, u32> }
static DERIVED: std::sync::Mutex<Option<HashMap<String, Derived>>> = std::sync::Mutex::new(None);
static CHAINS: std::sync::Mutex<Option<HashMap<String, Vec<Descriptor<DescriptorPublicKey>>>>> = std::sync::Mutex::new(None);
/// What a vault's scripts depend on, and nothing else: the same text always derives the same scripts.
pub(crate) fn identity(v: &Vault) -> String {
    // a vault with no keys and no descriptor must still be itself: an exchange account by its provider and first
    // row, a statement by its source and first row, a node by its public key — or every such vault would share one
    // identity ("c|1||") and overwrite each other wherever identity is the key
    if let Some(ex) = &v.exchange { return format!("e|{}|{}", ex.provider, ex.rows.first().map(|r| r.id.as_str()).unwrap_or("")); }
    if let Some(st) = &v.statement { return format!("s|{}|{}", st.source, st.rows.first().map(|r| r.id.as_str()).unwrap_or("")); }
    if let Some(n) = &v.node { return format!("n|{}", n.pubkey); }
    if let Some(w) = &v.watch { return format!("w|{}|{}", w.key, w.kinds.join(",")); }
    if let Some(m) = &v.muun { return format!("m|{}|{}", m.user, m.cosign); }
    match &v.ext { Some(e) => format!("x|{e}"), None => format!("c|{}|{}|{}", v.threshold, v.chain_code.as_deref().unwrap_or(""), v.keys.iter().map(|k| k.pubkey.as_str()).collect::<Vec<_>>().join(",")) }
}
/// The receive and change chains of an extended-key descriptor, parsed once.
fn ext_chains(ext: &str) -> Result<Vec<Descriptor<DescriptorPublicKey>>, String> {
    if let Some(c) = CHAINS.lock().map_err(|_| "derivation cache poisoned")?.as_ref().and_then(|m| m.get(ext)) { return Ok(c.clone()); }
    let singles = ext_desc(ext)?.into_single_descriptors().map_err(|e| e.to_string())?;
    CHAINS.lock().map_err(|_| "derivation cache poisoned")?.get_or_insert_with(HashMap::new).insert(ext.to_string(), singles.clone());
    Ok(singles)
}
/// The script at an address index, derived at most once per run.
pub fn script_at(v: &Vault, index: u32) -> Result<ScriptBuf, String> {
    let id = identity(v);
    if let Some(s) = DERIVED.lock().map_err(|_| "derivation cache poisoned")?.as_ref().and_then(|m| m.get(&id)).and_then(|d| d.fwd.get(&index)) { return Ok(s.clone()); }
    if v.spark.is_some() { return Err("a Spark wallet has no addresses on the chain".into()); }
    if v.liquid.is_some() { return Err("a Liquid wallet's addresses are on the sidechain, not this chain".into()); }
    let spk = match (&v.muun, &v.ext) {
        _ if v.watch.is_some() && index & SCHEME_MASK == SP_SCHEME => sp_script(v.watch.as_ref().unwrap(), index)?,
        _ if v.watch.is_some() => watch_script(v.watch.as_ref().unwrap(), index, &v.network)?,
        (Some(m), _) => muun_script(m, index, &v.network)?,
        (None, Some(_)) => ext_definite_of(v, index)?.script_pubkey(),
        (None, None) => script_of(&descriptor_for(v.threshold, &keys_at(v, index)?)?)?,
    };
    let mut g = DERIVED.lock().map_err(|_| "derivation cache poisoned")?;
    let d = g.get_or_insert_with(HashMap::new).entry(id).or_default();
    d.fwd.insert(index, spk.clone()); d.rev.insert(spk.clone(), index);
    Ok(spk)
}
fn ext_definite_of(v: &Vault, index: u32) -> Result<Descriptor<miniscript::DefiniteDescriptorKey>, String> {
    ext_definite(v.ext.as_deref().ok_or("not a vault of extended keys")?, index)
}

pub fn descriptor_at(v: &Vault, index: u32) -> Result<String, String> {
    if v.spark.is_some() { return Err("a Spark wallet holds nothing on the chain: it has no addresses here, and nothing here can spend it. Use its own app.".into()); }
    if v.liquid.is_some() { return Err("a Liquid wallet is watched, not spent from here: its keys stayed in its own app, which is where to spend it.".into()); }
    if v.muun.is_some() { return Err("a Muun wallet is watched, not spent from here: it pays to four kinds of address from the same keys, so it has no one descriptor. Spend it in Muun.".into()); }
    // an extended-key vault is read AS WRITTEN — never rebuilt through descriptor_for, which only makes sortedmulti
    if let Some(ext) = &v.ext { return ext_definite(ext, index).map(|d| d.to_string()); }
    descriptor_for(v.threshold, &keys_at(v, index)?)
}

// ---------- vaults of extended keys held by other signers ----------

/// One key of an extended-key descriptor, for showing and for building a PSBT a hardware signer will recognise:
/// the signer matches BOTH the master fingerprint and the full path from master, or refuses it as "not my key".
#[derive(Debug, Clone, Serialize)]
pub struct ExtKey { pub fingerprint: String, pub path: String, pub xpub: String,
    /// a FIXED key — a card in a mixed vault: the same key at every address, with no origin
    #[serde(default)] pub fixed: bool }

#[derive(Debug, Clone, Serialize)]
pub struct ExtInfo { pub descriptor: String, pub canonical: String, pub threshold: usize, pub keys: Vec<ExtKey>, pub network: String, pub kind: String,
    /// the script the wallet pays to: wsh · sh-wsh · sh · wpkh · sh-wpkh · pkh · tr
    #[serde(default)] pub script: String }

/// The script a vault of extended keys pays to, read off its descriptor; a card vault is wsh.
pub fn script_kind(v: &Vault) -> &'static str {
    let e = match &v.ext { Some(e) => e.trim_start(), None => return "wsh" };
    if e.starts_with("sh(wsh(") { "sh-wsh" } else if e.starts_with("sh(wpkh(") { "sh-wpkh" } else if e.starts_with("sh(") { "sh" } else if e.starts_with("wpkh(") { "wpkh" } else if e.starts_with("pkh(") { "pkh" } else if e.starts_with("tr(") { "tr" } else { "wsh" }
}
/// Pays to a script with no witness: its PSBT inputs carry the whole previous transaction, not a witness UTXO.
pub fn legacy(v: &Vault) -> bool { matches!(script_kind(v), "sh" | "pkh") }
/// An input's virtual size by script: what the fee estimate and the builder both use.
pub fn in_vbytes_for(script: &str, threshold: usize, n: usize) -> u64 {
    match script {
        "wpkh" => 68, "sh-wpkh" => 91, "pkh" => 148, "tr" => 58,
        "sh" => { let script_len = 1 + 34 * n + 2; (41 + 1 + threshold * 73 + script_len + 2) as u64 }   // every byte in the scriptSig, at full weight
        "sh-wsh" => in_vbytes(threshold, n) + 36,   // the redeem script, 35 bytes, pushed in the scriptSig
        _ => in_vbytes(threshold, n),
    }
}
/// A PSBT for a legacy script: every input carries its whole previous transaction, as such signers require.
pub fn attach_prev_txs(psbt_b64: &str, txs: &[Transaction]) -> Result<String, String> {
    let mut p = Psbt::from_str(psbt_b64.trim()).map_err(|e| e.to_string())?;
    let ins = p.unsigned_tx.input.clone();
    for (i, inp) in ins.iter().enumerate() {
        let t = txs.iter().find(|t| t.compute_txid() == inp.previous_output.txid).ok_or("a previous transaction could not be fetched; sync and try again")?;
        p.inputs[i].non_witness_utxo = Some(t.clone()); p.inputs[i].witness_utxo = None;
    }
    Ok(p.to_string())
}

fn ext_desc(text: &str) -> Result<Descriptor<DescriptorPublicKey>, String> {
    // parsed whole, checksum and all, and case left alone: base58 is case-sensitive
    Descriptor::<DescriptorPublicKey>::from_str(text.trim()).map_err(|e| format!("that is not a descriptor this app can read: {e}"))
}

/// Is this the wallet descriptor of a vault of extended keys — and if so, what is in it. Refuses, with the reason,
/// anything it could watch but not stand behind: a mixture of extended and fixed keys (their signers differ), a
/// receive-only descriptor (a wallet needs its change too), and a key without the origin a signer needs to know it.
pub fn ext_parse(text: &str) -> Result<Option<ExtInfo>, String> {
    let d = ext_desc(text)?;
    let mut keys = Vec::new(); let mut fixed = 0usize; let mut net: Option<bitcoin::NetworkKind> = None;
    let mut all: Vec<DescriptorPublicKey> = Vec::new(); d.for_each_key(|k| { all.push(k.clone()); true });
    for k in all {
        match &k {
            DescriptorPublicKey::Single(sk) => { fixed += 1; let hex = match &sk.key { miniscript::descriptor::SinglePubKey::FullKey(pk) => pk.to_string(), miniscript::descriptor::SinglePubKey::XOnly(x) => x.to_string() };
                keys.push(ExtKey { fingerprint: String::new(), path: String::new(), xpub: hex, fixed: true }); }
            DescriptorPublicKey::XPub(x) => {
                if x.origin.is_none() { return Err("each key needs its origin, like [dc567276/48h/0h/0h/2h]xpub…: without the fingerprint and path a hardware signer cannot tell it is one of its own keys".into()); }
                net = Some(x.xkey.network);
                keys.push(ExtKey { fingerprint: k.master_fingerprint().to_string(), path: format!("m/{}", x.origin.as_ref().unwrap().1), xpub: x.xkey.to_string(), fixed: false });
            }
            DescriptorPublicKey::MultiXPub(x) => {
                if x.origin.is_none() { return Err("each key needs its origin, like [dc567276/48h/0h/0h/2h]xpub…: without the fingerprint and path a hardware signer cannot tell it is one of its own keys".into()); }
                net = Some(x.xkey.network);
                keys.push(ExtKey { fingerprint: k.master_fingerprint().to_string(), path: format!("m/{}", x.origin.as_ref().unwrap().1), xpub: x.xkey.to_string(), fixed: false });
            }
        }
    }
    if keys.iter().all(|k| k.fixed) { return Ok(None); }   // fixed keys only: the card path reads it
    // Extended keys beside fixed ones: a card in a mixed vault. Standard, so other wallets and signers can derive it;
    // the cost — the card's key is the same in every spend — is said where the vault is made.
    let _ = fixed;
    if !d.is_multipath() { return Err("this descriptor names one chain only. Paste the whole wallet descriptor, with <0;1>/* on each key, so both receive and change addresses are watched".into()); }
    let singles = d.clone().into_single_descriptors().map_err(|e| e.to_string())?;
    if singles.len() != 2 { return Err("a wallet descriptor has exactly two chains, <0;1> — receive and change".into()); }
    use miniscript::descriptor::DescriptorType as T;
    let ds = d.to_string();
    let (kind, threshold, script) = match d.desc_type() {
        T::WshSortedMulti => ("sortedmulti", sorted_threshold(&d)?, "wsh"),
        // wsh(multi(...)) is reported as a general wsh; it is accepted only when the text says exactly that
        T::Wsh if ds.starts_with("wsh(multi(") => ("multi", sorted_threshold(&d)?, "wsh"),
        T::ShWshSortedMulti => ("sortedmulti", sorted_threshold(&d)?, "sh-wsh"),
        T::ShWsh if ds.starts_with("sh(wsh(multi(") => ("multi", sorted_threshold(&d)?, "sh-wsh"),
        T::ShSortedMulti => ("sortedmulti", sorted_threshold(&d)?, "sh"),
        T::Sh if ds.starts_with("sh(multi(") => ("multi", sorted_threshold(&d)?, "sh"),
        T::Wpkh => ("single", 1, "wpkh"), T::ShWpkh => ("single", 1, "sh-wpkh"), T::Pkh => ("single", 1, "pkh"),
        // taproot by its key path alone: a single key, no script tree
        T::Tr if !ds.contains(',') => ("single", 1, "tr"),
        other => return Err(format!("{other:?} descriptors are not read: this app watches multisig wallets as wsh, sh(wsh) or legacy sh — sortedmulti or multi — and single-key wallets as wpkh, sh(wpkh), pkh or tr by its key path")),
    };
    let network = match net { Some(bitcoin::NetworkKind::Main) => "mainnet", _ => "signet" }.to_string();
    // Kept AS WRITTEN when it came with a checksum that verified: miniscript re-writes 48h as 48' and the checksum
    // covers the text, so its canonical form would carry a different checksum from the one Sparrow or the SeedSigner
    // shows for the very same wallet (#ewpd0dfe became #h3zcql09). Without a checksum, the canonical form, which has one.
    let trimmed = text.trim();
    let descriptor = if trimmed.contains('#') { trimmed.to_string() } else { d.to_string() };
    // origins on FIXED keys are not part of which wallet this is (they say only what the key already says), so the
    // same wallet written either way compares equal — as `48h` and `48'` already do
    Ok(Some(ExtInfo { descriptor, canonical: without_key_origins(&d.to_string()), threshold, keys, network, kind: kind.into(), script: script.into() }))
}

fn sorted_threshold(d: &Descriptor<DescriptorPublicKey>) -> Result<usize, String> {
    // the k of k-of-n, read from the canonical text rather than from miniscript's internals
    let s = d.to_string(); let inner = s.split_once("multi(").map(|x| x.1).ok_or("no multi")?;
    inner.split(',').next().and_then(|k| k.trim().parse().ok()).ok_or_else(|| "threshold".into())
}

// ---------- what wallets export before it is a descriptor ----------

/// Every SLIP-132 key in a line (zpub, Zpub, ypub, Ypub, vpub, Vpub, upub, Upub) written back as the plain xpub or
/// tpub it is. A descriptor says its own script type; the version bytes only got in the way. A checksum that no
/// longer fits is dropped rather than kept wrong.
fn slip132_inside(line: &str) -> Result<String, String> {
    let b58 = |c: char| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l');
    let (mut out, mut changed, mut run) = (String::new(), false, String::new());
    let flush = |run: &mut String, out: &mut String, changed: &mut bool| -> Result<(), String> {
        if run.len() >= 100 && (run.starts_with("zpub") || run.starts_with("Zpub") || run.starts_with("ypub") || run.starts_with("Ypub") || run.starts_with("vpub") || run.starts_with("Vpub") || run.starts_with("upub") || run.starts_with("Upub")) {
            out.push_str(&crate::signers::standard_xpub(run)?); *changed = true;
        } else { out.push_str(run); }
        run.clear(); Ok(())
    };
    for c in line.chars() { if b58(c) { run.push(c); } else { flush(&mut run, &mut out, &mut changed)?; out.push(c); } }
    flush(&mut run, &mut out, &mut changed)?;
    Ok(if changed { out.split('#').next().unwrap_or(&out).trim().to_string() } else { out })
}
/// A Coldcard multisig file — also what Sparrow, Keeper and Nunchuk export under that name: `Policy: 2 of 3`,
/// `Format: P2WSH` (or P2SH-P2WSH, P2SH), a `Derivation:` for the keys that follow it, and one `fingerprint: xpub`
/// line per key. Read into the descriptor it means, keys in the file's order, sorted by the script itself.
fn coldcard_multisig(text: &str) -> Result<String, String> {
    let (mut policy, mut format, mut deriv, mut keys) = (None::<(usize, usize)>, "P2WSH".to_string(), String::new(), Vec::<String>::new());
    for line in text.lines() {
        let l = line.trim(); if l.is_empty() || l.starts_with('#') { continue; }
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim());
        match k.as_str() {
            "name" => {}
            "policy" => { let p: Vec<usize> = v.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect(); if p.len() != 2 { return Err(format!("Policy line not understood: {v}")); } policy = Some((p[0], p[1])); }
            "format" => format = v.to_uppercase().replace(' ', ""),
            "derivation" => deriv = v.trim_start_matches("m/").trim_start_matches('m').trim_start_matches('/').to_string(),
            f if f.len() == 8 && f.chars().all(|c| c.is_ascii_hexdigit()) => {
                if deriv.is_empty() { return Err(format!("no Derivation line before key {f}")); }
                keys.push(format!("[{f}/{deriv}]{}/<0;1>/*", crate::signers::standard_xpub(v)?));
            }
            _ => {}
        }
    }
    let (m, n) = policy.ok_or("no Policy line (like 'Policy: 2 of 3')")?;
    if keys.len() != n { return Err(format!("the policy says {n} keys, the file lists {}", keys.len())); }
    let inner = format!("sortedmulti({m},{})", keys.join(","));
    Ok(match format.as_str() { "P2WSH" => format!("wsh({inner})"), "P2SH-P2WSH" | "P2WSH-P2SH" => format!("sh(wsh({inner}))"), "P2SH" => format!("sh({inner})"), other => return Err(format!("Format {other} is not one this app reads (P2WSH, P2SH-P2WSH, P2SH)")) })
}
/// Two descriptors on two lines — receive and change, as Bitcoin Core and some wallets export them — become the one
/// wallet descriptor with `<0;1>`.
fn two_chains(a: &str, b: &str) -> Result<String, String> {
    let strip = |s: &str| s.split('#').next().unwrap_or(s).trim().to_string();
    let (a, b) = (strip(a), strip(b));
    let (recv, chg) = if a.contains("/0/*") && b.contains("/1/*") { (a, b) } else if b.contains("/0/*") && a.contains("/1/*") { (b, a) } else { return Err("two descriptors were given; this app reads a receive one (…/0/*) and a change one (…/1/*) of the same wallet".into()); };
    if chg.replace("/1/*", "/0/*") != recv { return Err("the two descriptors are not the receive and change chains of one wallet".into()); }
    Ok(recv.replace("/0/*", "/<0;1>/*"))
}
/// One key with its origin, `[fingerprint/path]xpub…` — what many wallets mean by "export the xpub". The path's
/// purpose says the script: 84 wpkh, 49 sh(wpkh), 44 pkh, 86 tr; 48 is one key of a multisig, which needs the rest.
fn single_key(l: &str) -> Result<String, String> {
    let (origin, rest) = l.trim_start_matches('[').split_once(']').ok_or("expected [fingerprint/path]xpub…")?;
    let path = origin.split_once('/').map(|x| x.1).unwrap_or("");
    let purpose: u32 = path.split('/').next().unwrap_or("").trim_end_matches(['h', 'H', '\'']).parse().unwrap_or(84);
    let key = rest.split('/').next().unwrap_or(rest);
    let key = crate::signers::standard_xpub(key)?;
    let expr = format!("[{origin}]{key}/<0;1>/*");
    Ok(match purpose { 84 => format!("wpkh({expr})"), 49 => format!("sh(wpkh({expr}))"), 44 => format!("pkh({expr})"), 86 => format!("tr({expr})"), 48 | 45 => return Err("this is one key of a multisig wallet; paste the whole wallet descriptor, or the Coldcard multisig file, so the other keys are known too".into()), _ => format!("wpkh({expr})") })
}
/// What was pasted, as the descriptor it means: a Sparrow or Specter JSON with a "descriptor" in it, a Coldcard
/// multisig file, two descriptors for receive and change, a single key with its origin, or a descriptor as it is —
/// with any SLIP-132 keys written back as plain xpubs. Anything else passes through untouched.
pub fn normalise_import(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(t).map_err(|e| format!("that JSON could not be read: {e}"))?;
        let d = v.get("descriptor").and_then(|x| x.as_str()).ok_or("this JSON has no \"descriptor\" in it")?;
        return normalise_import(d);
    }
    if t.lines().any(|l| l.trim_start().to_lowercase().starts_with("policy:")) { return coldcard_multisig(t); }
    let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() == 2 && lines.iter().all(|l| l.contains('(')) { return two_chains(&slip132_inside(lines[0])?, &slip132_inside(lines[1])?); }
    if lines.len() == 1 && lines[0].starts_with('[') && !lines[0].contains('(') { return single_key(lines[0]); }
    if lines.len() == 1 { return slip132_inside(lines[0]); }
    Ok(t.to_string())
}

/// The concrete descriptor at an address index: receive `pos`, or change `CHANGE | pos`.
fn ext_definite(ext: &str, index: u32) -> Result<Descriptor<miniscript::DefiniteDescriptorKey>, String> {
    let singles = ext_chains(ext)?;
    let chain = singles.get(if is_change(index) { 1 } else { 0 }).ok_or("the descriptor has no change chain")?;
    chain.at_derivation_index(position(index)).map_err(|e| e.to_string())
}

/// The cosigner keys at an index, in the descriptor's own order, as compressed hex.
fn ext_keys_at(ext: &str, index: u32) -> Result<Vec<String>, String> {
    let d = ext_definite(ext, index)?;
    let secp = Secp256k1::verification_only();
    let mut out = Vec::new(); let mut bad = None;
    d.for_each_key(|k| { match k.derive_public_key(&secp) { Ok(p) => out.push(hex::encode(p.inner.serialize())), Err(e) => bad = Some(e.to_string()) } true });
    match bad { Some(e) => Err(e), None => Ok(out) }
}

pub fn address_at(v: &Vault, index: u32) -> Result<String, String> {
    Ok(Address::from_script(&script_at(v, index)?, network_of(&v.network)).map_err(|e| e.to_string())?.to_string())
}

/// The recovery line: the base descriptor, plus the chain code when addresses rotate.
/// A fixed key in a mixed vault is written plainly, with no origin — nothing derived it. That is legal (BIP 380) and
/// every wallet derives the same addresses from it, but **SeedSigner cannot draw such a wallet**: before it will
/// verify change it shows the descriptor's cosigner fingerprints, and `hexlify(key.fingerprint)` on a key with no
/// origin raised `TypeError: a bytes-like object is required, not 'NoneType'` on the bench (2026-09-23,
/// `seed_views.py:2067`) — so the verification Piers wanted could not even be reached.
///
/// So each fixed key is shown with the origin it implies: `[fingerprint]02ab…`, the fingerprint a master holding
/// exactly that key would have (hash160(key)[..4]), and an empty path, because nothing derived it. Checked against
/// embit — the library SeedSigner uses: it parses, the addresses are identical, and `descriptor.owns(change)` is
/// still true. Only the way the line is WRITTEN changes; the wallet does not.
pub fn with_key_origins(text: &str) -> String {
    match key_origins(text, true) { Some(s) => s, None => text.to_string() }
}

/// The same machinery, the other way: origins on fixed keys are dropped before a descriptor is compared, so a line
/// written either way is recognised as the SAME wallet (as `48h` and `48'` already are).
pub fn without_key_origins(text: &str) -> String {
    match key_origins(text, false) { Some(s) => s, None => text.to_string() }
}

fn key_origins(text: &str, add: bool) -> Option<String> {
    use miniscript::descriptor::{SinglePub, SinglePubKey};
    use miniscript::TranslatePk;
    struct T(bool);
    impl miniscript::Translator<DescriptorPublicKey, DescriptorPublicKey, ()> for T {
        fn pk(&mut self, k: &DescriptorPublicKey) -> Result<DescriptorPublicKey, ()> {
            Ok(match k {
                DescriptorPublicKey::Single(sk) => {
                    let origin = if !self.0 { None } else if sk.origin.is_some() { sk.origin.clone() } else {
                        match &sk.key {
                            SinglePubKey::FullKey(pk) => {
                                let h = pk.pubkey_hash();   // hash160 of the key, as a master's fingerprint is
                                let mut fp = [0u8; 4]; fp.copy_from_slice(&h[..4]);
                                Some((bitcoin::bip32::Fingerprint::from(fp), bitcoin::bip32::DerivationPath::master()))
                            }
                            SinglePubKey::XOnly(_) => sk.origin.clone(),
                        }
                    };
                    DescriptorPublicKey::Single(SinglePub { origin, key: sk.key.clone() })
                }
                other => other.clone(),
            })
        }
        miniscript::translate_hash_clone!(DescriptorPublicKey, DescriptorPublicKey, ());
    }
    let (body, tail) = match text.trim().split_once('#') { Some((b, _)) => (b, true), None => (text.trim(), false) };
    let d: Descriptor<DescriptorPublicKey> = body.parse().ok()?;
    let out = d.translate_pk(&mut T(add)).ok()?.to_string();
    // miniscript's own text always carries a checksum; a line that came without one keeps none
    Some(if tail { out } else { out.split('#').next()?.to_string() })
}

pub fn recovery_line(v: &Vault) -> String {
    if let Some(ext) = &v.ext { return with_key_origins(ext); }   // the wallet descriptor IS its recovery line, with the seeds
    match &v.chain_code {
        Some(cc) => format!("{} cc={cc}", v.descriptor),
        None => v.descriptor.clone(),
    }
}

/// "wsh(sortedmulti(…))#chk cc=<hex>" → (descriptor text, chain code)
pub fn split_recovery(text: &str) -> (String, Option<String>) {
    let t = text.trim();
    if let Some((d, cc)) = t.split_once(" cc=") {
        let cc = cc.trim().to_lowercase();
        if cc.len() == 64 && cc.chars().all(|c| c.is_ascii_hexdigit()) {
            return (d.trim().to_string(), Some(cc));
        }
    }
    (t.to_string(), None)
}

#[derive(Debug, Clone, Serialize)]
pub struct CoinAt { pub txid: String, pub vout: u32, pub value: u64, pub height: u32, pub index: u32 }

#[derive(Debug, Clone, Serialize)]
pub struct Scanned { pub coins: Vec<CoinAt>, pub history: Vec<(String, i32, u32)>, pub next: u32, pub scan_max: u32, pub next_change: u32, pub scan_max_change: u32 }

/// Every index up to `gap` past the last one with history, on the receive chain and, for a rotating
/// vault, the change chain too. A fixed vault has index 0 only.
pub fn scan(v: &Vault, servers: &Servers, gap: u32) -> Result<Scanned, String> {
    let gap = gap.max(1);
    let rotating = rotates(v);
    let mut coins = Vec::new();
    let mut history = Vec::new();
    // Each chain is asked in batches: the next window of unasked addresses in one request, until `gap` unused ones
    // follow the last used. The same addresses, in the same order, as one request per address used to ask.
    let mut chain = |base: u32| -> Result<(u32, u32), String> {
        let mut last_used: Option<u32> = None;
        let mut next: Option<u32> = None;
        let mut used: Vec<(u32, ScriptBuf)> = Vec::new();
        let mut i = 0u32;
        loop {
            let end = if !rotating { 1 } else { last_used.map(|u| u + gap + 1).unwrap_or(gap) };
            if i >= end { break; }
            let idx: Vec<u32> = (i..end).collect();
            let spks = idx.iter().map(|&p| script_at(v, base | p)).collect::<Result<Vec<_>, _>>()?;
            // a failed query is a failed scan, never "no history": an empty answer resets the next address and the watcher's memory
            let answers = chain::histories_known(servers, &v.network, &spks)?;
            crate::net::emit("scan", serde_json::json!({ "vault": v.name, "checked": end, "used": used.len(), "change": base & CHANGE != 0 }));
            for ((p, spk), h) in idx.iter().zip(spks).zip(answers) {
                if !h.is_empty() {
                    last_used = Some(*p);
                    for item in h { history.push((item.txid, item.height, base | p)); }
                    used.push((base | p, spk));
                } else if next.is_none() { next = Some(*p); }
            }
            i = end;
        }
        let spks: Vec<ScriptBuf> = used.iter().map(|(_, s)| s.clone()).collect();
        for ((index, _), list) in used.iter().zip(chain::unspents_known(servers, &v.network, &spks)?) {
            for c in list { coins.push(CoinAt { txid: c.txid, vout: c.vout, value: c.value, height: c.height, index: *index }); }
        }
        let last = i.saturating_sub(1);
        Ok((next.unwrap_or(last + 1), last))
    };
    // A Muun wallet allocates from ONE counter and picks a scheme per address, so a position that is empty in v5 may
    // be a v3 address in use. Walking each scheme on its own would stop after `gap` empty positions and never reach
    // the ones a later scheme uses — which is why Muun's own tool walks thousands of positions instead of a gap.
    // Here a position counts as used when ANY of its four addresses has history, and the gap counts positions.
    let muun_chain = |flag: u32, coins: &mut Vec<CoinAt>, history: &mut Vec<(String, i32, u32)>| -> Result<(u32, u32), String> {
        let (mut last_used, mut next, mut i) = (None::<u32>, None::<u32>, 0u32);
        let mut used: Vec<(u32, ScriptBuf)> = Vec::new();
        loop {
            let end = last_used.map(|u| u + gap + 1).unwrap_or(gap);
            if i >= end { break; }
            let idx: Vec<u32> = (i..end).flat_map(|pos| (0..MUUN_SCHEMES.len() as u32).map(move |s| (s << SCHEME_SHIFT) | flag | pos)).collect();
            let spks = idx.iter().map(|&x| script_at(v, x)).collect::<Result<Vec<_>, _>>()?;
            let answers = chain::histories_known(servers, &v.network, &spks)?;
            crate::net::emit("scan", serde_json::json!({ "vault": v.name, "checked": end, "used": used.len(), "change": flag & CHANGE != 0, "each": MUUN_SCHEMES.len() }));
            for ((x, spk), h) in idx.iter().zip(spks).zip(answers) {
                let pos = x & POS_MASK;
                if !h.is_empty() {
                    last_used = Some(last_used.map_or(pos, |u: u32| u.max(pos)));
                    for item in h { history.push((item.txid, item.height, *x)); }
                    used.push((*x, spk));
                }
            }
            i = end;
        }
        // the first position where NO scheme has been used: what the wallet would hand out next
        let seen: std::collections::HashSet<u32> = used.iter().map(|(x, _)| x & POS_MASK).collect();
        for pos in 0..i { if !seen.contains(&pos) { next = Some(pos); break; } }
        let spks: Vec<ScriptBuf> = used.iter().map(|(_, s)| s.clone()).collect();
        for ((index, _), list) in used.iter().zip(chain::unspents_known(servers, &v.network, &spks)?) {
            for c in list { coins.push(CoinAt { txid: c.txid, vout: c.vout, value: c.value, height: c.height, index: *index }); }
        }
        Ok((next.unwrap_or(i), i.saturating_sub(1)))
    };
    let (next, scan_max, next_change, scan_max_change) = if v.muun.is_some() {
        let (mut c2, mut h2) = (Vec::new(), Vec::new());
        let (n, m) = muun_chain(0, &mut c2, &mut h2)?;
        let (nc, mc) = muun_chain(CHANGE, &mut c2, &mut h2)?;
        coins.extend(c2); history.extend(h2);
        (n, m, nc, mc)
    } else {
        // Every kind this vault watches is walked, each with its own gap: for a wallet watched from a plain xpub the
        // kinds are separate wallets that happen to share a key, so one being unused says nothing about the next.
        // A vault of one kind — every ordinary one — is the same single walk it always was.
        let (mut n, mut m, mut nc, mut mc) = (0, 0, 0, 0);
        for base in scan_bases(v) {
            let (a, b) = chain(base)?;
            n = n.max(a); m = m.max(b);
            if rotating { let (c, d) = chain(base | CHANGE)?; nc = nc.max(c); mc = mc.max(d); }
        }
        (n, m, nc, mc)
    };
    // silent payment outputs already found (sp.rs) are a fixed set of scripts, asked about like any address: what
    // arrived there, and whether it has since left
    if let Some(sp) = v.watch.as_ref().and_then(|w| w.sp.as_ref()) {
        let idx: Vec<u32> = (0..sp.found.len() as u32).map(|i| SP_SCHEME | i).collect();
        let spks = idx.iter().map(|&i| script_at(v, i)).collect::<Result<Vec<_>, _>>()?;
        if !spks.is_empty() {
            for (i, h) in idx.iter().zip(chain::histories_known(servers, &v.network, &spks)?) { for item in h { history.push((item.txid, item.height, *i)); } }
            for (i, list) in idx.iter().zip(chain::unspents_known(servers, &v.network, &spks)?) { for c in list { coins.push(CoinAt { txid: c.txid, vout: c.vout, value: c.value, height: c.height, index: *i }); } }
        }
    }
    Ok(Scanned { coins, history, next, scan_max, next_change, scan_max_change })
}

/// Every address of a vault in the range the scan covers (the same range `ours_table` tables), with its index —
/// what a search over the fleet matches a typed fragment against. Derived once per run, like everything else here.
pub fn all_addresses(v: &Vault) -> Vec<(u32, String)> {
    let net = network_of(&v.network);
    let addr = |i: u32| script_at(v, i).ok().and_then(|s| Address::from_script(&s, net).ok()).map(|a| (i, a.to_string()));
    if v.spark.is_some() || v.liquid.is_some() { return Vec::new(); }
    if !rotates(v) { return addr(0).into_iter().collect(); }
    let (recv, chg) = (v.scan_max.max(v.next) + GAP, v.scan_max_change.max(v.next_change) + GAP);
    let mut out = Vec::new();
    for base in (0..schemes(v) as u32).map(|s| s << SCHEME_SHIFT) {
        for i in 0..=recv { out.extend(addr(base | i)); }
        for i in 0..=chg { out.extend(addr(base | CHANGE | i)); }
    }
    for i in 0..v.watch.as_ref().and_then(|w| w.sp.as_ref()).map(|sp| sp.found.len() as u32).unwrap_or(0) { out.extend(addr(SP_SCHEME | i)); }
    out
}

/// "Is this script ours, and at which index?" for a loop over many outputs: the range is derived once and the answer
/// is one lookup in a table taken once, instead of a lock and a range check per output.
pub fn ours_table(v: &Vault) -> Result<impl Fn(&ScriptBuf) -> Option<u32>, String> {
    let (recv, chg, rotating) = (v.scan_max.max(v.next) + GAP, v.scan_max_change.max(v.next_change) + GAP, rotates(v));
    let mut table: HashMap<ScriptBuf, u32> = HashMap::new();
    if !rotating { table.insert(script_at(v, 0)?, 0); } else {
        // every scheme a Muun wallet uses counts as ours, or its own change would look like a payment to a stranger
        for base in (0..schemes(v) as u32).map(|s| s << SCHEME_SHIFT) {
            for i in 0..=recv { table.insert(script_at(v, base | i)?, base | i); }
            for i in 0..=chg { table.insert(script_at(v, base | CHANGE | i)?, base | CHANGE | i); }
        }
    }
    for i in 0..v.watch.as_ref().and_then(|w| w.sp.as_ref()).map(|sp| sp.found.len() as u32).unwrap_or(0) { table.insert(script_at(v, SP_SCHEME | i)?, SP_SCHEME | i); }
    Ok(move |spk: &ScriptBuf| table.get(spk).copied())
}

/// Which index a PSBT input pays to, by matching its script against the vault's.
pub fn index_of_input(v: &Vault, spk: &ScriptBuf) -> Result<Option<u32>, String> {
    if !rotates(v) { return Ok(if &script_at(v, 0)? == spk { Some(0) } else { None }); }
    let (recv, chg) = (v.scan_max.max(v.next) + GAP, v.scan_max_change.max(v.next_change) + GAP);
    // derive the range once (a no-op after the first call), then one lookup — but only inside that range, as before
    for i in 0..=recv { script_at(v, i)?; }
    for i in 0..=chg { script_at(v, CHANGE | i)?; }
    let hit = DERIVED.lock().map_err(|_| "derivation cache poisoned")?.as_ref().and_then(|m| m.get(&identity(v))).and_then(|d| d.rev.get(spk).copied());
    Ok(hit.filter(|&i| if is_change(i) { position(i) <= chg } else { i <= recv }))
}

fn in_vbytes(threshold: usize, n: usize) -> u64 {
    if n == 1 { return 68; }
    let script_len = 1 + 34 * n + 2;
    let witness = 1 + 1 + threshold * 73 + (if script_len < 76 { 1 } else { 2 }) + script_len;
    41 + (witness as u64 + 3) / 4
}

#[derive(Debug, Clone, Serialize)]
pub struct Built {
    pub psbt: String,
    pub fee: u64,
    pub vsize: u64,
    pub change: u64,
    pub inputs: usize,
    /// the coins it chose, as `txid:vout` — what Send shows before anything is signed
    #[serde(default)] pub chosen: Vec<String>,
    /// the transaction's id, which signatures cannot change (segwit), so what Send records against it stands
    #[serde(default)] pub txid: String,
}

/// What a spend WOULD take, worked out without building anything: the same choice `build` makes, so what Send shows
/// and what gets signed cannot drift apart.
#[derive(Serialize, Clone, Debug)]
pub struct Choice {
    pub chosen: Vec<String>,
    pub spending: u64,   // the coins' total
    pub send: u64,
    pub change: u64,
    pub fee: u64,
    pub vsize: u64,
    /// what actually leaves the vault: the payment and the fee, never the change
    pub leaving: u64,
}

/// Which coins a spend takes, and what it costs — the whole arithmetic of a spend with no transaction made. Send
/// shows this before anything is signed; `build` then calls it rather than choosing again, so what is shown and
/// what is signed are the same choice.
pub fn select(vault: &Vault, coins: &[CoinAt], change_index: u32, to: &str, amount: u64, rate: f64, send_all: bool, pick: Option<&[String]>) -> Result<Choice, String> {
    let network = network_of(&vault.network);
    let to_addr = Address::from_str(to).map_err(|e| format!("address: {e}"))?.require_network(network).map_err(|_| "that address is for another network".to_string())?;
    let in_vb = in_vbytes_for(script_kind(vault), vault.threshold, vault.keys.len());
    let out_vb = 9 + to_addr.script_pubkey().len() as u64;
    let change_spk = parse(&descriptor_at(vault, change_index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?.script_pubkey();
    let change_vb = 9 + change_spk.len() as u64;
    let mut coins: Vec<&CoinAt> = coins.iter().collect();
    coins.sort_by(|a, b| b.value.cmp(&a.value));
    if let Some(p) = pick {
        for op in p { if !coins.iter().any(|c| format!("{}:{}", c.txid, c.vout) == *op) { return Err(format!("coin {op} is not in the vault any more; sync and choose again")); } }
        coins.retain(|c| p.iter().any(|op| format!("{}:{}", c.txid, c.vout) == *op));
        if coins.is_empty() { return Err("choose at least one coin".into()); }
    }
    let total: u64 = coins.iter().map(|c| c.value).sum();
    if coins.is_empty() { return Err("the vault holds no coins".into()); }
    let mut chosen: Vec<&CoinAt> = Vec::new();
    let mut have = 0u64;
    let want = if send_all { total } else { amount };
    for c in &coins {
        chosen.push(c);
        have += c.value;
        let vsize = 11 + in_vb * chosen.len() as u64 + out_vb + change_vb;
        let fee = (rate * vsize as f64).ceil() as u64;
        // chosen coins are all spent, as asked; otherwise stop as soon as the amount and fee are covered
        if pick.is_none() && (send_all || have >= want + fee) { break; }
    }
    let (vsize, fee, send, change) = if send_all {
        let vsize = 11 + in_vb * chosen.len() as u64 + out_vb;
        let fee = (rate * vsize as f64).ceil() as u64;
        if have <= fee + 330 { return Err("not enough to cover the fee".into()); }
        (vsize, fee, have - fee, 0)
    } else {
        let vsize2 = 11 + in_vb * chosen.len() as u64 + out_vb + change_vb;
        let fee2 = (rate * vsize2 as f64).ceil() as u64;
        if have < amount + fee2 { return Err(format!("the vault holds {have} sats; {amount} plus a {fee2} sat fee needs more")); }
        let change = have - amount - fee2;
        if change >= 546 { (vsize2, fee2, amount, change) } else {
            let vsize1 = 11 + in_vb * chosen.len() as u64 + out_vb;
            (vsize1, have - amount, amount, 0)
        }
    };
    if send < 330 { return Err("amount is below dust".into()); }
    Ok(Choice { chosen: chosen.iter().map(|c| format!("{}:{}", c.txid, c.vout)).collect(), spending: have, send, change, fee, vsize, leaving: have - change })
}

/// A card's key in a mixed vault is a plain key: it is derived from nothing, so miniscript gives it an origin with an
/// EMPTY path. Such an entry tells a signer nothing — and SeedSigner reads the path of the FIRST key on a change
/// output two levels from its end (`"m".split("/")[-2]`), which threw `IndexError: list index out of range` and
/// stopped it before it could show the spend (2026-09-23, on the bench). Keys with no derivation are left out.
/// Derivations are not covered by any sighash, so removing them never disturbs a signature already on the PSBT.
pub fn strip_pathless(p: &mut bitcoin::psbt::Psbt) -> bool {
    let n = |p: &bitcoin::psbt::Psbt| p.inputs.iter().map(|i| i.bip32_derivation.len()).sum::<usize>() + p.outputs.iter().map(|o| o.bip32_derivation.len()).sum::<usize>();
    let before = n(p);
    for i in p.inputs.iter_mut() { i.bip32_derivation.retain(|_, (_, path)| !path.is_empty()); }
    for o in p.outputs.iter_mut() { o.bip32_derivation.retain(|_, (_, path)| !path.is_empty()); }
    n(p) != before
}

/// The same for a stored spend — one built before the fix above is repaired where it lies, rather than made again.
/// `Some` only when something had to go.
pub fn without_pathless(b64: &str) -> Option<String> {
    use std::str::FromStr;
    let mut p = bitcoin::psbt::Psbt::from_str(b64.trim()).ok()?;
    strip_pathless(&mut p).then(|| p.to_string())
}

/// Spend `amount` sats to `to` from the vault's coins at `rate` sat/vB; change to a fresh address.
/// `pick`: `None` lets the builder choose (largest first); `Some(outpoints)` spends exactly those coins.
pub fn build(vault: &Vault, coins: &[CoinAt], change_index: u32, to: &str, amount: u64, rate: f64, send_all: bool, pick: Option<&[String]>) -> Result<Built, String> {
    let network = network_of(&vault.network);
    let to_addr = Address::from_str(to).map_err(|e| format!("address: {e}"))?.require_network(network).map_err(|_| "that address is for another network".to_string())?;
    let n = vault.keys.len();
    let in_vb = in_vbytes_for(script_kind(vault), vault.threshold, n);
    let out_vb = 9 + to_addr.script_pubkey().len() as u64;
    let change_d = parse(&descriptor_at(vault, change_index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?;
    let change_spk = change_d.script_pubkey();
    let change_vb = 9 + change_spk.len() as u64;
    let ch = select(vault, coins, change_index, to, amount, rate, send_all, pick)?;
    let mut chosen: Vec<&CoinAt> = Vec::new();
    for op in &ch.chosen { chosen.push(coins.iter().find(|c| format!("{}:{}", c.txid, c.vout) == *op).ok_or("a chosen coin went missing")?); }
    let (vsize, fee, send, change) = (ch.vsize, ch.fee, ch.send, ch.change);
    let mut tx = Transaction { version: transaction::Version::TWO, lock_time: absolute::LockTime::ZERO, input: vec![], output: vec![] };
    for c in &chosen {
        let txid = bitcoin::Txid::from_str(&c.txid).map_err(|e| e.to_string())?;
        tx.input.push(TxIn { previous_output: OutPoint { txid, vout: c.vout }, script_sig: ScriptBuf::new(), sequence: Sequence::from_consensus(0xFFFFFFFD), witness: Witness::new() });
    }
    tx.output.push(TxOut { value: Amount::from_sat(send), script_pubkey: to_addr.script_pubkey() });
    if change > 0 { tx.output.push(TxOut { value: Amount::from_sat(change), script_pubkey: change_spk }); }
    let mut psbt = Psbt::from_unsigned_tx(tx).map_err(|e| e.to_string())?;
    for (i, c) in chosen.iter().enumerate() {
        let d = parse(&descriptor_at(vault, c.index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?;
        psbt.inputs[i].witness_utxo = Some(TxOut { value: Amount::from_sat(c.value), script_pubkey: d.script_pubkey() });
        if n > 1 && !legacy(vault) { psbt.inputs[i].witness_script = Some(d.explicit_script().map_err(|e| e.to_string())?); }
    }
    if let Some(ext) = &vault.ext {
        use miniscript::psbt::PsbtExt;
        for (i, c) in chosen.iter().enumerate() { psbt.update_input_with_descriptor(i, &ext_definite(ext, c.index)?).map_err(|e| format!("input {}: {e}", i + 1))?; }
        if change > 0 { psbt.update_output_with_descriptor(1, &ext_definite(ext, change_index)?).map_err(|e| format!("change: {e}"))?; }
    }
    strip_pathless(&mut psbt);
    Ok(Built { txid: psbt.unsigned_tx.compute_txid().to_string(), psbt: psbt.to_string(), fee, vsize, change, inputs: chosen.len(), chosen: ch.chosen })
}

// ---------- coins spent back into the vault: combine many into one, or split one into several ----------

/// One output back into the vault: the receive index it goes to, its address, and its amount.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OwnOut { pub index: u32, pub address: String, pub sats: u64 }
/// What a combine or a split would do, worked out before anything is built — the same arithmetic `build_own` uses.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct OwnPlan { pub chosen: Vec<String>, pub spending: u64, pub fee: u64, pub vsize: u64, pub outs: Vec<OwnOut>, pub back: u64 }

/// The smallest coin worth making: below this a P2WSH output is dust to most nodes.
pub const OWN_DUST: u64 = 546;
fn sats_text(n: u64) -> String { let d: Vec<char> = n.to_string().chars().collect(); let mut o = String::new(); for (i, c) in d.iter().enumerate() { if i > 0 && (d.len() - i) % 3 == 0 { o.push(','); } o.push(*c); } o }

/// Plan the coins in `pick` spent back into this vault as `count` coins, at `rate` sat/vB, to the vault's next fresh
/// receive addresses from `receive_index`. `amounts`: for a split of the person's own amounts, one for every coin but
/// the last, which takes the remainder; `None` means equal after the fee — the division's remainder is spread one sat
/// at a time from the first, so no two coins differ by more than one sat. Every coin must clear dust.
pub fn plan_own(vault: &Vault, coins: &[CoinAt], receive_index: u32, pick: &[String], count: u32, amounts: Option<&[u64]>, rate: f64) -> Result<OwnPlan, String> {
    if !(1..=10).contains(&count) { return Err("between one and ten coins".into()); }
    if pick.is_empty() { return Err("choose at least one coin".into()); }
    if !(rate > 0.0) { return Err("give a fee rate".into()); }
    let mut chosen: Vec<&CoinAt> = Vec::new();
    for op in pick { chosen.push(coins.iter().find(|c| format!("{}:{}", c.txid, c.vout) == *op).ok_or_else(|| format!("coin {op} is not in the vault any more; sync and choose again"))?); }
    let have: u64 = chosen.iter().map(|c| c.value).sum();
    let network = network_of(&vault.network);
    let rot = rotates(vault);
    let (mut outs, mut out_vb) = (Vec::new(), 0u64);
    for k in 0..count {
        // a vault with one fixed address has nowhere else to put them: every coin goes back to that address
        let index = if rot { receive_index + k } else { 0 };
        let spk = parse(&descriptor_at(vault, index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?.script_pubkey();
        out_vb += 9 + spk.len() as u64;
        outs.push(OwnOut { index, address: Address::from_script(&spk, network).map_err(|e| e.to_string())?.to_string(), sats: 0 });
    }
    let vsize = 11 + in_vbytes_for(script_kind(vault), vault.threshold, vault.keys.len()) * chosen.len() as u64 + out_vb;
    let fee = (rate * vsize as f64).ceil() as u64;
    if have < fee + OWN_DUST * count as u64 { return Err(format!("{} sats does not cover a {} sat fee and {count} coin{} worth keeping", sats_text(have), sats_text(fee), if count == 1 { "" } else { "s" })); }
    let back = have - fee;
    match amounts {
        None => { let (each, rem) = (back / count as u64, back % count as u64); for (k, o) in outs.iter_mut().enumerate() { o.sats = each + u64::from((k as u64) < rem); } }
        Some(a) => {
            if a.len() + 1 != count as usize { return Err("give an amount for every coin but the last".into()); }
            let given: u64 = a.iter().sum();
            if given + OWN_DUST > back { return Err(format!("those amounts leave less than {OWN_DUST} sats for the last coin: {} sats comes back after the fee", sats_text(back))); }
            for (k, o) in outs.iter_mut().enumerate() { o.sats = if k < a.len() { a[k] } else { back - given }; }
            if outs.iter().any(|o| o.sats < OWN_DUST) { return Err(format!("every coin must be at least {OWN_DUST} sats")); }
        }
    }
    Ok(OwnPlan { chosen: pick.to_vec(), spending: have, fee, vsize, outs, back })
}

/// The transaction a plan describes: the chosen coins in, the planned coins out, every output described to the
/// signers as the vault's own where the vault's descriptor allows it (a signer with a screen then shows them as yours).
pub fn build_own(vault: &Vault, coins: &[CoinAt], plan: &OwnPlan) -> Result<Built, String> {
    let n = vault.keys.len();
    let mut chosen: Vec<&CoinAt> = Vec::new();
    for op in &plan.chosen { chosen.push(coins.iter().find(|c| format!("{}:{}", c.txid, c.vout) == *op).ok_or("a chosen coin went missing")?); }
    let mut tx = Transaction { version: transaction::Version::TWO, lock_time: absolute::LockTime::ZERO, input: vec![], output: vec![] };
    for c in &chosen {
        let txid = bitcoin::Txid::from_str(&c.txid).map_err(|e| e.to_string())?;
        tx.input.push(TxIn { previous_output: OutPoint { txid, vout: c.vout }, script_sig: ScriptBuf::new(), sequence: Sequence::from_consensus(0xFFFFFFFD), witness: Witness::new() });
    }
    for o in &plan.outs {
        let spk = parse(&descriptor_at(vault, o.index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?.script_pubkey();
        tx.output.push(TxOut { value: Amount::from_sat(o.sats), script_pubkey: spk });
    }
    let mut psbt = Psbt::from_unsigned_tx(tx).map_err(|e| e.to_string())?;
    for (i, c) in chosen.iter().enumerate() {
        let d = parse(&descriptor_at(vault, c.index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?;
        psbt.inputs[i].witness_utxo = Some(TxOut { value: Amount::from_sat(c.value), script_pubkey: d.script_pubkey() });
        if n > 1 && !legacy(vault) { psbt.inputs[i].witness_script = Some(d.explicit_script().map_err(|e| e.to_string())?); }
    }
    if let Some(ext) = &vault.ext {
        for (i, c) in chosen.iter().enumerate() { psbt.update_input_with_descriptor(i, &ext_definite(ext, c.index)?).map_err(|e| format!("input {}: {e}", i + 1))?; }
        for (k, o) in plan.outs.iter().enumerate() { psbt.update_output_with_descriptor(k, &ext_definite(ext, o.index)?).map_err(|e| format!("output {}: {e}", k + 1))?; }
    }
    strip_pathless(&mut psbt);
    Ok(Built { txid: psbt.unsigned_tx.compute_txid().to_string(), psbt: psbt.to_string(), fee: plan.fee, vsize: plan.vsize, change: 0, inputs: chosen.len(), chosen: plan.chosen.clone() })
}

pub struct ToSign { pub input: usize, pub digest: [u8; 32], pub tweak: Option<[u8; 32]>, pub child: String }

/// Which inputs a card with this base pubkey can still sign, with the digest and, for a
/// rotating vault, the tweak that turns the card's signature into the child key's.
pub fn sighashes_for(v: &Vault, psbt_b64: &str, pubkey_hex: &str) -> Result<Vec<ToSign>, String> {
    let psbt = Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
    let q = PublicKey::from_str(pubkey_hex).map_err(|e| e.to_string())?;
    let cc = cc_of(v);
    let mut cache = SighashCache::new(&psbt.unsigned_tx);
    let mut out = Vec::new();
    for (i, inp) in psbt.inputs.iter().enumerate() {
        let Some(utxo) = &inp.witness_utxo else { continue };
        let Some(index) = index_of_input(v, &utxo.script_pubkey)? else { continue };
        let (child, tweak) = match cc {
            Some(cc) => (crate::hd::child_pubkey(&cc, &q, index), Some(crate::hd::child_scalar(&cc, &q, index))),
            None => (q, None),
        };
        let bchild = bitcoin::PublicKey::new(child);
        if inp.partial_sigs.contains_key(&bchild) { continue; }
        let h = if let Some(ws) = &inp.witness_script {
            if !ws.as_bytes().windows(33).any(|w| w == child.serialize()) { continue; }
            cache.p2wsh_signature_hash(i, ws, utxo.value, EcdsaSighashType::All).map_err(|e| e.to_string())?.to_byte_array()
        } else if utxo.script_pubkey == ScriptBuf::new_p2wpkh(&bchild.wpubkey_hash().map_err(|e| e.to_string())?) {
            cache.p2wpkh_signature_hash(i, &utxo.script_pubkey, utxo.value, EcdsaSighashType::All).map_err(|e| e.to_string())?.to_byte_array()
        } else { continue };
        out.push(ToSign { input: i, digest: h, tweak, child: hex::encode(child.serialize()) });
    }
    Ok(out)
}

pub fn add_signature(psbt_b64: &str, pubkey_hex: &str, input: usize, r: &[u8; 32], s: &[u8; 32], digest: &[u8; 32]) -> Result<String, String> {
    let mut psbt = Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
    let pk = PublicKey::from_str(pubkey_hex).map_err(|e| e.to_string())?;
    let mut compact = [0u8; 64];
    compact[..32].copy_from_slice(r);
    compact[32..].copy_from_slice(s);
    let sig = ecdsa::Signature::from_compact(&compact).map_err(|e| e.to_string())?;
    let secp = Secp256k1::verification_only();
    let msg = bitcoin::secp256k1::Message::from_digest(*digest);
    secp.verify_ecdsa(&msg, &sig, &pk).map_err(|_| "the card's signature did not verify".to_string())?;
    psbt.inputs.get_mut(input).ok_or("no such input")?.partial_sigs.insert(bitcoin::PublicKey::new(pk), bitcoin::ecdsa::Signature { signature: sig, sighash_type: EcdsaSighashType::All });
    Ok(psbt.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct SigStatus { pub inputs: usize, pub have: Vec<usize>, pub need: usize, pub ready: bool, pub signers: Vec<String> }

pub fn status(psbt_b64: &str, threshold: usize) -> Result<SigStatus, String> {
    let psbt = Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
    let have: Vec<usize> = psbt.inputs.iter().map(|i| i.partial_sigs.len()).collect();
    let signers: Vec<String> = psbt.inputs.first().map(|i| i.partial_sigs.keys().map(|k| k.to_string()).collect()).unwrap_or_default();
    let ready = have.iter().all(|&n| n >= threshold);
    Ok(SigStatus { inputs: psbt.inputs.len(), have, need: threshold, ready, signers })
}

/// One of the vault's keys, as the ceremony sees it: how many of the spend's inputs carry its signature.
#[derive(Debug, Clone, Serialize)]
pub struct KeySig { pub name: String, pub pubkey: String, pub signed: usize }
#[derive(Debug, Clone, Serialize)]
pub struct Pays { pub address: String, pub sats: u64, pub ours: bool }
/// Everything the Sign screen, the QR and the PDF say about a spend in progress.
#[derive(Debug, Clone, Serialize)]
pub struct Ceremony { pub ours: bool, pub inputs: usize, pub need: usize, pub have: usize, pub ready: bool, pub keys: Vec<KeySig>, pub pays: Vec<Pays>, pub fee: u64, pub txid: String, pub bytes: usize }

/// The key that signs input `inp` for vault key `base`: the key itself, or its child at the input's index.
fn signer_at(v: &Vault, base: &str, index: u32) -> Result<bitcoin::PublicKey, String> {
    if let Some(ext) = &v.ext {
        // the descriptor's keys at that index, in its own order — which is the order v.keys was made in
        let pos = v.keys.iter().position(|k| k.pubkey == base).ok_or("not one of this vault's keys")?;
        let at = ext_keys_at(ext, index)?;
        return PublicKey::from_str(at.get(pos).ok_or("the descriptor has fewer keys than the vault")?).map(bitcoin::PublicKey::new).map_err(|e| e.to_string());
    }
    let q = PublicKey::from_str(base).map_err(|e| e.to_string())?;
    Ok(bitcoin::PublicKey::new(match cc_of(v) { Some(cc) => crate::hd::child_pubkey(&cc, &q, index), None => q }))
}

/// The secp256k1 key that vault key `base` uses at address `index` (the key itself in a fixed vault).
pub fn child_key(v: &Vault, base: &str, index: u32) -> Result<PublicKey, String> { signer_at(v, base, index).map(|k| k.inner) }

pub fn ceremony(v: &Vault, psbt_b64: &str) -> Result<Ceremony, String> {
    let psbt = Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
    let mut keys: Vec<KeySig> = v.keys.iter().map(|k| KeySig { name: k.name.clone(), pubkey: k.pubkey.clone(), signed: 0 }).collect();
    let mut total_in = 0u64;
    for inp in &psbt.inputs {
        let utxo = inp.witness_utxo.as_ref().ok_or("an input does not say what it spends")?;
        total_in += utxo.value.to_sat();
        let Some(index) = index_of_input(v, &utxo.script_pubkey)? else { continue };
        for k in keys.iter_mut() { if inp.partial_sigs.contains_key(&signer_at(v, &k.pubkey, index)?) { k.signed += 1; } }
    }
    let have = psbt.inputs.iter().map(|i| i.partial_sigs.len()).min().unwrap_or(0).min(v.threshold);
    let net = network_of(&v.network);
    let pays = psbt.unsigned_tx.output.iter().map(|o| Ok(Pays {
        address: Address::from_script(&o.script_pubkey, net).map(|a| a.to_string()).unwrap_or_else(|_| format!("script {}", o.script_pubkey.to_hex_string())),
        sats: o.value.to_sat(), ours: index_of_input(v, &o.script_pubkey)?.is_some() })).collect::<Result<Vec<_>, String>>()?;
    let out: u64 = pays.iter().map(|p| p.sats).sum();
    let ours = psbt.inputs.iter().all(|i| i.witness_utxo.as_ref().map(|u| index_of_input(v, &u.script_pubkey).ok().flatten().is_some()).unwrap_or(false));
    Ok(Ceremony { ours, inputs: psbt.inputs.len(), need: v.threshold, have, ready: psbt.inputs.iter().all(|i| i.partial_sigs.len() >= v.threshold), keys, pays,
        fee: total_in.saturating_sub(out), txid: psbt.unsigned_tx.compute_txid().to_string(), bytes: psbt.serialize().len() })
}

/// Take in a PSBT made or part-signed elsewhere. Every input must spend this vault's coins, and every signature
/// already on it must be by one of this vault's keys and must verify: a bad one is refused here, not at broadcast.
/// If the same spend is already in progress the signatures are merged.
pub fn adopt(v: &Vault, mut psbt: Psbt, current: Option<&str>) -> Result<String, String> {
    if psbt.inputs.is_empty() { return Err("that PSBT spends nothing".into()); }
    if let Some(cur) = current {
        let mine = Psbt::from_str(cur.trim()).map_err(|e| format!("psbt: {e}"))?;
        if mine.unsigned_tx == psbt.unsigned_tx {
            for (theirs, ours) in psbt.inputs.iter_mut().zip(mine.inputs.iter()) {
                if theirs.witness_utxo.is_none() { theirs.witness_utxo = ours.witness_utxo.clone(); }
                if theirs.witness_script.is_none() { theirs.witness_script = ours.witness_script.clone(); }
                for (k, v) in &ours.bip32_derivation { theirs.bip32_derivation.entry(*k).or_insert_with(|| v.clone()); }
            }
            for (theirs, ours) in psbt.outputs.iter_mut().zip(mine.outputs.iter()) {
                if theirs.witness_script.is_none() { theirs.witness_script = ours.witness_script.clone(); }
                for (k, v) in &ours.bip32_derivation { theirs.bip32_derivation.entry(*k).or_insert_with(|| v.clone()); }
            }
        }
    }
    let secp = Secp256k1::verification_only();
    let tx = psbt.unsigned_tx.clone();
    let mut cache = SighashCache::new(&tx);
    for (i, inp) in psbt.inputs.iter_mut().enumerate() {
        if inp.final_script_witness.is_some() { return Err("that PSBT is already finalised; broadcast it from the wallet that finished it".into()); }
        let utxo = inp.witness_utxo.clone().ok_or("an input does not say what it spends (no witness UTXO); this app only signs segwit coins")?;
        let index = index_of_input(v, &utxo.script_pubkey)?.ok_or(format!("input {} does not spend this vault's coins", i + 1))?;
        let single = v.keys.len() == 1;
        if !single {
            let ours = parse(&descriptor_at(v, index)?)?.at_derivation_index(0).map_err(|e| e.to_string())?.explicit_script().map_err(|e| e.to_string())?;
            match &inp.witness_script { Some(ws) if ws != &ours => return Err(format!("input {} carries a script that is not this vault's", i + 1)), Some(_) => {}, None => inp.witness_script = Some(ours) }
        }
        let digest = if single { cache.p2wpkh_signature_hash(i, &utxo.script_pubkey, utxo.value, EcdsaSighashType::All).map_err(|e| e.to_string())?.to_byte_array() }
            else { cache.p2wsh_signature_hash(i, inp.witness_script.as_ref().unwrap(), utxo.value, EcdsaSighashType::All).map_err(|e| e.to_string())?.to_byte_array() };
        let allowed: Vec<bitcoin::PublicKey> = v.keys.iter().map(|k| signer_at(v, &k.pubkey, index)).collect::<Result<_, _>>()?;
        for (pk, sig) in &inp.partial_sigs {
            if !allowed.contains(pk) { return Err(format!("input {} is signed by a key that is not this vault's", i + 1)); }
            if sig.sighash_type != EcdsaSighashType::All { return Err("a signature commits to only part of the transaction (not SIGHASH_ALL); refused".into()); }
            secp.verify_ecdsa(&bitcoin::secp256k1::Message::from_digest(digest), &sig.signature, &pk.inner).map_err(|_| format!("a signature on input {} does not verify", i + 1))?;
        }
    }
    if let Some(cur) = current {
        let mut mine = Psbt::from_str(cur.trim()).map_err(|e| format!("psbt: {e}"))?;
        if mine.unsigned_tx == psbt.unsigned_tx { mine.combine(psbt).map_err(|e| format!("could not merge: {e}"))?; return Ok(mine.to_string()); }
    }
    Ok(psbt.to_string())
}

pub fn finalize(psbt_b64: &str) -> Result<Transaction, String> {
    let mut psbt = Psbt::from_str(psbt_b64.trim()).map_err(|e| format!("psbt: {e}"))?;
    let secp = Secp256k1::verification_only();
    psbt.finalize_mut(&secp).map_err(|e| format!("cannot finalise: {:?}", e))?;
    psbt.extract_tx().map_err(|e| format!("extract: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn vault(cc: Option<&str>) -> Vault {
        let keys = ["03375055e53d2e4acd7245ef554e054fffe4bae7385adbb019afdd924337b2e6f2", "032c2bc9f764a1265f0fd69c0bcb90b4429007f975858fc8b4df65cd0211ffb8fe", "038410f240613b33fe73d968f331ca82eb1fbd018c6189f89f8c5f9b9fb26f6a47"];
        let descriptor = descriptor_for(2, &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>()).unwrap();
        Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name: "t".into(), network: "signet".into(), threshold: 2, keys: keys.iter().enumerate().map(|(i, k)| KeyRef { name: format!("k{i}"), serial: 0, pubkey: k.to_string() , device: None }).collect(),
            descriptor, address: String::new(), created: 0, chain_code: cc.map(|c| c.to_string()), next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(), files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: None, cost_method: None, entity: None, exchange: None }
    }
    #[test]
    fn a_part_signed_psbt_from_elsewhere_is_checked_before_it_is_taken_in() {
        let raw = include_bytes!("../../test/fixtures/sample.psbt");   // the signet vault's spend with one card's signature
        let v = vault(None);
        let taken = adopt(&v, Psbt::deserialize(raw).unwrap(), None).unwrap();
        let c = ceremony(&v, &taken).unwrap();
        assert_eq!((c.have, c.need, c.ready, c.inputs), (1, 2, false, 1));
        assert_eq!(c.keys.iter().filter(|k| k.signed == 1).count(), 1, "exactly one named key has signed");
        assert!(c.fee > 0 && c.fee < 10_000 && !c.pays.is_empty());
        // a flipped bit in the signature is refused at the door
        let mut forged = Psbt::deserialize(raw).unwrap();
        let (pk, mut sig) = forged.inputs[0].partial_sigs.iter().next().map(|(k, s)| (*k, *s)).unwrap();
        let mut c64 = sig.signature.serialize_compact(); c64[40] ^= 1;
        sig.signature = ecdsa::Signature::from_compact(&c64).unwrap();
        forged.inputs[0].partial_sigs.insert(pk, sig);
        assert!(adopt(&v, forged, None).unwrap_err().contains("does not verify"));
        // another vault's coins are not ours to sign
        assert!(adopt(&vault(Some(&"ab".repeat(32))), Psbt::deserialize(raw).unwrap(), None).unwrap_err().contains("does not spend this vault"));
        // the same spend arriving twice merges rather than replaces
        let mut bare = Psbt::deserialize(raw).unwrap(); bare.inputs[0].partial_sigs.clear();
        let bare = adopt(&v, bare, None).unwrap();
        assert_eq!(ceremony(&v, &bare).unwrap().have, 0);
        assert_eq!(ceremony(&v, &adopt(&v, Psbt::deserialize(raw).unwrap(), Some(&bare)).unwrap()).unwrap().have, 1);
    }
    #[test]
    fn a_scan_that_cannot_reach_the_server_fails_instead_of_reporting_an_empty_vault() {
        // an empty Ok here once reset the next address and made the watcher announce every old transaction again
        let dead = Servers { electrum: "tcp://127.0.0.1:1".into(), explorer: "http://127.0.0.1:1".into() };
        assert!(scan(&vault(Some(&"ab".repeat(32))), &dead, 20).is_err());
        assert!(scan(&vault(None), &dead, 20).is_err());
    }
    #[test]
    fn an_address_is_checked_against_its_network_before_it_is_saved() {
        let main = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";   // BIP 173's own example
        assert_eq!(checked_address(&format!("  {main} "), "mainnet").unwrap(), main);
        assert_eq!(checked_address(&main.to_uppercase(), "mainnet").unwrap(), main);
        assert!(checked_address(main, "signet").unwrap_err().contains("not a signet address"));
        assert!(checked_address("tb1q2n7mza35dzyea6du9dh4amzqxjg6ysgtc45kfklfd7revryppuxqfegkkp", "mainnet").is_err());
        assert!(checked_address("tb1q2n7mza35dzyea6du9dh4amzqxjg6ysgtc45kfklfd7revryppuxqfegkkp", "signet").is_ok());
        assert!(checked_address("bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdx", "mainnet").unwrap_err().contains("not a Bitcoin address"));   // one character wrong: the checksum catches it
    }
    #[test]
    fn fixed_vault_keeps_the_known_address() {
        let v = vault(None);
        assert_eq!(address_at(&v, 0).unwrap(), "tb1q2n7mza35dzyea6du9dh4amzqxjg6ysgtc45kfklfd7revryppuxqfegkkp");
        assert_eq!(address_at(&v, 7).unwrap(), address_at(&v, 0).unwrap());
    }
    #[test]
    fn rotating_vault_gives_fresh_addresses_and_finds_them_again() {
        let v = vault(Some(&"ab".repeat(32)));
        let a0 = address_at(&v, 0).unwrap();
        let a1 = address_at(&v, 1).unwrap();
        assert_ne!(a0, a1);
        assert_ne!(a0, "tb1q2n7mza35dzyea6du9dh4amzqxjg6ysgtc45kfklfd7revryppuxqfegkkp");
        let spk = script_of(&descriptor_at(&v, 5).unwrap()).unwrap();
        assert_eq!(index_of_input(&v, &spk).unwrap(), Some(5));
        let (d, cc) = split_recovery(&recovery_line(&v));
        assert_eq!(d, v.descriptor);
        assert_eq!(cc.as_deref(), Some("ab".repeat(32).as_str()));
    }
}

#[cfg(test)]
mod ext_tests {
    use super::*;
    fn vault_of(desc: &str) -> Vault {
        let info = ext_parse(desc).unwrap().unwrap();
        Vault { provenance_default: None, provenance_policy: None, watch: None, spark: None, muun: None, liquid: None, statement: None, node: None, name: "ext".into(), network: info.network.clone(), threshold: info.threshold, keys: vec![], descriptor: info.descriptor.clone(), address: String::new(), created: 0,
            chain_code: None, next: 0, scan_max: 0, next_change: 0, scan_max_change: 0, labels: Default::default(), label_meta: Default::default(), notes: Default::default(),
            files: Default::default(), more: Default::default(), labels_synced: 0, seal: Default::default(), ext: Some(info.descriptor), cost_method: None, entity: None, exchange: None }
    }
    fn fixtures() -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/ext-descriptors.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap() }
    fn check_against_embit(case: &str) {
        let f = &fixtures()[case];
        let v = vault_of(f["descriptor"].as_str().unwrap());
        for (chain, base) in [("recv", 0u32), ("chg", CHANGE)] {
            for (i, want) in f[chain].as_array().unwrap().iter().enumerate() {
                assert_eq!(address_at(&v, base | i as u32).unwrap(), want.as_str().unwrap(), "{case} {chain} {i}");
            }
        }
    }
    // expected addresses computed by embit, the library SeedSigner uses — not by this app
    // ---- coins spent back into the vault ----
    fn coin(n: u8, value: u64, index: u32) -> CoinAt { CoinAt { txid: format!("{:02x}", n).repeat(32), vout: 0, value, height: 900_000, index } }
    fn sm_vault() -> Vault { vault_of(fixtures()["sortedmulti"]["descriptor"].as_str().unwrap()) }
    #[test] fn a_split_into_equal_parts_is_equal_after_the_fee_to_within_one_sat_and_sums_exactly() {
        let v = sm_vault(); let coins = vec![coin(1, 2_000_000, 0)];
        let p = plan_own(&v, &coins, 7, &["01".repeat(32) + ":0"], 4, None, 3.1).unwrap();
        assert_eq!(p.outs.len(), 4); assert_eq!(p.outs.iter().map(|o| o.sats).sum::<u64>(), 2_000_000 - p.fee); assert_eq!(p.back, 2_000_000 - p.fee);
        let (lo, hi) = (p.outs.iter().map(|o| o.sats).min().unwrap(), p.outs.iter().map(|o| o.sats).max().unwrap()); assert!(hi - lo <= 1, "{lo}..{hi}");
        assert_eq!(p.outs.iter().map(|o| o.index).collect::<Vec<_>>(), vec![7, 8, 9, 10], "fresh receive addresses from the next unused, in order");
        let addrs: std::collections::HashSet<_> = p.outs.iter().map(|o| o.address.clone()).collect(); assert_eq!(addrs.len(), 4);
        // a remainder that does not divide: the first coins take the extra sat, one each
        let q = plan_own(&v, &coins, 7, &["01".repeat(32) + ":0"], 3, None, 3.1).unwrap();
        let rem = q.back % 3; assert_eq!(q.outs.iter().filter(|o| o.sats == q.back / 3 + 1).count() as u64, rem); assert_eq!(q.outs.iter().map(|o| o.sats).sum::<u64>(), q.back);
    }
    #[test] fn amounts_of_the_persons_choosing_leave_the_remainder_to_the_last_and_refuse_dust() {
        let v = sm_vault(); let coins = vec![coin(1, 2_000_000, 0)]; let pick = ["01".repeat(32) + ":0"];
        let p = plan_own(&v, &coins, 0, &pick, 4, Some(&[500_000, 400_000, 300_000]), 3.1).unwrap();
        assert_eq!(p.outs.iter().map(|o| o.sats).collect::<Vec<_>>(), vec![500_000, 400_000, 300_000, p.back - 1_200_000]);
        assert!(plan_own(&v, &coins, 0, &pick, 4, Some(&[500_000, 400_000]), 3.1).unwrap_err().contains("every coin but the last"));
        assert!(plan_own(&v, &coins, 0, &pick, 2, Some(&[1_999_900]), 3.1).unwrap_err().contains("less than 546"));
        assert!(plan_own(&v, &coins, 0, &pick, 2, Some(&[100]), 3.1).unwrap_err().contains("at least 546"));
        assert!(plan_own(&v, &[coin(2, 900, 0)], 0, &["02".repeat(32) + ":0"], 1, None, 3.1).unwrap_err().contains("does not cover"));
        assert!(plan_own(&v, &coins, 0, &pick, 11, None, 3.1).is_err() && plan_own(&v, &coins, 0, &pick, 0, None, 3.1).is_err());
    }
    #[test] fn a_combine_is_one_coin_of_everything_less_the_fee_and_the_psbt_describes_every_output_as_the_vaults_own() {
        let v = sm_vault(); let coins = vec![coin(1, 212_450, 0), coin(2, 118_900, 1), coin(3, 81_530, CHANGE | 0)];
        let pick: Vec<String> = coins.iter().map(|c| format!("{}:0", c.txid)).collect();
        let p = plan_own(&v, &coins, 23, &pick, 1, None, 3.1).unwrap();
        assert_eq!(p.outs.len(), 1); assert_eq!(p.outs[0].sats, 412_880 - p.fee); assert_eq!(p.outs[0].index, 23); assert!(p.fee > 0 && p.vsize > 0);
        let b = build_own(&v, &coins, &p).unwrap();
        let psbt = Psbt::from_str(&b.psbt).unwrap();
        assert_eq!(psbt.unsigned_tx.input.len(), 3); assert_eq!(psbt.unsigned_tx.output.len(), 1); assert_eq!(psbt.unsigned_tx.output[0].value.to_sat(), p.outs[0].sats);
        assert!(psbt.inputs.iter().all(|i| i.witness_utxo.is_some() && i.witness_script.is_some()));
        assert!(!psbt.outputs[0].bip32_derivation.is_empty(), "the output carries its derivation, so a signer with a screen knows it is the vault's own");
        assert_eq!(b.change, 0); assert_eq!(b.fee, p.fee); assert_eq!(b.txid, psbt.unsigned_tx.compute_txid().to_string());
        // a split's PSBT likewise, one described output per coin
        let q = plan_own(&v, &coins, 23, &pick[..1], 4, None, 2.0).unwrap(); let bb = build_own(&v, &coins, &q).unwrap();
        let ps = Psbt::from_str(&bb.psbt).unwrap(); assert_eq!(ps.unsigned_tx.output.len(), 4); assert!(ps.outputs.iter().all(|o| !o.bip32_derivation.is_empty()));
        assert!(ps.unsigned_tx.output.iter().map(|o| o.value.to_sat()).sum::<u64>() == 212_450 - q.fee);
    }
    fn fx(case: &str) -> String { fixtures()[case]["descriptor"].as_str().unwrap().to_string() }
    fn bare(d: &str) -> String { d.split('#').next().unwrap().to_string() }
    fn kind_of_first(desc: &str) -> (String, bitcoin::AddressType, bool) {
        let info = ext_parse(desc).unwrap().unwrap(); let v = vault_of(desc);
        let a = bitcoin::Address::from_str(&address_at(&v, 0).unwrap()).unwrap().assume_checked();
        (info.script, a.address_type().unwrap(), legacy(&v))
    }
    #[test] fn every_common_script_reads_and_pays_to_its_own_kind_of_address() {
        use bitcoin::AddressType as A;
        let sm = bare(&fx("sortedmulti")); let inner = sm[4..sm.len() - 1].to_string();   // inside wsh( … ), one paren each
        assert_eq!(kind_of_first(&sm), ("wsh".into(), A::P2wsh, false));
        assert_eq!(kind_of_first(&format!("sh(wsh({inner}))")), ("sh-wsh".into(), A::P2sh, false));
        assert_eq!(kind_of_first(&format!("sh({inner})")), ("sh".into(), A::P2sh, true), "legacy multisig, BIP45 style");
        let wp = bare(&fx("wpkh")); let key = wp.trim_start_matches("wpkh(").trim_end_matches(')').to_string();
        assert_eq!(kind_of_first(&wp), ("wpkh".into(), A::P2wpkh, false));
        assert_eq!(kind_of_first(&format!("sh(wpkh({key}))")), ("sh-wpkh".into(), A::P2sh, false));
        assert_eq!(kind_of_first(&format!("pkh({key})")), ("pkh".into(), A::P2pkh, true));
        assert_eq!(kind_of_first(&format!("tr({key})")), ("tr".into(), A::P2tr, false), "taproot by its key path");
        assert!(ext_parse(&format!("tr({key},pk({key}))")).unwrap_err().contains("not read"), "a script tree is not read");
        // fees follow the script: a legacy input is the dearest, a nested one carries its redeem script
        assert!(in_vbytes_for("sh", 2, 3) > in_vbytes_for("sh-wsh", 2, 3)); assert_eq!(in_vbytes_for("sh-wsh", 2, 3), in_vbytes_for("wsh", 2, 3) + 36);
        assert_eq!((in_vbytes_for("wpkh", 1, 1), in_vbytes_for("sh-wpkh", 1, 1), in_vbytes_for("pkh", 1, 1), in_vbytes_for("tr", 1, 1)), (68, 91, 148, 58));
    }
    #[test] fn what_wallets_export_is_read_as_the_descriptor_it_means() {
        let d = fx("sortedmulti"); let want = ext_parse(&d).unwrap().unwrap().canonical;
        let same = |t: &str| ext_parse(&normalise_import(t).unwrap()).unwrap().unwrap().canonical == want;
        assert!(same(&format!("{{\"label\": \"x\", \"descriptor\": {:?}}}", d)), "a Sparrow or Specter JSON");
        let info = ext_parse(&d).unwrap().unwrap();
        let cc = format!("Name: test\nPolicy: 2 of 3\nDerivation: m/48'/0'/0'/2'\nFormat: P2WSH\n\n{}\n", info.keys.iter().map(|k| format!("{}: {}", k.fingerprint, k.xpub)).collect::<Vec<_>>().join("\n"));
        assert!(same(&cc), "a Coldcard multisig file");
        let nested = normalise_import(&cc.replace("P2WSH", "P2SH-P2WSH")).unwrap(); assert_eq!(ext_parse(&nested).unwrap().unwrap().script, "sh-wsh");
        let legacy_ = normalise_import(&cc.replace("P2WSH", "P2SH")).unwrap(); assert_eq!(ext_parse(&legacy_).unwrap().unwrap().script, "sh");
        assert!(normalise_import(&cc.replace("Policy: 2 of 3", "Policy: 2 of 4")).unwrap_err().contains("the file lists 3"));
        let b = bare(&d); assert!(same(&format!("{}\n{}\n", b.replace("/<0;1>/*", "/0/*"), b.replace("/<0;1>/*", "/1/*"))), "two chains on two lines");
        assert!(normalise_import(&format!("{}\n{}\n", b.replace("/<0;1>/*", "/0/*"), b.replace("/<0;1>/*", "/0/*"))).is_err());
        // one key with its origin: the purpose in its path says the script
        let wp = bare(&fx("wpkh")); let key = wp.trim_start_matches("wpkh(").trim_end_matches(')').split("/<0;1>").next().unwrap().to_string();
        let canon = |t: &str| ext_parse(&normalise_import(t).unwrap()).unwrap().unwrap();
        assert_eq!(canon(&key).canonical, ext_parse(&wp).unwrap().unwrap().canonical); assert_eq!(canon(&key.replace("84h", "49h")).script, "sh-wpkh"); assert_eq!(canon(&key.replace("84h", "86h")).script, "tr"); assert_eq!(canon(&key.replace("84h", "44h")).script, "pkh");
        assert!(normalise_import(&key.replace("84h/0h/0h", "48h/0h/0h/2h")).unwrap_err().contains("one key of a multisig"));
        // SLIP-132: a zpub inside a descriptor is the xpub it always was
        let x = info.keys[0].xpub.clone(); let mut raw = bitcoin::base58::decode_check(&x).unwrap(); raw[..4].copy_from_slice(&0x04b24746u32.to_be_bytes()); let z = bitcoin::base58::encode_check(&raw);
        assert!(z.starts_with("zpub")); assert!(same(&b.replace(&x, &z)), "a zpub read as its xpub, the stale checksum dropped");
    }
    #[test] fn a_legacy_psbt_carries_every_previous_transaction_whole() {
        let prev = Transaction { version: transaction::Version::TWO, lock_time: absolute::LockTime::ZERO, input: vec![], output: vec![TxOut { value: Amount::from_sat(5000), script_pubkey: ScriptBuf::new() }] };
        let tx = Transaction { version: transaction::Version::TWO, lock_time: absolute::LockTime::ZERO, input: vec![TxIn { previous_output: OutPoint { txid: prev.compute_txid(), vout: 0 }, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }], output: vec![] };
        let mut p = Psbt::from_unsigned_tx(tx).unwrap(); p.inputs[0].witness_utxo = Some(prev.output[0].clone());
        let out = Psbt::from_str(&attach_prev_txs(&p.to_string(), &[prev.clone()]).unwrap()).unwrap();
        assert_eq!(out.inputs[0].non_witness_utxo.as_ref().map(|t| t.compute_txid()), Some(prev.compute_txid())); assert!(out.inputs[0].witness_utxo.is_none());
        assert!(attach_prev_txs(&p.to_string(), &[]).unwrap_err().contains("could not be fetched"));
    }
    #[test] fn a_sortedmulti_xpub_wallet_derives_what_embit_derives() { check_against_embit("sortedmulti"); }
    #[test] fn a_multi_wallet_keeps_its_key_order_and_derives_what_embit_derives() { check_against_embit("multi"); }
    #[test] fn a_single_key_xpub_wallet_derives_what_embit_derives() { check_against_embit("wpkh"); }
    #[test]
    fn multi_and_sortedmulti_are_never_confused() {
        let f = fixtures();
        let (m, sm) = (vault_of(f["multi"]["descriptor"].as_str().unwrap()), vault_of(f["sortedmulti"]["descriptor"].as_str().unwrap()));
        assert_ne!(address_at(&m, 0).unwrap(), address_at(&sm, 0).unwrap(), "the same keys, two different wallets");
    }
    #[test]
    fn what_it_will_not_stand_behind_is_refused_with_the_reason() {
        let sm = fixtures()["sortedmulti"]["descriptor"].as_str().unwrap().split('#').next().unwrap().to_string();
        let no_origin = sm.replacen("[c9ad277c/48h/0h/0h/2h]", "", 1);
        assert!(ext_parse(&no_origin).unwrap_err().contains("origin"));
        let one_chain = sm.replace("/<0;1>/*", "/0/*");
        assert!(ext_parse(&one_chain).unwrap_err().contains("<0;1>"));
        let fixed = "02e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13";
        let first_key_end = sm.find(",[").map(|i| &sm[i + 1..]).unwrap();
        let mixed = format!("wsh(sortedmulti(2,{fixed},{first_key_end}");
        // a mixed vault is now one the app builds itself (a card as a FIXED key beside device keys) — accepted, the card marked
        let m = ext_parse(&mixed).unwrap().unwrap();
        assert!(m.keys.iter().any(|k| k.fixed && k.xpub == fixed) && m.keys.iter().any(|k| !k.fixed), "{m:?}");
        assert!(keys_of("wsh(multi(2,02e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13,03e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13))").unwrap_err().contains("order"),
            "a fixed-key multi() is refused, never silently rebuilt as sortedmulti()");
    }
    #[test]
    fn case_survives_and_the_checksum_is_checked() {
        let good = fixtures()["sortedmulti"]["descriptor"].as_str().unwrap().to_string();
        assert!(ext_parse(&good).unwrap().is_some());
        assert!(ext_parse(&good.to_lowercase()).is_err(), "base58 is case-sensitive: a lowercased xpub is a different, invalid key");
        let bad_sum = format!("{}#aaaaaaaa", good.split('#').next().unwrap());
        assert!(ext_parse(&bad_sum).is_err(), "a wrong checksum is refused, not ignored");
    }
    #[test]
    fn an_extended_key_vault_ROTATES_even_though_it_has_no_chain_code() {
        // the trap: "rotating" had been read off the chain code, which only card vaults have
        let v = vault_of(fixtures()["sortedmulti"]["descriptor"].as_str().unwrap());
        assert!(v.chain_code.is_none() && rotates(&v));
        assert_ne!(address_at(&v, 0).unwrap(), address_at(&v, 1).unwrap(), "a fresh address per deposit, never the same one");
    }
    #[test]
    fn its_own_change_is_recognised_as_its_own() {
        let mut v = vault_of(fixtures()["sortedmulti"]["descriptor"].as_str().unwrap());
        v.scan_max = 3; v.scan_max_change = 3;
        let chg2 = script_of(&descriptor_at(&v, CHANGE | 2).unwrap()).unwrap();
        let recv3 = script_of(&descriptor_at(&v, 3).unwrap()).unwrap();
        assert_eq!(index_of_input(&v, &chg2).unwrap(), Some(CHANGE | 2), "change output 2 is this vault's");
        assert_eq!(index_of_input(&v, &recv3).unwrap(), Some(3));
        let stranger = script_of(&descriptor_at(&vault_of(fixtures()["multi"]["descriptor"].as_str().unwrap()), 0).unwrap()).unwrap();
        assert_eq!(index_of_input(&v, &stranger).unwrap(), None, "and a different wallet's address is not");
    }
    #[test]
    fn a_descriptor_is_kept_as_written_so_its_checksum_matches_the_other_wallets() {
        // embit prints a descriptor WITHOUT a checksum, so give the 48h text its own, the way Sparrow shows it
        let bare_h = fixtures()["sortedmulti"]["descriptor"].as_str().unwrap().split('#').next().unwrap().to_string();
        let written = format!("{bare_h}#{}", miniscript::descriptor::checksum::desc_checksum(&bare_h).unwrap());
        let info = ext_parse(&written).unwrap().unwrap();
        assert_eq!(info.descriptor, written, "stored exactly as it came, checksum and all");
        assert!(info.descriptor.contains("/48h/") && !info.canonical.contains("/48h/"), "the canonical form re-writes h as ' — which is why it is not what is kept");
        let bare = written.split('#').next().unwrap();
        let from_bare = ext_parse(bare).unwrap().unwrap();
        assert!(from_bare.descriptor.contains('#'), "with no checksum given, one is added");
        assert_eq!(from_bare.canonical, info.canonical, "and the two notations are recognised as the same wallet");
    }
    #[test]
    fn a_mixed_vault_of_a_device_key_and_two_cards_derives_what_embit_derives() {
        let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/mixed-descriptor.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let v = vault_of(f["descriptor"].as_str().unwrap());
        for (chain, base) in [("recv", 0u32), ("chg", CHANGE)] {
            for (i, want) in f[chain].as_array().unwrap().iter().enumerate() { assert_eq!(address_at(&v, base | i as u32).unwrap(), want.as_str().unwrap(), "{chain} {i}"); }
        }
        let info = ext_parse(f["descriptor"].as_str().unwrap()).unwrap().unwrap();
        let cards: Vec<&str> = f["cards"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
        assert_eq!(info.keys.iter().filter(|k| k.fixed).map(|k| k.xpub.as_str()).collect::<Vec<_>>().len(), 2);
        assert!(info.keys.iter().filter(|k| k.fixed).all(|k| cards.contains(&k.xpub.as_str())), "each card is the bare key it holds, so a card plugged in is recognised");
        assert!(rotates(&v) && address_at(&v, 0).unwrap() != address_at(&v, 1).unwrap(), "still a fresh address every deposit: the device key moves");
    }
    /// A real wallet scanned against the real server — the thing no mock can show: that the scan goes past the first
    /// address and down the change chain. `EXT_DESC='…' cargo test ext_live_scan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn ext_live_scan() {
        let v = vault_of(&std::env::var("EXT_DESC").expect("EXT_DESC"));
        let servers = Servers { electrum: "ssl://electrum.mineracks.com:50002".into(), explorer: "https://mempool.mineracks.com".into() };
        let sc = scan(&v, &servers, 20).expect("the scan answered");
        let bal: u64 = sc.coins.iter().map(|c| c.value).sum();
        let recv_used = sc.history.iter().filter(|h| !is_change(h.2)).map(|h| h.2).collect::<std::collections::BTreeSet<_>>();
        let chg_used = sc.history.iter().filter(|h| is_change(h.2)).map(|h| position(h.2)).collect::<std::collections::BTreeSet<_>>();
        println!("SCAN history={} coins={} balance={} sats | receive indexes used {:?} (next {}, looked to {}) | change indexes used {:?} (next {}, looked to {})",
            sc.history.len(), sc.coins.len(), bal, recv_used, sc.next, sc.scan_max, chg_used, sc.next_change, sc.scan_max_change);
        assert!(sc.scan_max >= 19, "the receive chain was scanned past the gap, not stopped at index 0");
        assert!(sc.scan_max_change >= 19, "and the change chain was scanned at all");
    }
    /// Prints this app's addresses for a descriptor given in EXT_DESC, to compare with another implementation.
    /// A real wallet's descriptor is never committed: `EXT_DESC='…' cargo test ext_print -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn ext_print() {
        let v = vault_of(&std::env::var("EXT_DESC").expect("EXT_DESC"));
        for (name, base) in [("recv", 0u32), ("chg", CHANGE)] { for i in 0..5 { println!("{name} {i} {}", address_at(&v, base | i).unwrap()); } }
    }

    #[test]
    fn a_found_silent_payment_output_is_watched_as_the_taproot_address_of_its_key() {
        // the key is BIP 350's own example program, so the address is the BIP's, not one worked out here
        let found = |key: &str, vout: u32| serde_json::json!({ "key": key, "height": 800_000, "txid": "ab".repeat(32), "vout": vout, "value": 5000 });
        let v: Vault = serde_json::from_value(serde_json::json!({ "name": "w", "network": "mainnet", "threshold": 1, "keys": [], "descriptor": "", "address": "", "created": 1,
            "watch": { "key": "xpub6CatWdiZiodmUeTDp8LT5or8nmbKNcuyvz7WyksVFkKB4RHwCD3XyuvPEbvqAQY3rAPshWcMLoP2fMFMKHPJ4ZeZXYVUhLv1VMrjPC7PW6V", "kinds": ["wpkh"],
                "sp": { "spend": "02".to_string() + &"11".repeat(32), "scan_pub": "02".to_string() + &"22".repeat(32), "from": 800_000, "scanned": 800_100,
                    "found": [found("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", 0), found("zz", 1)] } } })).unwrap();
        assert_eq!(address_at(&v, SP_SCHEME).unwrap(), "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0");
        // the key is used as it stands: no second tweak, or the script would be one nobody can spend and nothing would ever show
        assert_eq!(hex::encode(script_at(&v, SP_SCHEME).unwrap().as_bytes()), "512079be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
        assert!(script_at(&v, SP_SCHEME | 1).is_err(), "a damaged key is an error, not a wrong address");
        assert!(script_at(&v, SP_SCHEME | 2).is_err(), "an output that was never found has no script");
        // the wallet's ordinary addresses are untouched by it
        assert!(address_at(&v, 0).unwrap().starts_with("bc1q"));
    }
}

