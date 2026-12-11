//! The editor password (DESIGN.md, Kernel command-line editor, Lockdown).
//!
//! `catnip.toml` holds a PBKDF2-HMAC-SHA256 hash of it, never the
//! password, in the format Python's passlib calls `pbkdf2_sha256`:
//!
//! ```text
//! $pbkdf2-sha256$600000$<salt>$<hash>
//! ```
//!
//! with the salt and the 32-byte hash in passlib's "adapted base64" (the
//! standard alphabet with `.` for `+`, no padding). `catnipctl password`
//! writes one; passlib's `pbkdf2_sha256.hash()` does too.
//!
//! [`Hash::verify`] compares in constant time; [`delay_ms`] is how long
//! the prompt makes the user wait after each wrong guess.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::sha256::Sha256;

/// What the hash string starts with.
pub const SCHEME: &str = "$pbkdf2-sha256$";
/// What `catnipctl password` uses: OWASP's figure for PBKDF2-HMAC-SHA256.
/// About a fifth of a second in the bootloader on a recent machine.
pub const DEFAULT_ITERATIONS: u32 = 600_000;
/// Fewer than this is refused: it would make the hash cheap to crack.
pub const MIN_ITERATIONS: u32 = 1_000;
/// More than this is refused: checking it would take minutes in firmware.
pub const MAX_ITERATIONS: u32 = 10_000_000;
/// Salt sizes the format accepts, in bytes.
const SALT_LEN: core::ops::RangeInclusive<usize> = 8..=64;
/// The longest password the prompt takes, in characters.
pub const MAX_LEN: usize = 128;

/// A parsed password hash.
#[derive(Clone, PartialEq, Eq)]
pub struct Hash {
    pub iterations: u32,
    pub salt: Vec<u8>,
    pub hash: [u8; 32],
}

// Not derived: a hash has no business in a log line.
impl core::fmt::Debug for Hash {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Hash {{ pbkdf2-sha256, {} iterations }}", self.iterations)
    }
}

impl Hash {
    /// The hash of `password` with `salt`.
    #[must_use]
    pub fn new(password: &[u8], salt: &[u8], iterations: u32) -> Self {
        Self { iterations, salt: salt.to_vec(), hash: pbkdf2_sha256(password, salt, iterations) }
    }

    /// Reads `$pbkdf2-sha256$<iterations>$<salt>$<hash>`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let rest = text.strip_prefix(SCHEME).ok_or_else(|| {
            format!("expected a hash starting with `{SCHEME}` (from `catnipctl password`), not the password itself")
        })?;
        let mut parts = rest.split('$');
        let (Some(iterations), Some(salt), Some(hash), None) = (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("expected `{SCHEME}<iterations>$<salt>$<hash>`"));
        };
        let iterations: u32 = iterations
            .parse()
            .ok()
            .filter(|_| !iterations.starts_with(['+', '0']))
            .ok_or_else(|| format!("`{iterations}` is not a number of iterations"))?;
        if !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&iterations) {
            return Err(format!("{iterations} iterations: expected {MIN_ITERATIONS} to {MAX_ITERATIONS}"));
        }
        let salt = ab64_decode(salt).ok_or("the salt is not adapted base64")?;
        if !SALT_LEN.contains(&salt.len()) {
            return Err(format!(
                "a {}-byte salt: expected {} to {} bytes",
                salt.len(),
                SALT_LEN.start(),
                SALT_LEN.end()
            ));
        }
        let hash = ab64_decode(hash).ok_or("the hash is not adapted base64")?;
        let hash: [u8; 32] = hash.try_into().map_err(|_| String::from("the hash is not 32 bytes of SHA-256"))?;
        Ok(Self { iterations, salt, hash })
    }

    /// Whether `password` is the one hashed. Takes as long whatever the
    /// answer, and whichever byte differs.
    #[must_use]
    pub fn verify(&self, password: &[u8]) -> bool {
        let candidate = pbkdf2_sha256(password, &self.salt, self.iterations);
        let diff = candidate.iter().zip(&self.hash).fold(0u8, |acc, (a, b)| acc | (a ^ b));
        // Keep the comparison from being turned into an early exit.
        core::hint::black_box(diff) == 0
    }
}

impl core::fmt::Display for Hash {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{SCHEME}{}${}${}", self.iterations, ab64_encode(&self.salt), ab64_encode(&self.hash))
    }
}

/// Milliseconds the prompt waits after the `failures`-th wrong password in
/// a row: 1 s, 2 s, 4 s… up to 30 s.
#[must_use]
pub fn delay_ms(failures: u32) -> u64 {
    match failures {
        0 => 0,
        n => (1000u64 << (n - 1).min(5)).min(30_000),
    }
}

/// HMAC-SHA256's two keyed states, absorbed once and cloned per use.
#[derive(Clone)]
struct Hmac {
    inner: Sha256,
    outer: Sha256,
}

impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut block = [0u8; 64];
        if key.len() > 64 {
            block[..32].copy_from_slice(&crate::sha256::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut inner = Sha256::default();
        inner.update(&block.map(|b| b ^ 0x36));
        let mut outer = Sha256::default();
        outer.update(&block.map(|b| b ^ 0x5c));
        block.fill(0);
        Self { inner, outer }
    }

    fn mac(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut inner = self.inner.clone();
        for part in parts {
            inner.update(part);
        }
        let mut outer = self.outer.clone();
        outer.update(&inner.finish());
        outer.finish()
    }
}

