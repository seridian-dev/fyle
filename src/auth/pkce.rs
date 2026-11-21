//! PKCE (RFC 7636) code verifier and S256 code challenge.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// RFC 7636 unreserved characters: ALPHA / DIGIT / "-" / "." / "_" / "~".
const UNRESERVED: &[u8; 66] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
/// Largest multiple of the alphabet size that fits a byte; bytes at or above it are redrawn.
const ACCEPT_BELOW: usize = (256 / UNRESERVED.len()) * UNRESERVED.len();

/// Shortest verifier allowed by RFC 7636 section 4.1.
pub const MIN_VERIFIER_LEN: usize = 43;
/// Longest verifier allowed by RFC 7636 section 4.1.
pub const MAX_VERIFIER_LEN: usize = 128;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PkceError {
    #[error("PKCE verifier length {0} is outside 43..=128")]
    LengthOutOfRange(usize),
    #[error("system random source unavailable")]
    Entropy,
}

/// Generate a random verifier of `len` characters from the RFC 7636 unreserved set.
pub fn generate_code_verifier(len: usize) -> Result<String, PkceError> {
    if !(MIN_VERIFIER_LEN..=MAX_VERIFIER_LEN).contains(&len) {
        return Err(PkceError::LengthOutOfRange(len));
    }
    let mut out = String::with_capacity(len);
    let mut buf = [0_u8; 64];
    while out.len() < len {
        getrandom::getrandom(&mut buf).map_err(|_| PkceError::Entropy)?;
        for &byte in &buf {
            // Rejection sampling keeps every symbol equally likely.
            if usize::from(byte) < ACCEPT_BELOW && out.len() < len {
                out.push(char::from(UNRESERVED[usize::from(byte) % UNRESERVED.len()]));
            }
        }
    }
    Ok(out)
}

/// S256 challenge: BASE64URL-ENCODE(SHA256(ASCII(verifier))) without padding.
#[must_use]
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    // RFC 7636 Appendix B. (The value in the task brief was a typo; this one
    // is confirmed with an independent SHA-256 computation.)
    const RFC_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const UNRESERVED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

    fn is_unreserved(s: &str) -> bool {
        s.chars().all(|c| UNRESERVED.contains(c))
    }

    #[test]
    fn s256_matches_rfc7636_appendix_b_vector() {
        assert_eq!(s256_challenge(RFC_VERIFIER), RFC_CHALLENGE);
    }

    #[test]
    fn s256_challenge_is_unpadded_base64url_of_32_bytes() {
        let challenge = s256_challenge("any verifier value");
        assert_eq!(challenge.len(), 43);
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+') && !challenge.contains('/'));
    }

    #[test]
    fn generated_verifier_has_requested_length_and_unreserved_charset() {
        for len in [MIN_VERIFIER_LEN, 64, MAX_VERIFIER_LEN] {
            let verifier = generate_code_verifier(len).expect("in range");
            assert_eq!(verifier.chars().count(), len);
            assert!(is_unreserved(&verifier), "bad char in {verifier}");
        }
    }

    #[test]
    fn rejects_lengths_outside_rfc_range() {
        assert_eq!(
            generate_code_verifier(MIN_VERIFIER_LEN - 1),
            Err(PkceError::LengthOutOfRange(42))
        );
        assert_eq!(
            generate_code_verifier(MAX_VERIFIER_LEN + 1),
            Err(PkceError::LengthOutOfRange(129))
        );
        assert_eq!(
            generate_code_verifier(0),
            Err(PkceError::LengthOutOfRange(0))
        );
    }

    #[test]
    fn verifiers_are_not_repeated() {
        let a = generate_code_verifier(64).expect("in range");
        let b = generate_code_verifier(64).expect("in range");
        assert_ne!(a, b);
    }

    #[test]
    fn generated_verifiers_cover_the_whole_alphabet() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            seen.extend(
                generate_code_verifier(MAX_VERIFIER_LEN)
                    .expect("in range")
                    .chars(),
            );
        }
        // 66 symbols; 25,600 draws make a missing symbol astronomically unlikely.
        assert_eq!(seen.len(), UNRESERVED.len());
    }

    #[test]
    fn generated_verifier_challenge_round_trips_through_s256() {
        let verifier = generate_code_verifier(MIN_VERIFIER_LEN).expect("in range");
        assert_eq!(s256_challenge(&verifier).len(), 43);
    }
}
