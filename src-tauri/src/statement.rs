//! A closed custodial wallet, imported from the statement its custodian gave. Wallet of Satoshi wound its custodial
//! wallet down when it moved to self-custody and let each person take their history out as a CSV; that file is the
//! only record of the wallet there will ever be. Its rows are the facts: what came in, what went out, when, at which
//! address or by which invoice — and the two identifiers in it (a bitcoin address, a Lightning payment hash) are
//! what let the moves out of it into today's vaults be linked exactly rather than guessed.
//!
//! Nothing here can be spent. The reading is proved by the closing balance: a closed wallet ends at zero, and only one
//! reading of the fee column gets there (a DEBIT's fee was charged on top of its amount; a CREDIT's fee is what the
//! sender paid, and was not deducted). The reconciliation is shown, never assumed.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type R<T> = Result<T, String>;

/// One row of the statement, as kept in the vault. Everything is derived from the file's own columns, nothing added.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Row {
    /// sha256 of the row's own columns: the same row in a later export is the same id
    pub id: String,
    pub time: u32,
    /// signed sats: +amount for a credit, −(amount + fee) for a debit
    pub net: i64,
    pub fee: u64,
    pub credit: bool,
    /// "lightning" or "chain"
    pub layer: String,
    /// chain rows: the address paid to or received at, lower-cased
    #[serde(default)] pub address: String,
    /// lightning rows: the invoice's payment hash, hex — the identifier the other end of the payment also knows
    #[serde(default)] pub hash: String,
    #[serde(default)] pub memo: String,
    /// received through the custodian's point of sale: a sale, i.e. income
    #[serde(default)] pub pos: bool,
    /// "income" (a sale, a reward) · "received" · "paid"
    pub kind: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Statement {
    pub source: String,
    pub rows: Vec<Row>,
    pub credits: u64,
    pub debits: u64,
    /// fees charged on debits — the ones that left the balance
    pub fees: u64,
    /// what the rows add up to: a closed wallet's is zero or dust
    pub closes_at: i64,
    pub imported: u64,
}

/// What the person is shown before anything is saved.
#[derive(Serialize, Debug)]
pub struct Preview {
    pub source: String,
    pub rows: usize,
    pub lightning: usize,
    pub chain: usize,
    pub pos: usize,
    pub rewards: usize,
    pub first: u32,
    pub last: u32,
    pub credits: u64,
    pub debits: u64,
    pub fees: u64,
    pub closes_at: i64,
    /// balance after each row, oldest first, for the sketch
    pub series: Vec<(u32, i64)>,
}

// ---------- the CSV ----------
/// RFC 4180: fields split on commas, quoted fields may hold commas, quotes ("") and newlines.
pub fn csv_rows_pub(text: &str) -> Vec<Vec<String>> { csv_rows(text) }
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') => { if chars.peek() == Some(&'"') { field.push('"'); chars.next(); } else { quoted = false; } }
            (true, c) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => { row.push(std::mem::take(&mut field)); }
            (false, '\r') => {}
            (false, '\n') => { row.push(std::mem::take(&mut field)); rows.push(std::mem::take(&mut row)); }
            (false, c) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() { row.push(field); rows.push(row); }
    rows
}

/// "0.00000003" → 3, exactly: the string is read digit by digit, never through a float.
pub fn sats(s: &str) -> R<u64> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty() && frac.is_empty() { return Ok(0); }
    if !whole.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) || frac.len() > 8 { return Err(format!("'{s}' is not an amount in BTC")); }
    let w: u64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| format!("'{s}' is too large"))? };
    let f: u64 = if frac.is_empty() { 0 } else { format!("{frac:0<8}").parse().map_err(|_| format!("'{s}' is not an amount"))? };
    w.checked_mul(100_000_000).and_then(|x| x.checked_add(f)).ok_or_else(|| format!("'{s}' is too large"))
}

