//! A CanoKey (canokeys.org): what its own admin applet says with no PIN given, and what its OpenPGP applet does
//! differently from the other makers' — all measured on a CanoKey Canary, firmware 3.1.2, on 2026-12-01:
//!
//!  * maker F1D0 in the OpenPGP AID; the serial there is the device's own (admin READ SN gives the same four bytes);
//!  * the touch policy (D6 / D8) is NOT answered on its own — GET DATA D6 says 6A88 — and is read from the
//!    application data (6E → 73) instead (`cards::uif`);
//!  * policy 02 is permanent: every later write to it, the same value included, is refused with 6985; TERMINATE DF +
//!    ACTIVATE FILE takes it back to the factory, policy and all;
//!  * a signature left untouched ends with 6600 after 30 s, and the key PIN is still verified afterwards;
//!  * signatures come back as r‖s in 64 bytes; key import takes the scalar with its public point;
//!  * the certificate object (7F21) holds 1152 bytes and is written by command chaining (firmware 3.1.0 and newer);
//!  * there are NO private data objects: 0101, 0103 and 0104 answer 6A88, and 0102 is the maker's own "touch cache
//!    time" in seconds (one byte, 00 at the factory). So this key cannot keep the secret that locks a seal share or
//!    opens the app (`Maker::keeps_secret`), and its touch only counts as set up here while that byte is 00;
//!  * GENERATE wants the admin PIN (6982 without it), whatever the maker's protocol page says.
//!
//! From the maker's documentation, not measured here: held to a phone (NFC) the key asks for no touch at all, and
//! the retail models (Canary, Pigeon) keep their keys in a certified secure chip while the development boards
//! (STM32, nRF52) do not.
use crate::cards::apdu;
use crate::transport::Wire;

const AID_ADMIN: &[u8] = &[0xF0, 0x00, 0x00, 0x00, 0x00];
const INS_READ_VERSION: u8 = 0x31;   // P1 00 the firmware version, 01 the hardware variant
const INS_READ_CONFIG: u8 = 0x42;
const FEATURE_OPENPGP_NFC: u8 = 0x04;   // byte 5 of the configuration, firmware 3.1.0 and newer
/// The firmware this app's signing was measured on.
pub const PROVEN: &str = "3.1.2";

#[derive(Debug, Clone, PartialEq)]
pub struct Admin {
    pub firmware: String,   // "3.1.2"
    pub variant: String,    // "CanoKey Canary"
    pub nfc: bool,          // OpenPGP can be reached by NFC
}

/// The admin applet's answers that need no PIN. Leaves the ADMIN applet selected: the caller selects OpenPGP again.
pub fn admin(card: &dyn Wire) -> Option<Admin> {
    apdu(card, 0x00, 0xA4, 0x04, 0x00, AID_ADMIN).ok()?;
    let text = |p1: u8| apdu(card, 0x00, INS_READ_VERSION, p1, 0x00, &[]).ok().and_then(|v| String::from_utf8(v).ok()).map(|s| s.trim().to_string()).unwrap_or_default();
    let (firmware, variant) = (firmware_of(&text(0x00)), text(0x01));
    let config = apdu(card, 0x00, INS_READ_CONFIG, 0x00, 0x00, &[]).ok();
    Some(Admin { nfc: nfc_of(&variant, config.as_deref()), firmware, variant })
}

/// The version as the retail firmware says it ("3.1.2"). A development build answers its git description instead
/// ("3.0.0-12-gabcdef-O"); only a leading run of digits and dots is kept, and anything else is shown as nothing.
pub fn firmware_of(answer: &str) -> String {
    let v: String = answer.trim_start_matches('v').chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let v = v.trim_end_matches('.');
    if v.split('.').count() >= 2 && v.split('.').all(|p| !p.is_empty()) { v.to_string() } else { String::new() }
}

/// Whether OpenPGP answers over NFC. Firmware 3.1.0 and newer has a switch for it and says how it is set; older
/// firmware has no switch, and every model sold has an antenna except the Nano boards.
pub fn nfc_of(variant: &str, config: Option<&[u8]>) -> bool {
    match config { Some(c) if c.len() >= 6 => c[5] & FEATURE_OPENPGP_NFC != 0, _ => !variant.to_ascii_lowercase().contains("nano") }
}

/// The form-factor nibble the screens draw: the Canary (USB-C, the model on sale) or any other CanoKey.
pub fn form_of(variant: &str) -> u8 {
    if variant.to_ascii_lowercase().contains("canary") { crate::cards::FORM_CANOKEY_CANARY } else { crate::cards::FORM_CANOKEY }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admin_answers_are_read_as_measured() {
        assert_eq!(firmware_of("3.1.2"), "3.1.2");
        assert_eq!(firmware_of("v3.0.0-12-gabcdef-O"), "3.0.0");
        assert_eq!(firmware_of("a349b268-O"), "", "a bare commit is not a version");
        assert_eq!(firmware_of(""), "");
        // the Canary's factory configuration (measured): LED on, NDEF on, every feature on
        assert!(nfc_of("CanoKey Canary", Some(&[0x01, 0x00, 0x00, 0x01, 0x01, 0x3F])));
        assert!(!nfc_of("CanoKey Canary", Some(&[0x01, 0x00, 0x00, 0x01, 0x01, 0x3B])), "OpenPGP over NFC switched off");
        assert!(nfc_of("CanoKey Pigeon", Some(&[0x01, 0x00, 0x00, 0x01])), "older firmware has no switch");
        assert!(!nfc_of("CanoKey Nano-A (STM32)", None));
        assert_eq!(form_of("CanoKey Canary"), crate::cards::FORM_CANOKEY_CANARY);
        assert_eq!(form_of("CanoKey Pigeon"), crate::cards::FORM_CANOKEY);
        assert_eq!(form_of(""), crate::cards::FORM_CANOKEY);
    }
}