/// PBKDF2 (RFC 8018) with HMAC-SHA256, one 32-byte block of output.
#[must_use]
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let hmac = Hmac::new(password);
    let mut u = hmac.mac(&[salt, &1u32.to_be_bytes()]);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac.mac(&[&u]);
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    out
}

const AB64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789./";

/// passlib's adapted base64: `.` for `+`, no padding.
#[must_use]
pub fn ab64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(char::from(AB64[(n >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

/// The inverse of [`ab64_encode`]; also takes `+` and `=` padding, as
/// standard base64 has them.
#[must_use]
pub fn ab64_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let value = match c {
            b'+' => 62,
            _ => AB64.iter().position(|&a| a == c)? as u32,
        };
        acc = acc << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // A lone trailing character carries no whole byte.
    (bits < 6 && acc & ((1 << bits) - 1) == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hmac_known_answer() {
        // RFC 4231, test case 2.
        let mac = Hmac::new(b"Jefe").mac(&[b"what do ya want ", b"for nothing?"]);
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        // Test case 6: a key longer than a block.
        let mac = Hmac::new(&[0xaa; 131]).mac(&[b"Test Using Larger Than Block-Size Key - Hash Key First"]);
        assert_eq!(hex(&mac), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
    }

    #[test]
    fn pbkdf2_known_answers() {
        // RFC 7914, section 11.
        assert_eq!(
            hex(&pbkdf2_sha256(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 4096)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn passlib_hash() {
        // Python: hashlib.pbkdf2_hmac("sha256", b"hunter2", b"catnip-salt!", 1000),
        // in adapted base64.
        let hash = Hash::new(b"hunter2", b"catnip-salt!", 1000);
        let text = hash.to_string();
        assert_eq!(text, "$pbkdf2-sha256$1000$Y2F0bmlwLXNhbHQh$qKXTpFFtFfs1yWkDDn00IJIuQppbD9Flleye8Rb/C5Y");
        let parsed = Hash::parse(&text).unwrap();
        assert_eq!(parsed, hash);
        assert!(parsed.verify(b"hunter2"));
        assert!(!parsed.verify(b"hunter3"));
        assert!(!parsed.verify(b""));
        assert_eq!(format!("{parsed:?}"), "Hash { pbkdf2-sha256, 1000 iterations }");
    }

    #[test]
    fn passlib_vector() {
        // From passlib's own tests: pbkdf2_sha256 of "password".
        let parsed =
            Hash::parse("$pbkdf2-sha256$1212$4vjV83LKPjQzk31VI4E0Vw$hsYF68OiOUPdDZ1Fg.fJPeq1h/gXXY7acBp9/6c.tmQ")
                .unwrap();
        assert_eq!(parsed.iterations, 1212);
        assert!(parsed.verify(b"password"));
        assert!(!parsed.verify(b"Password"));
    }

    #[test]
    fn refuses_what_is_not_a_hash() {
        let good = Hash::new(b"x", b"12345678", 1000).to_string();
        let salt_and_hash = good.trim_start_matches("$pbkdf2-sha256$1000$");
        for (bad, why) in [
            ("hunter2", "not the password itself"),
            ("$pbkdf2-sha256$1000$abc", "expected `$pbkdf2-sha256$<iterations>"),
            (&format!("$pbkdf2-sha256$999${salt_and_hash}"), "999 iterations"),
            (&format!("$pbkdf2-sha256$01000${salt_and_hash}"), "not a number"),
            (&format!("$pbkdf2-sha256$x${salt_and_hash}"), "not a number"),
            ("$pbkdf2-sha256$1000$YWJj$aGFzaA", "3-byte salt"),
            ("$pbkdf2-sha256$1000$MTIzNDU2Nzg$aGFzaA", "not 32 bytes"),
            ("$pbkdf2-sha256$1000$MTIz*DU2Nzg$aGFzaA", "salt is not adapted base64"),
            (&format!("{good}$more"), "expected `$pbkdf2-sha256$<iterations>"),
        ] {
            let error = Hash::parse(bad).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn base64_round_trips() {
        for len in 0..40 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = ab64_encode(&data);
            assert!(!text.contains(['+', '=']));
            assert_eq!(ab64_decode(&text).as_deref(), Some(&data[..]), "{len}");
        }
        assert_eq!(ab64_decode("YWJj").as_deref(), Some(&b"abc"[..]));
        assert_eq!(ab64_decode("YQ==").as_deref(), Some(&b"a"[..]));
        assert_eq!(ab64_decode("+/+/").unwrap(), ab64_decode("./+/").unwrap());
        assert_eq!(ab64_decode("Y"), None, "a lone character is not a byte");
        assert_eq!(ab64_decode("YR"), None, "leftover bits must be zero");
    }

    #[test]
    fn delays_grow_then_stop() {
        let delays: Vec<u64> = (0..9).map(delay_ms).collect();
        assert_eq!(delays, [0, 1000, 2000, 4000, 8000, 16_000, 30_000, 30_000, 30_000]);
        assert_eq!(delay_ms(u32::MAX), 30_000);
    }

    #[test]
    fn display_is_the_format() {
        let hash = Hash::new(b"pw", &[0xff; 16], 600_000);
        assert_eq!(Hash::parse(&hash.to_string()).unwrap(), hash);
        assert!(hash.to_string().starts_with("$pbkdf2-sha256$600000$"));
    }
}
