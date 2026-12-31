//! Time-based one-time codes (RFC 6238: SHA-1, 30 seconds, 6 digits) from a base32 secret.
use hmac::{Hmac, Mac};
use sha1::Sha1;

pub fn code(secret: &str, unix_time: u64) -> Option<String> {
    let clean: String = secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_uppercase();
    let clean = clean.trim_end_matches('=');
    let mut padded = clean.to_string();
    while !padded.len().is_multiple_of(8) {
        padded.push('=');
    }
    let key = data_encoding::BASE32.decode(padded.as_bytes()).ok()?;
    let counter = (unix_time / 30).to_be_bytes();
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).ok()?;
    mac.update(&counter);
    let h = mac.finalize().into_bytes();
    let o = (h[19] & 0x0f) as usize;
    let bin = ((h[o] as u32 & 0x7f) << 24)
        | ((h[o + 1] as u32) << 16)
        | ((h[o + 2] as u32) << 8)
        | h[o + 3] as u32;
    Some(format!("{:06}", bin % 1_000_000))
}

/// The 30 seconds that a code belongs to, if they are now or right beside it and after the last
/// ones. Clocks can differ a little.
pub fn step(secret: &str, entered: &str, last: i64) -> Option<i64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs()
        / 30;
    let mut steps = now.saturating_sub(1)..=now + 1;
    let step = steps.find(|step| {
        *step as i64 > last && code(secret, step * 30).is_some_and(|code| code == entered)
    })?;
    Some(step as i64)
}

pub fn now_code(secret: &str) -> Option<String> {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    code(secret, t)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rfc_vector() {
        // RFC 6238 test secret "12345678901234567890" in base32, T=59 -> 287082 (last 6 of 94287082)
        assert_eq!(
            super::code("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59).as_deref(),
            Some("287082")
        );
    }
}