/// "2026-05-27T10:43:31.897Z" → unix seconds. Days-from-civil (Hinnant); the file is UTC.
fn when(s: &str) -> R<u32> {
    let s = s.trim();
    let bad = || format!("'{s}' is not a date");
    let (date, rest) = s.split_once('T').ok_or_else(bad)?;
    let d: Vec<i64> = date.split('-').map(|x| x.parse::<i64>().map_err(|_| bad())).collect::<R<_>>()?;
    let t: Vec<i64> = rest.trim_end_matches('Z').split(':').take(3).map(|x| x.split('.').next().unwrap_or("0").parse::<i64>().map_err(|_| bad())).collect::<R<_>>()?;
    if d.len() != 3 || t.len() != 3 { return Err(bad()); }
    let (y, m, day) = (if d[1] <= 2 { d[0] - 1 } else { d[0] }, d[1], d[2]);
    let era = y.div_euclid(400); let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok(((era * 146097 + doe - 719468) * 86400 + t[0] * 3600 + t[1] * 60 + t[2]) as u32)
}

// ---------- the invoice ----------
/// The payment hash inside a bolt11 invoice: tagged field `p`, 52 five-bit groups. Only the hash is read; the
/// invoice's amount and description are the row's own columns already.
pub fn payment_hash(invoice: &str) -> Option<String> {
    use bech32::primitives::decode::CheckedHrpstring;
    use bech32::Bech32;
    let inv = invoice.trim().to_lowercase();
    if !inv.starts_with("lnbc") { return None; }
    let parsed = CheckedHrpstring::new::<Bech32>(&inv).ok()?;
    let d: Vec<u8> = parsed.fe32_iter::<std::iter::Empty<u8>>().map(|f| f.to_u8()).collect();
    if d.len() < 7 { return None; }
    let mut i = 7;   // after the 35-bit timestamp
    while i + 3 <= d.len() {
        let (tag, len) = (d[i], (d[i + 1] as usize) * 32 + d[i + 2] as usize);
        let vals = d.get(i + 3..i + 3 + len)?;
        if tag == 1 && len == 52 {
            let mut bits = 0u128; let mut out = Vec::with_capacity(32); let mut n = 0;
            for &v in vals { bits = (bits << 5) | v as u128; n += 5; while n >= 8 { n -= 8; out.push(((bits >> n) & 0xff) as u8); } }
            out.truncate(32);
            return Some(hex::encode(out));
        }
        i += 3 + len;
    }
    None
}

// ---------- the reading ----------
const HEADER: [&str; 8] = ["utcDate", "type", "currency", "amount", "fees", "address", "description", "pointOfSale"];

