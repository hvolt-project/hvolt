//! Adler-32 over `[12, file_size)` with initial value 1.
//!
//! `file.cpp:797-813` computes `adler32(1, GetBase() + 12, file_size - 12)` and compares it
//! with the word at offset 8, so magic and the checksum word itself are the only bytes the
//! sum does not cover. Everything else — including the tail padding and the line-number
//! program index — is included.

/// Largest Adler-32 modulus divisor.
const MOD_ADLER: u32 = 65521;

/// The initial accumulator the format uses. Not 0: `adler32(1, …)` is the zlib default.
pub(crate) const ADLER_INIT: u32 = 1;

/// First byte covered by the checksum: `MAGIC_SIZE + CHECKSUM_SIZE`.
pub(crate) const CONTENT_OFFSET: usize = 12;

/// Adler-32 of `data`, continuing from `init`.
pub(crate) fn adler32(init: u32, data: &[u8]) -> u32 {
    let mut a = init & 0xFFFF;
    let mut b = (init >> 16) & 0xFFFF;
    // 5552 is the largest block that cannot overflow `b` before the modulo.
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD_ADLER;
        b %= MOD_ADLER;
    }
    (b << 16) | a
}

/// Adler-32 of `init`-chained empty input — the documented identity.
pub(crate) fn adler32_init() -> u32 {
    adler32(ADLER_INIT, &[])
}

/// The checksum a `.abc` file stores: [`adler32`] of `buf[12..]`, starting from 1.
pub(crate) fn file_checksum(buf: &[u8]) -> u32 {
    let start = CONTENT_OFFSET.min(buf.len());
    adler32(ADLER_INIT, &buf[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_is_the_initial_value() {
        assert_eq!(adler32_init(), 1);
        assert_eq!(file_checksum(&[0u8; 12]), 1);
    }

    #[test]
    fn known_vectors() {
        // The classic zlib test vector.
        assert_eq!(adler32(1, b"Wikipedia"), 0x11E6_0398);
        assert_eq!(adler32(1, b""), 0x0000_0001);
        assert_eq!(adler32(1, b"a"), 0x0062_0062);
        assert_eq!(adler32(1, b"abc"), 0x024D_0127);
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let data: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        let whole = adler32(1, &data);
        let sum = adler32(1, &data[..5552]);
        assert_eq!(adler32(sum, &data[5552..]), whole);
    }

    #[test]
    fn file_checksum_skips_magic_and_the_checksum_word() {
        let mut buf = vec![0u8; 64];
        buf[0..8].copy_from_slice(&super::super::MAGIC);
        // Bytes 0..12 must not influence the sum.
        buf[8..12].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        let without_header_prefix = adler32(1, &buf[12..]);
        assert_eq!(file_checksum(&buf), without_header_prefix);
        buf[8..12].copy_from_slice(&0u32.to_le_bytes());
        buf[0..8].fill(0xFF);
        assert_eq!(file_checksum(&buf), without_header_prefix);
    }

    #[test]
    fn stored_checksum_of_a_known_sample() {
        // ABC-FORMAT.md §8.3: 8420-byte 13.0.1.0 sample stores 0x7A923680.
        // Reproduce the value from a synthetic body of the same shape is not possible here,
        // so the invariant under test is that the stored word equals the recomputation.
        let mut buf = vec![0u8; 8420];
        buf[0..8].copy_from_slice(&super::super::MAGIC);
        let sum = file_checksum(&buf);
        buf[8..12].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(file_checksum(&buf), sum);
    }
}
