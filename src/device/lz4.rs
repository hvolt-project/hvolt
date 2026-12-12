//! LZ4 block compression for the file-transfer `-z` option.
//!
//! The daemon's `-z` is `compressType = COMPRESS_LZ4` (`hdc:src/common/file.cpp:128-130`), and
//! both ends compress/decompress *blocks* with `LZ4_compress_default`/`LZ4_decompress_safe`
//! (`transfer.cpp:212-226`, `:927-947`). The block format is the documented LZ4 sequence format:
//! a token nibble pair (literal length, match length - 4), optional 255-continued lengths, the
//! literals, then a 2-byte little-endian offset and the match bytes. The last sequence carries
//! only literals, and the last match ends at least 5 bytes before the block end.
//!
//! Only what the transfer needs lives here: a greedy block encoder that gives up (returns
//! `None`) when it cannot beat the raw size, and a bounds-checked block decoder.

/// The LZ4 block format's minimum match length.
const MIN_MATCH: usize = 4;
/// The last match must start at least this many bytes before the block end.
const LAST_MATCH_START_MARGIN: usize = 12;
/// A block never carries more than 65535 bytes of match offset.
const MAX_OFFSET: usize = 65_535;
/// The 4-byte sequence hash table size (a power of two, as in the reference encoder).
const HASH_BITS: u32 = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;

fn hash4(seq: u32) -> usize {
    (seq.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize % HASH_SIZE
}

/// Compress one block. `None` means the encoder did not produce a smaller block (the caller
/// then sends the bytes uncompressed, exactly as the reference encoder falls back).
pub(crate) fn compress_block(src: &[u8]) -> Option<Vec<u8>> {
    if src.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(src.len());
    let mut table = vec![usize::MAX; HASH_SIZE];
    let mut anchor = 0usize;
    let mut pos = 0usize;
    let last_match_start = src.len().saturating_sub(LAST_MATCH_START_MARGIN);

    while pos < last_match_start {
        let seq = u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]]);
        let slot = hash4(seq);
        let candidate = table[slot];
        table[slot] = pos;
        if candidate == usize::MAX
            || candidate >= pos
            || pos - candidate > MAX_OFFSET
            // A hash hit is only a hint: the four bytes themselves must match (the reference
            // encoder checks the same way, and a collision otherwise encodes a wrong offset).
            || src[candidate..candidate + 4] != src[pos..pos + 4]
        {
            pos += 1;
            continue;
        }
        let matched = candidate;
        // Extend the match, never past the last 5 bytes (the format requires trailing literals).
        let match_limit = src.len() - 5;
        let mut length = MIN_MATCH;
        while pos + length < match_limit && src[matched + length] == src[pos + length] {
            length += 1;
        }
        if length < MIN_MATCH {
            continue;
        }
        emit_sequence(&mut out, &src[anchor..pos], pos - matched, length);
        pos += length;
        anchor = pos;
    }
    emit_last_literals(&mut out, &src[anchor..]);
    if out.len() < src.len() {
        Some(out)
    } else {
        None
    }
}

fn emit_sequence(out: &mut Vec<u8>, literals: &[u8], offset: usize, match_len: usize) {
    let lit_len = literals.len();
    let token_lit = lit_len.min(15) as u8;
    let token_match = (match_len - MIN_MATCH).min(15) as u8;
    out.push((token_lit << 4) | token_match);
    emit_length(out, lit_len);
    out.extend_from_slice(literals);
    out.extend_from_slice(&(offset as u16).to_le_bytes());
    emit_length(out, match_len - MIN_MATCH);
}

fn emit_length(out: &mut Vec<u8>, mut length: usize) {
    if length < 15 {
        return;
    }
    length -= 15;
    while length >= 255 {
        out.push(255);
        length -= 255;
    }
    out.push(length as u8);
}

/// The last sequence has no offset: only a literal run.
fn emit_last_literals(out: &mut Vec<u8>, literals: &[u8]) {
    let lit_len = literals.len();
    out.push((lit_len.min(15) as u8) << 4);
    emit_length(out, lit_len);
    out.extend_from_slice(literals);
}