pub fn parse(text: &str) -> R<Statement> {
    let text = text.trim_start_matches('\u{feff}');
    let mut rows = csv_rows(text).into_iter().filter(|r| r.iter().any(|f| !f.trim().is_empty()));
    let head: Vec<String> = rows.next().ok_or("the file is empty")?.iter().map(|h| h.trim().to_string()).collect();
    if head != HEADER {
        return Err(format!("this is not a Wallet of Satoshi statement: expected the columns {}, found {}", HEADER.join(", "), head.join(", ")));
    }
    let mut out = Vec::new();
    for (n, r) in rows.enumerate() {
        if r.len() != 8 { return Err(format!("row {} has {} columns, not 8", n + 2, r.len())); }
        let (date, kind, ccy, amount, fees, address, memo, pos) = (&r[0], r[1].trim(), r[2].trim(), &r[3], &r[4], r[5].trim(), r[6].trim(), r[7].trim());
        let credit = match kind { "CREDIT" => true, "DEBIT" => false, other => return Err(format!("row {}: '{other}' is neither CREDIT nor DEBIT", n + 2)) };
        let layer = match ccy { "LIGHTNING" => "lightning", "BTC" => "chain", other => return Err(format!("row {}: '{other}' is neither LIGHTNING nor BTC", n + 2)) };
        let (amt, fee) = (sats(amount)?, sats(fees)?);
        let time = when(date)?;
        let pos = pos.eq_ignore_ascii_case("true");
        let reward = memo.to_lowercase().contains("referral reward");
        let id = hex::encode(Sha256::digest(format!("{}|{}|{}|{}|{}|{}|{}", date.trim(), kind, ccy, amount.trim(), fees.trim(), address, memo).as_bytes()));
        out.push(Row {
            id, time, credit, layer: layer.into(),
            net: if credit { amt as i64 } else { -((amt + fee) as i64) },
            fee: if credit { 0 } else { fee },
            address: if layer == "chain" { address.to_lowercase() } else { String::new() },
            hash: if layer == "lightning" { payment_hash(address).unwrap_or_default() } else { String::new() },
            memo: memo.to_string(), pos,
            kind: if credit && (pos || reward) { "income" } else if credit { "received" } else { "paid" }.into(),
        });
    }
    if out.is_empty() { return Err("the statement has no rows".into()); }
    out.sort_by_key(|r| (r.time, r.id.clone()));
    let credits = out.iter().filter(|r| r.credit).map(|r| r.net as u64).sum();
    let debits = out.iter().filter(|r| !r.credit).map(|r| (-r.net) as u64 - r.fee).sum();
    let fees = out.iter().map(|r| r.fee).sum();
    let closes_at = out.iter().map(|r| r.net).sum();
    Ok(Statement { source: "Wallet of Satoshi".into(), rows: out, credits, debits, fees, closes_at, imported: 0 })
}

// ---------- any other statement: the person says which column is which ----------
/// Which column of someone else's CSV is which. Columns are counted from 0 in the file's own order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Map {
    pub date: usize,
    pub amount: usize,
    #[serde(default)] pub fee: Option<usize>,
    /// a column that says in or out; without one, the sign of the amount says it
    #[serde(default)] pub direction: Option<usize>,
    #[serde(default)] pub memo: Option<usize>,
    #[serde(default)] pub address: Option<usize>,
    /// "sats" (whole numbers) or "btc" (decimals, up to eight places)
    pub unit: String,
    /// true when an outgoing amount already has its fee inside it
    #[serde(default)] pub fee_in_amount: bool,
    /// what to call where it came from
    #[serde(default)] pub source: String,
}
/// What a file holds, for the person to map: its headings, its first rows, and a first guess from the headings.
#[derive(Debug, Serialize)]
pub struct Columns { pub known: bool, pub head: Vec<String>, pub sample: Vec<Vec<String>>, pub rows: usize, pub guess: Option<Map> }

pub fn columns(text: &str) -> R<Columns> {
    let text = text.trim_start_matches('\u{feff}');
    let mut rows = csv_rows(text).into_iter().filter(|r| r.iter().any(|f| !f.trim().is_empty()));
    let head: Vec<String> = rows.next().ok_or("the file is empty")?.iter().map(|h| h.trim().to_string()).collect();
    let body: Vec<Vec<String>> = rows.collect();
    let known = head == HEADER;
    let low: Vec<String> = head.iter().map(|h| h.to_lowercase()).collect();
    let find = |words: &[&str]| low.iter().position(|h| words.iter().any(|w| h.contains(w)));
    let fee = find(&["fee"]);
    let amount = low.iter().enumerate().position(|(i, h)| Some(i) != fee && ["amount", "value", "sats", "quantity", "btc"].iter().any(|w| h.contains(w)));
    let guess = match (find(&["date", "time", "when"]), amount) {
        (Some(date), Some(amount)) => {
            let decimals = body.iter().take(50).any(|r| r.get(amount).map(|v| v.contains('.')).unwrap_or(false));
            Some(Map { date, amount, fee, direction: find(&["type", "direction", "side", "kind"]), memo: find(&["description", "memo", "note", "label", "comment"]),
                address: find(&["address", "invoice", "destination", "recipient"]), unit: if low[amount].contains("sat") || !decimals { "sats".into() } else { "btc".into() }, fee_in_amount: false, source: String::new() })
        }
        _ => None,
    };
    Ok(Columns { known, head, sample: body.iter().take(5).cloned().collect(), rows: body.len(), guess })
}

