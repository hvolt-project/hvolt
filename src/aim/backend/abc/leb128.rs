//! LEB128 primitives.
//!
//! The format stores `access_flags`, element counts, string lengths and most of the code
//! metadata as LEB128, so both directions live here and nowhere else.

use super::reader::ParseError;

/// Number of bytes `v` occupies as an unsigned LEB128.
pub(crate) fn uleb128_len(mut v: u32) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// Append `v` as unsigned LEB128.
pub(crate) fn write_uleb128(out: &mut Vec<u8>, v: u32) {
    let mut v = v;
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Number of bytes `v` occupies as a signed LEB128.
pub(crate) fn sleb128_len(v: i32) -> usize {
    let mut v = v;
    let mut n = 1;
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
        if done {
            return n;
        }
        n += 1;
    }
}

/// Append `v` as signed LEB128.
pub(crate) fn write_sleb128(out: &mut Vec<u8>, v: i32) {
    let mut v = v;
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Read an unsigned LEB128, advancing `pos`.
pub(crate) fn read_uleb128(buf: &[u8], pos: &mut usize) -> Result<u32, ParseError> {
    let mut result: u32 = 0;
    let mut shift = 0;
    loop {
        let byte = *buf.get(*pos).ok_or(ParseError::Truncated("uleb128"))?;
        *pos += 1;
        if shift == 28 && byte > 0x0F {
            return Err(ParseError::Malformed("uleb128 overflow"));
        }
        result |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift > 28 {
            return Err(ParseError::Malformed("uleb128 too long"));
        }
    }
}

/// Read a signed LEB128, advancing `pos`.
pub(crate) fn read_sleb128(buf: &[u8], pos: &mut usize) -> Result<i64, ParseError> {
    let mut result: i64 = 0;
    let mut shift = 0;
    loop {
        let byte = *buf.get(*pos).ok_or(ParseError::Truncated("sleb128"))?;
        *pos += 1;
        result |= i64::from(byte & 0x7F) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            if shift < 64 && byte & 0x40 != 0 {
                result |= -1i64 << shift;
            }
            return Ok(result);
        }
        if shift > 63 {
            return Err(ParseError::Malformed("sleb128 too long"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uleb128_roundtrip_and_width() {
        for v in [0u32, 1, 0x7F, 0x80, 0x3FFF, 0x4000, 0x1F_FFFF, 0xFFFF_FFFF] {
            let mut out = Vec::new();
            write_uleb128(&mut out, v);
            assert_eq!(out.len(), uleb128_len(v), "width of {v:#x}");
            let mut pos = 0;
            assert_eq!(read_uleb128(&out, &mut pos).unwrap(), v);
            assert_eq!(pos, out.len());
        }
    }

    #[test]
    fn uleb128_known_encodings() {
        // 0x2001 is the access flag of an annotation class in real samples.
        let mut out = Vec::new();
        write_uleb128(&mut out, 0x2001);
        assert_eq!(out, vec![0x81, 0x40]);
    }

    #[test]
    fn sleb128_roundtrip() {
        for v in [0i32, 1, -1, 63, -64, 64, -65, i32::MIN, i32::MAX] {
            let mut out = Vec::new();
            write_sleb128(&mut out, v);
            let mut pos = 0;
            assert_eq!(read_sleb128(&out, &mut pos).unwrap(), i64::from(v));
            assert_eq!(pos, out.len());
        }
    }

    #[test]
    fn uleb128_truncated_is_an_error() {
        let mut pos = 0;
        assert!(read_uleb128(&[0x80], &mut pos).is_err());
    }
}
