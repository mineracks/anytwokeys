//! Which of a vault's coins have their public keys published, said exactly.
//!
//! The threat is Shor's algorithm: a large enough quantum computer finds a private key FROM ITS PUBLIC KEY (the
//! elliptic-curve discrete logarithm). It does nothing to a hash. Grover's algorithm only halves a hash's strength,
//! which leaves SHA-256 and RIPEMD-160(SHA-256) far out of reach. So the whole question, for one coin, is:
//! **has every public key its script needs already been published?**
//!
//! Three states, per address (a coin has the state of the script it is locked to):
//!
//! * `output`   — the key is IN the output script: pay-to-taproot (the 32-byte output key), pay-to-public-key, a bare
//!                script. Public from the moment a coin is paid there, whether or not it is ever spent.
//! * `revealed` — the output holds only a HASH of the key or script (P2PKH, P2WPKH, P2SH, P2WSH), and a transaction
//!                spending from that address has been broadcast. Its input carries the key, or the whole script with
//!                every key in it, so any coin still at that address, or paid to it later, has its keys public.
//! * `hashed`   — a hash, and nothing has been spent from it. The keys are on no chain. They become public for the
//!                first time when the coin is spent, between broadcast and confirmation.
//!
//! What this does NOT see, and the screen says so: keys published off the chain (a signed message, a descriptor or
//! extended key handed to someone). Nothing here asks any server anything a sync did not already ask.
use bitcoin::{ScriptBuf, Transaction, Txid};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Row {
    pub index: u32,
    /// p2tr · p2wsh · p2wpkh · p2sh · p2pkh · p2pk · bare · unknown
    pub script: &'static str,
    /// output · revealed · hashed · unknown
    pub state: &'static str,
    /// the transaction that first published the keys (the first spend; for `output`, the first payment); empty if none
    pub txid: String,
    /// its height; 0 or less = not yet in a block
    pub height: i32,
    /// how many transactions have spent from this address
    pub spends: u32,
    /// for a `hashed` address: how many of its keys are already public because another address of the vault that
    /// uses the SAME key was spent from. `None` when the vault's keys per address are not known here.
    pub keys_seen: Option<u32>,
}

pub fn script_kind(spk: &ScriptBuf) -> &'static str {
    if spk.is_p2tr() { "p2tr" } else if spk.is_p2wsh() { "p2wsh" } else if spk.is_p2wpkh() { "p2wpkh" } else if spk.is_p2sh() { "p2sh" }
    else if spk.is_p2pkh() { "p2pkh" } else if spk.is_p2pk() { "p2pk" } else if spk.is_witness_program() { "unknown" } else { "bare" }
}
/// Is the key in the output itself? `None` = a witness version this build does not know, so it will not guess.
fn key_in_output(kind: &str) -> Option<bool> { match kind { "p2tr" | "p2pk" | "bare" => Some(true), "unknown" => None, _ => Some(false) } }