/// An amount as (negative?, sats). "sats": whole numbers, thousands separators allowed. "btc": read digit by digit.
fn amount_in(s: &str, unit: &str) -> R<(bool, u64)> {
    let t: String = s.trim().chars().filter(|c| !c.is_whitespace() && *c != ',' && *c != '_').collect();
    let (neg, t) = match t.strip_prefix('-').or_else(|| t.strip_prefix('\u{2212}')) { Some(r) => (true, r.to_string()), None => (false, t.trim_start_matches('+').to_string()) };
    if t.is_empty() { return Ok((false, 0)); }
    let n = if unit == "btc" { sats(&t)? } else {
        let whole = t.strip_suffix(".0").or_else(|| t.strip_suffix(".00")).unwrap_or(&t);
        if !whole.chars().all(|c| c.is_ascii_digit()) { return Err(format!("'{}' is not a whole number of sats", s.trim())); }
        whole.parse::<u64>().map_err(|_| format!("'{}' is too large", s.trim()))?
    };
    Ok((neg, n))
}
/// A date as unix seconds: 2024-03-01, 2024-03-01 10:20:30, 2024-03-01T10:20:30.5Z, with +10:00 or -0500 after it,
/// or a count of seconds or milliseconds. A date written day/month/year or month/day/year is refused: the two cannot
/// be told apart, and a guess would put payments in the wrong year's report.
fn when_any(s: &str) -> R<u32> {
    let t = s.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        let n: u64 = t.parse().map_err(|_| format!("'{t}' is not a date"))?;
        let secs = if t.len() >= 12 { n / 1000 } else { n };
        if (1_230_000_000..4_000_000_000).contains(&secs) { return Ok(secs as u32); }
        return Err(format!("'{t}' is not a date"));
    }
    let bad = || format!("'{t}' is not a date this can read: write dates as YYYY-MM-DD, with an optional time");
    if t.len() < 10 || t.as_bytes()[4] != b'-' || t.as_bytes()[7] != b'-' { return Err(bad()); }
    let (date, rest) = t.split_at(10);
    let rest = rest.trim_start_matches(|c| c == 'T' || c == ' ').trim();
    // an offset from UTC at the end, if any
    let (clock, offset) = if let Some(c) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix(" UTC")) { (c.trim(), 0i64) } else if let Some(i) = rest.rfind(|c| c == '+' || c == '-') {
        let (c, o) = rest.split_at(i); let digits: String = o[1..].chars().filter(|x| x.is_ascii_digit()).collect();
        if digits.len() != 4 && digits.len() != 2 { return Err(bad()); }
        let (h, m) = (digits[..2].parse::<i64>().map_err(|_| bad())?, if digits.len() == 4 { digits[2..].parse::<i64>().map_err(|_| bad())? } else { 0 });
        (c.trim(), (h * 3600 + m * 60) * if o.starts_with('-') { -1 } else { 1 })
    } else { (rest, 0) };
    let clock = if clock.is_empty() { "00:00:00".to_string() } else if clock.matches(':').count() == 1 { format!("{clock}:00") } else { clock.to_string() };
    let utc = when(&format!("{date}T{clock}Z")).map_err(|_| bad())? as i64 - offset;
    u32::try_from(utc).map_err(|_| bad())
}
pub fn parse_mapped(text: &str, m: &Map) -> R<Statement> {
    if m.unit != "sats" && m.unit != "btc" { return Err("say whether the amounts are in sats or in BTC".into()); }
    let text = text.trim_start_matches('\u{feff}');
    let mut rows = csv_rows(text).into_iter().filter(|r| r.iter().any(|f| !f.trim().is_empty()));
    let head = rows.next().ok_or("the file is empty")?;
    let cols = [Some(m.date), Some(m.amount), m.fee, m.direction, m.memo, m.address];
    if let Some(c) = cols.iter().flatten().find(|c| **c >= head.len()) { return Err(format!("the file has {} columns, and column {} was asked for", head.len(), c + 1)); }
    if m.date == m.amount { return Err("the date and the amount cannot be the same column".into()); }
    let source = if m.source.trim().is_empty() { "Statement".to_string() } else { m.source.trim().chars().take(60).collect() };
    let mut out = Vec::new();
    for (n, r) in rows.enumerate() {
        let line = n + 2;
        let cell = |c: usize| r.get(c).map(|s| s.trim()).unwrap_or("");
        let at = |e: String| format!("row {line}: {e}");
        let time = when_any(cell(m.date)).map_err(at)?;
        let (neg, amt) = amount_in(cell(m.amount), &m.unit).map_err(at)?;
        let fee = match m.fee { Some(c) => amount_in(cell(c), &m.unit).map_err(at)?.1, None => 0 };
        let credit = match m.direction {
            Some(c) => { let w = cell(c).to_lowercase();
                if ["credit", "receive", "deposit", "incoming", "buy", "bought"].iter().any(|k| w.contains(k)) || w == "in" { true }
                else if ["debit", "send", "sent", "withdraw", "outgoing", "sell", "sold", "payment", "paid", "spend"].iter().any(|k| w.contains(k)) || w == "out" { false }
                else { return Err(at(format!("'{}' does not say whether this came in or went out", cell(c)))); } }
            None => !neg,
        };
        if amt == 0 && fee == 0 { continue; }   // a row that moved nothing
        let address = m.address.map(cell).unwrap_or("");
        let hash = payment_hash(address).unwrap_or_default();
        let memo = m.memo.map(cell).unwrap_or("").to_string();
        // what left the balance: the amount and its fee, unless the amount already has the fee inside it
        let gone = if m.fee_in_amount { amt.max(fee) } else { amt.checked_add(fee).ok_or_else(|| at("the amount is too large".into()))? };
        let id = hex::encode(Sha256::digest(format!("{source}|{}", r.iter().map(|f| f.trim()).collect::<Vec<_>>().join("|")).as_bytes()));
        out.push(Row { id, time, credit, layer: if hash.is_empty() { "chain" } else { "lightning" }.into(),
            net: if credit { amt as i64 } else { -(gone as i64) }, fee: if credit { 0 } else { fee.min(gone) },
            address: if hash.is_empty() { address.to_lowercase() } else { String::new() }, hash, memo, pos: false,
            kind: if credit { "received" } else { "paid" }.into() });
    }
    if out.is_empty() { return Err("the statement has no rows that moved anything".into()); }
    out.sort_by_key(|r| (r.time, r.id.clone()));
    let credits = out.iter().filter(|r| r.credit).map(|r| r.net as u64).sum();
    let debits = out.iter().filter(|r| !r.credit).map(|r| (-r.net) as u64 - r.fee).sum();
    let fees = out.iter().map(|r| r.fee).sum();
    let closes_at = out.iter().map(|r| r.net).sum();
    Ok(Statement { source, rows: out, credits, debits, fees, closes_at, imported: 0 })
}
/// The file as its own format, or as the person mapped it.
pub fn read(text: &str, map: Option<&Map>) -> R<Statement> { match map { Some(m) => parse_mapped(text, m), None => parse(text) } }

