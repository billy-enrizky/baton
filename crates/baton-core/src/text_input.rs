//! Decodes text files that may come from a Windows editor.
//!
//! Windows PowerShell 5.1 writes UTF-16LE with a BOM by default. A UTF-8-only
//! reader then sees a NUL after every character. This decoder sniffs the BOM:
//! UTF-16LE, UTF-16BE, or UTF-8 with or without a BOM. A UTF-32 BOM is refused
//! because its first two bytes look like UTF-16LE and would decode to garbage.

use anyhow::{bail, Context, Result};
use std::path::Path;

/// Decodes UTF-8, UTF-8 with a BOM, or UTF-16 with a BOM.
pub fn decode(bytes: &[u8]) -> Result<String> {
    if bytes.len() >= 4
        && ((bytes[0] == 0xff && bytes[1] == 0xfe && bytes[2] == 0 && bytes[3] == 0)
            || (bytes[0] == 0 && bytes[1] == 0 && bytes[2] == 0xfe && bytes[3] == 0xff))
    {
        bail!("text is UTF-32; save it as UTF-8 or UTF-16 and try again");
    }
    if bytes.starts_with(&[0xff, 0xfe]) {
        return decode_utf16(&bytes[2..], u16::from_le_bytes);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return decode_utf16(&bytes[2..], u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    String::from_utf8(bytes.to_vec()).context("text is not valid UTF-8")
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Result<String> {
    if !bytes.len().is_multiple_of(2) {
        bail!("UTF-16 text has an odd byte length");
    }
    let (pairs, remainder) = bytes.as_chunks::<2>();
    debug_assert!(remainder.is_empty());
    let units = pairs.iter().map(|pair| unit(*pair)).collect::<Vec<_>>();
    String::from_utf16(&units).context("UTF-16 text has an invalid surrogate")
}

/// Reads one user-supplied text file through [`decode`].
pub fn read(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    decode(&bytes).with_context(|| format!("cannot decode {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, little_endian: bool) -> Vec<u8> {
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        bytes
    }

    #[test]
    fn decodes_utf8_with_and_without_a_bom() {
        assert_eq!(decode("Café\n".as_bytes()).unwrap(), "Café\n");
        let mut with_bom = vec![0xef, 0xbb, 0xbf];
        with_bom.extend_from_slice("Café\n".as_bytes());
        assert_eq!(decode(&with_bom).unwrap(), "Café\n");
    }

    #[test]
    fn decodes_utf16_in_both_byte_orders() {
        assert_eq!(decode(&utf16("Café\n", true)).unwrap(), "Café\n");
        assert_eq!(decode(&utf16("Café\n", false)).unwrap(), "Café\n");
    }

    #[test]
    fn refuses_utf32_odd_utf16_invalid_utf8_and_a_bad_surrogate() {
        let utf32 = vec![0xff, 0xfe, 0, 0, 0x41, 0, 0, 0];
        assert!(decode(&utf32).unwrap_err().to_string().contains("UTF-32"));
        let odd = vec![0xff, 0xfe, 0x41];
        assert!(decode(&odd).unwrap_err().to_string().contains("odd byte"));
        let invalid_utf8 = vec![0xc3, 0x28];
        assert!(decode(&invalid_utf8)
            .unwrap_err()
            .to_string()
            .contains("valid UTF-8"));
        let mut lone_surrogate = vec![0xff, 0xfe];
        lone_surrogate.extend_from_slice(&[0x00, 0xd8]);
        assert!(decode(&lone_surrogate)
            .unwrap_err()
            .to_string()
            .contains("surrogate"));
    }

    #[test]
    fn read_decodes_a_powershell_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("answers.json");
        std::fs::write(&path, utf16("{\"features\":[\"CI\"]}\n", true)).unwrap();

        assert_eq!(read(&path).unwrap(), "{\"features\":[\"CI\"]}\n");
    }
}