/// `scripts`: every address of the vault that has history, with its index. `history`: (txid, height, index) as the
/// scan gave it. `txs`: those transactions. `keys_of`: the public keys an address's script holds, when known.
pub fn classify(scripts: &[(u32, ScriptBuf)], history: &[(String, i32, u32)], txs: &HashMap<Txid, Transaction>, keys_of: impl Fn(u32) -> Option<Vec<String>>) -> Vec<Row> {
    let by_spk: HashMap<&ScriptBuf, u32> = scripts.iter().map(|(i, s)| (s, *i)).collect();
    let height: HashMap<Txid, i32> = history.iter().filter_map(|(t, h, _)| Txid::from_str(t).ok().map(|t| (t, *h))).collect();
    // unconfirmed sorts last: a spend in a block came first
    let order = |h: i32| if h > 0 { h as i64 } else { i64::MAX };
    // every transaction that spends an output locked to one of our scripts: the maker of that output is in `txs` too,
    // because a transaction paying an address is in that address's history
    let mut spent: HashMap<u32, Vec<(Txid, i32)>> = HashMap::new();
    for (id, tx) in txs {
        let mut hit: HashSet<u32> = HashSet::new();
        for i in &tx.input {
            if let Some(o) = txs.get(&i.previous_output.txid).and_then(|p| p.output.get(i.previous_output.vout as usize)) {
                if let Some(&ix) = by_spk.get(&o.script_pubkey) { hit.insert(ix); }
            }
        }
        for ix in hit { spent.entry(ix).or_default().push((*id, height.get(id).copied().unwrap_or(0))); }
    }
    let mut first_seen: HashMap<u32, (String, i32)> = HashMap::new();
    for (t, h, ix) in history {
        let e = first_seen.entry(*ix).or_insert_with(|| (t.clone(), *h));
        if (order(*h), t) < (order(e.1), &e.0) { *e = (t.clone(), *h); }
    }
    let mut rows: Vec<Row> = scripts.iter().map(|(ix, spk)| {
        let kind = script_kind(spk);
        let mut sp = spent.get(ix).cloned().unwrap_or_default();
        sp.sort_by_key(|(t, h)| (order(*h), t.to_string()));
        let (state, txid, h) = match key_in_output(kind) {
            None => ("unknown", String::new(), 0),
            Some(true) => { let (t, h) = first_seen.get(ix).cloned().unwrap_or_default(); ("output", t, h) }
            Some(false) => match sp.first() { Some((t, h)) => ("revealed", t.to_string(), *h), None => ("hashed", String::new(), 0) },
        };
        Row { index: *ix, script: kind, state, txid, height: h, spends: sp.len() as u32, keys_seen: None }
    }).collect();
    // a key used at more than one address (a vault with one fixed address, a fixed card key in a mixed vault) is
    // public everywhere once it is public anywhere. That alone does not open an unspent hashed address: its script
    // also needs the other keys. So it is counted, not promoted.
    let public: HashSet<String> = rows.iter().filter(|r| r.state == "revealed" || r.state == "output").filter_map(|r| keys_of(r.index)).flatten().collect();
    for r in rows.iter_mut().filter(|r| r.state == "hashed") {
        r.keys_seen = keys_of(r.index).map(|ks| ks.iter().filter(|k| public.contains(*k)).count() as u32);
    }
    rows.sort_by_key(|r| r.index);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;
    use bitcoin::{absolute, transaction, Amount, OutPoint, Sequence, TxIn, TxOut, WScriptHash, WPubkeyHash, Witness};

    fn wsh(n: u8) -> ScriptBuf { ScriptBuf::new_p2wsh(&WScriptHash::from_byte_array([n; 32])) }
    fn wpkh(n: u8) -> ScriptBuf { ScriptBuf::new_p2wpkh(&WPubkeyHash::from_byte_array([n; 20])) }
    fn tr(n: u8) -> ScriptBuf { let mut b = vec![0x51, 0x20]; b.extend([n; 32]); ScriptBuf::from_bytes(b) }
    fn tx(ins: &[(Txid, u32)], outs: &[ScriptBuf], salt: u32) -> Transaction {
        Transaction { version: transaction::Version::TWO, lock_time: absolute::LockTime::from_consensus(salt),
            input: ins.iter().map(|(t, v)| TxIn { previous_output: OutPoint { txid: *t, vout: *v }, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }).collect(),
            output: outs.iter().map(|s| TxOut { value: Amount::from_sat(1000), script_pubkey: s.clone() }).collect() }
    }
    fn run(scripts: &[(u32, ScriptBuf)], list: &[(&Transaction, i32, &[u32])], keys: &dyn Fn(u32) -> Option<Vec<String>>) -> Vec<Row> {
        let txs: HashMap<Txid, Transaction> = list.iter().map(|(t, _, _)| (t.compute_txid(), (*t).clone())).collect();
        let hist: Vec<(String, i32, u32)> = list.iter().flat_map(|(t, h, ix)| ix.iter().map(move |i| (t.compute_txid().to_string(), *h, *i))).collect();
        classify(scripts, &hist, &txs, keys)
    }
    fn stranger() -> Txid { Txid::from_byte_array([9; 32]) }

    #[test]
    fn a_hash_address_is_hashed_until_something_is_spent_from_it() {
        let (a, b) = (wsh(1), wsh(2));
        let fund_a = tx(&[(stranger(), 0)], &[a.clone()], 1);
        let fund_b = tx(&[(stranger(), 1)], &[b.clone()], 2);
        let scripts = [(0, a.clone()), (1, b.clone())];
        let none = |_: u32| None;
        let r = run(&scripts, &[(&fund_a, 100, &[0]), (&fund_b, 101, &[1])], &none);
        assert!(r.iter().all(|x| x.state == "hashed" && x.spends == 0 && x.txid.is_empty()));
        // address 0 is spent from, paying a stranger; then it is paid AGAIN: that second coin sits behind public keys
        let spend_a = tx(&[(fund_a.compute_txid(), 0)], &[wpkh(7)], 3);
        let again_a = tx(&[(stranger(), 2)], &[a.clone()], 4);
        let r = run(&scripts, &[(&fund_a, 100, &[0]), (&fund_b, 101, &[1]), (&spend_a, 110, &[0]), (&again_a, 120, &[0])], &none);
        assert_eq!((r[0].state, r[0].spends, r[0].height), ("revealed", 1, 110));
        assert_eq!(r[0].txid, spend_a.compute_txid().to_string());
        assert_eq!(r[1].state, "hashed", "another address's spend says nothing about this one");
    }

    #[test]
    fn a_spend_still_in_the_mempool_has_already_published_the_keys() {
        let a = wpkh(3);
        let fund = tx(&[(stranger(), 0)], &[a.clone(), a.clone()], 1);
        let spend = tx(&[(fund.compute_txid(), 0)], &[wpkh(8)], 2);
        let r = run(&[(0, a)], &[(&fund, 50, &[0]), (&spend, 0, &[0])], &|_| None);
        assert_eq!((r[0].state, r[0].height), ("revealed", 0));
    }

    #[test]
    fn the_first_spend_in_a_block_is_named_before_a_later_or_unconfirmed_one() {
        let a = wsh(4);
        let fund = tx(&[(stranger(), 0)], &[a.clone(), a.clone(), a.clone()], 1);
        let (s1, s2, s3) = (tx(&[(fund.compute_txid(), 0)], &[wpkh(1)], 2), tx(&[(fund.compute_txid(), 1)], &[wpkh(1)], 3), tx(&[(fund.compute_txid(), 2)], &[wpkh(1)], 4));
        let r = run(&[(5, a)], &[(&fund, 10, &[5]), (&s3, 0, &[5]), (&s2, 30, &[5]), (&s1, 20, &[5])], &|_| None);
        assert_eq!((r[0].spends, r[0].height, r[0].txid.clone()), (3, 20, s1.compute_txid().to_string()));
    }

    #[test]
    fn a_taproot_key_is_public_from_the_first_payment_spent_or_not() {
        let t = tr(5);
        let fund = tx(&[(stranger(), 0)], &[t.clone()], 1);
        let r = run(&[(0, t)], &[(&fund, 77, &[0])], &|_| None);
        assert_eq!((r[0].script, r[0].state, r[0].height, r[0].spends), ("p2tr", "output", 77, 0));
        assert_eq!(r[0].txid, fund.compute_txid().to_string());
    }

    #[test]
    fn an_unknown_witness_version_is_not_guessed() {
        let mut b = vec![0x52, 0x20]; b.extend([1u8; 32]);
        let s = ScriptBuf::from_bytes(b);
        let fund = tx(&[(stranger(), 0)], &[s.clone()], 1);
        assert_eq!(run(&[(0, s)], &[(&fund, 5, &[0])], &|_| None)[0].state, "unknown");
    }

    #[test]
    fn a_key_shared_between_addresses_is_counted_at_the_unspent_one_but_does_not_open_it() {
        // a mixed vault: key "card" is the same at every address, keys x0/x1 differ
        let (a, b) = (wsh(1), wsh(2));
        let fund_a = tx(&[(stranger(), 0)], &[a.clone()], 1);
        let fund_b = tx(&[(stranger(), 1)], &[b.clone()], 2);
        let spend_a = tx(&[(fund_a.compute_txid(), 0)], &[wpkh(7)], 3);
        let keys = |i: u32| Some(vec!["card".to_string(), format!("x{i}")]);
        let r = run(&[(0, a), (1, b)], &[(&fund_a, 100, &[0]), (&fund_b, 101, &[1]), (&spend_a, 110, &[0])], &keys);
        assert_eq!((r[0].state, r[0].keys_seen), ("revealed", None));
        assert_eq!((r[1].state, r[1].keys_seen), ("hashed", Some(1)));
    }

    #[test]
    fn script_kinds_are_read_off_the_script() {
        assert_eq!(script_kind(&wsh(1)), "p2wsh"); assert_eq!(script_kind(&wpkh(1)), "p2wpkh"); assert_eq!(script_kind(&tr(1)), "p2tr");
        assert_eq!(script_kind(&ScriptBuf::new_p2sh(&bitcoin::ScriptHash::from_byte_array([1; 20]))), "p2sh");
        assert_eq!(script_kind(&ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array([1; 20]))), "p2pkh");
    }
}