pub fn preview(st: &Statement) -> Preview {
    let mut bal = 0i64;
    let series = st.rows.iter().map(|r| { bal += r.net; (r.time, bal) }).collect();
    Preview {
        source: st.source.clone(), rows: st.rows.len(),
        lightning: st.rows.iter().filter(|r| r.layer == "lightning").count(), chain: st.rows.iter().filter(|r| r.layer == "chain").count(),
        pos: st.rows.iter().filter(|r| r.pos).count(), rewards: st.rows.iter().filter(|r| r.kind == "income" && !r.pos).count(),
        first: st.rows.first().map(|r| r.time).unwrap_or(0), last: st.rows.last().map(|r| r.time).unwrap_or(0),
        credits: st.credits, debits: st.debits, fees: st.fees, closes_at: st.closes_at, series,
    }
}

/// A later export of the same wallet: rows already here are left alone, new ones added. Returns how many were new.
pub fn merge(into: &mut Statement, from: Statement) -> usize {
    let have: std::collections::HashSet<String> = into.rows.iter().map(|r| r.id.clone()).collect();
    let new: Vec<Row> = from.rows.into_iter().filter(|r| !have.contains(&r.id)).collect();
    let n = new.len();
    into.rows.extend(new);
    into.rows.sort_by_key(|r| (r.time, r.id.clone()));
    into.credits = into.rows.iter().filter(|r| r.credit).map(|r| r.net as u64).sum();
    into.debits = into.rows.iter().filter(|r| !r.credit).map(|r| (-r.net) as u64 - r.fee).sum();
    into.fees = into.rows.iter().map(|r| r.fee).sum();
    into.closes_at = into.rows.iter().map(|r| r.net).sum();
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../../test/fixtures/statement-sample.csv");

    #[test]
    fn amounts_are_read_exactly_never_through_a_float() {
        assert_eq!(sats("0.00000003").unwrap(), 3);
        assert_eq!(sats("0.0000007").unwrap(), 70);
        assert_eq!(sats("0.00021").unwrap(), 21_000);
        assert_eq!(sats("1").unwrap(), 100_000_000);
        assert_eq!(sats("0").unwrap(), 0);
        assert_eq!(sats("0.29999999").unwrap(), 29_999_999, "the float reading of this is 29999998.99…");
        assert!(sats("0.123456789").is_err() && sats("abc").is_err());
    }

    #[test]
    fn the_date_is_utc_to_the_second() {
        assert_eq!(when("2026-05-27T10:43:31.897Z").unwrap(), 1_779_878_611);
        assert_eq!(when("2023-01-28T09:48:59.944Z").unwrap(), 1_674_899_339);
    }

    #[test]
    fn a_bolt11_gives_its_payment_hash_and_anything_else_gives_none() {
        // BOLT 11's own first test vector (fetched): payment hash 0001020304050607080900010203040506070809000102030405060708090102
        let inv = "lnbc1pvjluezsp5zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygspp5qqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqypqdpl2pkx2ctnv5sxxmmwwd5kgetjypeh2ursdae8g6twvus8g6rfwvs8qun0dfjkxaq9qrsgq357wnc5r2ueh7ck6q93dj32dlqnls087fxdwk8qakdyafkq3yap9us6v52vjjsrvywa6rt52cm9r9zqt8r2t7mlcwspyetp5h2tztugp9lfyql";
        assert_eq!(payment_hash(inv).as_deref(), Some("0001020304050607080900010203040506070809000102030405060708090102"));
        assert_eq!(payment_hash(""), None);
        assert_eq!(payment_hash("bc1qexample"), None);
        assert_eq!(payment_hash("lnbc1notaninvoice"), None);
    }

    #[test]
    fn the_sample_reads_reconciles_and_classifies() {
        let st = parse(FIXTURE).unwrap();
        assert_eq!(st.rows.len(), 9);
        assert_eq!(st.rows.iter().filter(|r| r.layer == "chain").count(), 3);
        // a DEBIT's fee is on top of its amount; a CREDIT's fee is the sender's and not deducted: closes at zero
        assert_eq!(st.closes_at, 0, "{:?}", st.rows.iter().map(|r| r.net).collect::<Vec<_>>());
        let kinds: Vec<&str> = st.rows.iter().map(|r| r.kind.as_str()).collect();
        assert!(kinds.contains(&"income") && kinds.contains(&"received") && kinds.contains(&"paid"));
        let pos = st.rows.iter().find(|r| r.pos).unwrap(); assert_eq!(pos.kind, "income");
        let reward = st.rows.iter().find(|r| r.memo.contains("Referral")).unwrap(); assert_eq!(reward.kind, "income"); assert!(reward.hash.is_empty());
        let chain = st.rows.iter().find(|r| r.layer == "chain" && !r.credit).unwrap();
        assert_eq!(chain.address, chain.address.to_lowercase(), "addresses are normalised"); assert!(chain.address.starts_with("bc1q"));
        assert!(st.rows.iter().filter(|r| r.layer == "lightning" && !r.memo.contains("Referral")).all(|r| r.hash.len() == 64), "every invoice row has its hash");
        assert!(st.rows.windows(2).all(|w| w[0].time <= w[1].time), "oldest first");
        let memo_with_comma = st.rows.iter().find(|r| r.memo.contains(',')).expect("a quoted memo with a comma survives");
        assert!(memo_with_comma.memo.contains("sent: coffee, thanks"));
    }

    #[test]
    fn the_same_file_twice_changes_nothing_and_a_later_export_adds_only_what_is_new() {
        let mut st = parse(FIXTURE).unwrap();
        let again = parse(FIXTURE).unwrap();
        assert_eq!(merge(&mut st, again), 0);
        let mut later = FIXTURE.to_string();
        later.push_str("2026-06-01T00:00:00.000Z,CREDIT,LIGHTNING,0.00000100,0,,late row,false\n");
        assert_eq!(merge(&mut st, parse(&later).unwrap()), 1);
        assert_eq!(st.rows.len(), 10); assert_eq!(st.closes_at, 100);
    }

    /// The real export, named by A2K_STATEMENT: it must close at dust and every invoice row must yield its hash.
    #[test] #[ignore]
    fn the_real_statement_reads_and_closes() {
        let path = match std::env::var("A2K_STATEMENT") { Ok(p) => p, Err(_) => return };
        let st = parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(st.closes_at.abs() <= 100, "closes at {}", st.closes_at);
        let inv = st.rows.iter().filter(|r| r.layer == "lightning" && r.kind != "income").count();
        let hashed = st.rows.iter().filter(|r| r.layer == "lightning" && r.hash.len() == 64).count();
        assert!(hashed >= inv, "{hashed} hashes for {inv} invoice rows");
        eprintln!("rows {} · chain {} · lightning {} · hashes {} · closes at {} · credits {} debits {} fees {}", st.rows.len(), st.rows.iter().filter(|r| r.layer == "chain").count(), st.rows.len() - st.rows.iter().filter(|r| r.layer == "chain").count(), hashed, st.closes_at, st.credits, st.debits, st.fees);
    }

    #[test]
    fn a_file_of_another_shape_is_refused_by_name() {
        let e = parse("date,amount\n2026-01-01,1\n").unwrap_err();
        assert!(e.contains("not a Wallet of Satoshi statement") && e.contains("utcDate"), "{e}");
        assert!(parse("").is_err());
    }

    #[test]
    fn a_mapped_statement_is_read_as_the_person_said() {
        let csv = "When,Side,Amount (BTC),Fee (BTC),Note,To\n2024-03-01 10:00:00,Deposit,0.00100000,,first,\n2024-03-02T09:30:00+10:00,Withdrawal,0.00040000,0.00000500,\"rent, March\",bc1qEXAMPLE\n2024-03-03,Deposit,0,0,nothing,\n";
        let c = columns(csv).unwrap();
        assert!(!c.known); assert_eq!(c.rows, 3); assert_eq!(c.head[2], "Amount (BTC)");
        let g = c.guess.unwrap();
        assert_eq!((g.date, g.amount, g.fee, g.direction, g.memo, g.unit.as_str()), (0, 2, Some(3), Some(1), Some(4), "btc"));
        let st = parse_mapped(csv, &Map { address: Some(5), source: "Example Exchange".into(), ..g }).unwrap();
        assert_eq!(st.rows.len(), 2, "the row that moved nothing is left out");
        assert_eq!((st.rows[0].net, st.rows[0].credit, st.rows[0].memo.as_str()), (100_000, true, "first"));
        assert_eq!((st.rows[1].net, st.rows[1].fee, st.rows[1].credit), (-40_500, 500, false));
        assert_eq!(st.rows[1].time - st.rows[0].time, 86400 + 23 * 3600 + 1800 - 10 * 3600 - 86400 + 0, "the offset is taken off: 09:30 at +10:00 is 23:30 UTC the day before");
        assert_eq!(st.rows[1].address, "bc1qexample"); assert_eq!(st.rows[1].memo, "rent, March");
        assert_eq!((st.credits, st.debits, st.fees, st.closes_at, st.source.as_str()), (100_000, 40_000, 500, 59_500, "Example Exchange"));
        // the same file read twice gives the same rows, so a later export joins without doubling
        assert_eq!(parse_mapped(csv, &Map { address: Some(5), source: "Example Exchange".into(), ..columns(csv).unwrap().guess.unwrap() }).unwrap().rows[1].id, st.rows[1].id);
    }

    #[test]
    fn signed_amounts_in_sats_need_no_direction_column() {
        let csv = "date,sats,fee\n1709287200,\"25,000\",0\n1709373600000,-10000,150\n";
        let m = Map { date: 0, amount: 1, fee: Some(2), direction: None, memo: None, address: None, unit: "sats".into(), fee_in_amount: false, source: String::new() };
        let st = parse_mapped(csv, &m).unwrap();
        assert_eq!(st.rows.iter().map(|r| r.net).collect::<Vec<_>>(), vec![25_000, -10_150]);
        assert_eq!(st.rows[1].time, 1_709_373_600, "milliseconds are read as milliseconds");
        // the fee already inside the amount: the balance falls by the amount alone
        let inside = parse_mapped(csv, &Map { fee_in_amount: true, ..m.clone() }).unwrap();
        assert_eq!((inside.rows[1].net, inside.rows[1].fee, inside.debits), (-10_000, 150, 9_850));
        assert_eq!(st.source, "Statement");
    }

    #[test]
    fn what_cannot_be_read_is_refused_with_its_row() {
        let m = Map { date: 0, amount: 1, fee: None, direction: None, memo: None, address: None, unit: "sats".into(), fee_in_amount: false, source: String::new() };
        let e = parse_mapped("d,a\n03/04/2024,100\n", &m).unwrap_err();
        assert!(e.starts_with("row 2:") && e.contains("YYYY-MM-DD"), "{e}");
        assert!(parse_mapped("d,a\n2024-03-04,1.5\n", &m).unwrap_err().contains("not a whole number of sats"));
        assert!(parse_mapped("d,a\n2024-03-04,0.123456789\n", &Map { unit: "btc".into(), ..m.clone() }).unwrap_err().contains("row 2"));
        assert!(parse_mapped("d,a,t\n2024-03-04,5,maybe\n", &Map { direction: Some(2), ..m.clone() }).unwrap_err().contains("came in or went out"));
        assert!(parse_mapped("d,a\n2024-03-04,5\n", &Map { fee: Some(9), ..m.clone() }).unwrap_err().contains("column 10"));
        assert!(parse_mapped("d,a\n2024-03-04,5\n", &Map { unit: "usd".into(), ..m.clone() }).is_err());
        assert!(parse_mapped("d,a\n2024-03-04,0\n", &m).unwrap_err().contains("no rows"));
        // Wallet of Satoshi's own file is still known as itself
        assert!(columns("utcDate,type,currency,amount,fees,address,description,pointOfSale\n").unwrap().known);
    }
}