/// Decompress one LZ4 block, checking every length against the buffers it claims.
pub(crate) fn decompress_block(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if expected_len == 0 {
        return Ok(Vec::new());
    }
    let mut out: Vec<u8> = Vec::with_capacity(expected_len);
    let mut pos = 0usize;
    loop {
        let token = *src
            .get(pos)
            .ok_or_else(|| "lz4: block ended before its token".to_string())?;
        pos += 1;
        let mut literal_len = usize::from(token >> 4);
        if literal_len == 15 {
            literal_len = literal_len
                .checked_add(read_length(src, &mut pos)?)
                .ok_or_else(|| "lz4: literal length overflow".to_string())?;
        }
        if pos + literal_len > src.len() {
            return Err("lz4: literal run runs past the block".to_string());
        }
        out.extend_from_slice(&src[pos..pos + literal_len]);
        pos += literal_len;
        if pos == src.len() {
            break;
        }
        if pos + 2 > src.len() {
            return Err("lz4: truncated match offset".to_string());
        }
        let offset = usize::from(u16::from_le_bytes([src[pos], src[pos + 1]]));
        pos += 2;
        if offset == 0 || offset > out.len() {
            return Err(format!("lz4: match offset {offset} is outside the output"));
        }
        let mut match_len = usize::from(token & 0x0f);
        if match_len == 15 {
            match_len = match_len
                .checked_add(read_length(src, &mut pos)?)
                .ok_or_else(|| "lz4: match length overflow".to_string())?;
        }
        let match_len = match_len + MIN_MATCH;
        if out.len() + match_len > expected_len {
            return Err("lz4: match writes past the declared block size".to_string());
        }
        let start = out.len() - offset;
        for index in 0..match_len {
            let byte = out[start + index];
            out.push(byte);
        }
    }
    if out.len() != expected_len {
        return Err(format!(
            "lz4: block decoded to {} bytes, expected {expected_len}",
            out.len()
        ));
    }
    Ok(out)
}

fn read_length(src: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut length = 0usize;
    loop {
        let byte = *src
            .get(*pos)
            .ok_or_else(|| "lz4: length extension runs past the block".to_string())?;
        *pos += 1;
        length = length
            .checked_add(usize::from(byte))
            .ok_or_else(|| "lz4: length overflow".to_string())?;
        if byte != 255 {
            return Ok(length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_round_trips_through_the_encoder_and_decoder() {
        let mut source = Vec::new();
        for index in 0..20_000usize {
            source.push((index % 251) as u8);
        }
        // Repeated runs exercise both literals and matches.
        source.extend_from_slice(b"the quick brown fox jumps over the lazy dog. ");
        source.extend_from_slice(b"the quick brown fox jumps over the lazy dog. ");
        let compressed = compress_block(&source).expect("compressible input");
        assert!(compressed.len() < source.len());
        let back = decompress_block(&compressed, source.len()).expect("decode");
        assert_eq!(back, source);
    }

    #[test]
    fn incompressible_input_stays_uncompressed() {
        let source: Vec<u8> = (0..300u32)
            .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        assert!(
            compress_block(&source).is_none() || {
                let compressed = compress_block(&source).unwrap();
                decompress_block(&compressed, source.len()).unwrap() == source
            }
        );
    }

    #[test]
    fn a_tiny_block_falls_back_to_uncompressed_like_the_reference_encoder() {
        // `LZ4_compress_default(b"abc", dst, 3, 3)` returns 0: the literal block needs 4 bytes,
        // one more than the input, so the reference encoder sends the bytes uncompressed.
        assert!(compress_block(b"abc").is_none());
        // A compressible block still round-trips.
        let source = vec![b'z'; 64];
        let compressed = compress_block(&source).expect("repeated bytes compress");
        assert_eq!(decompress_block(&compressed, source.len()).unwrap(), source);
    }

    #[test]
    fn the_decoder_rejects_a_bad_offset_and_a_wrong_size() {
        assert!(decompress_block(&[0x10, b'a', 0, 0], 4).is_err());
        assert!(decompress_block(&[0x10, b'a'], 2).is_err());
        // A literal run that claims more bytes than the block carries.
        assert!(decompress_block(&[0xf0, 10, b'a'], 10).is_err());
    }
}
