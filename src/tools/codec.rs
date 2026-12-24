const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(B64_CHARS[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_CHARS[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_CHARS[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_CHARS[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let input: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !input.len().is_multiple_of(4) {
        return Err("invalid base64: length not multiple of 4".into());
    }
    let num_chunks = input.len() / 4;
    let mut out = Vec::with_capacity(num_chunks * 3);
    for (chunk_idx, chunk) in input.chunks(4).enumerate() {
        let is_last = chunk_idx + 1 == num_chunks;
        if chunk[0] == b'=' || chunk[1] == b'=' {
            return Err("invalid base64: unexpected '=' padding".into());
        }
        if !is_last && (chunk[2] == b'=' || chunk[3] == b'=') {
            return Err("invalid base64: mid-stream '=' padding".into());
        }
        if chunk[2] == b'=' && chunk[3] != b'=' {
            return Err("invalid base64: non-trailing '=' padding".into());
        }

        let mut vals = [0u32; 4];
        let mut pad = 0;
        for (i, &b) in chunk.iter().enumerate() {
            vals[i] = match b {
                b'A'..=b'Z' => (b - b'A') as u32,
                b'a'..=b'z' => (b - b'a' + 26) as u32,
                b'0'..=b'9' => (b - b'0' + 52) as u32,
                b'+' => 62,
                b'/' => 63,
                b'=' => { pad += 1; 0 }
                _ => return Err(format!("invalid base64 character: {}", b as char)),
            };
        }
        let triple = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push(((triple >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if pad < 1 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Ok(out)
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(HEX_UPPER[(b >> 4) as usize] as char);
                out.push(HEX_UPPER[(b & 0xf) as usize] as char);
            }
        }
    }
    out
}

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

pub fn url_decode(input: &str) -> Result<String, String> {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("incomplete percent encoding".into());
            }
            let hi = hex_val(bytes[i + 1]).ok_or("invalid hex digit")?;
            let lo = hex_val(bytes[i + 2]).ok_or("invalid hex digit")?;
            out.push((hi << 4) | lo);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| format!("invalid utf-8: {e}"))
}

pub fn hex_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input {
        out.push(HEX_LOWER[(b >> 4) as usize] as char);
        out.push(HEX_LOWER[(b & 0xf) as usize] as char);
    }
    out
}

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

pub fn hex_decode(input: &str) -> Result<Vec<u8>, String> {
    let input: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !input.len().is_multiple_of(2) {
        return Err("hex string must have even length".into());
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    for pair in input.chunks(2) {
        let hi = hex_val(pair[0]).ok_or_else(|| format!("invalid hex digit: {}", pair[0] as char))?;
        let lo = hex_val(pair[1]).ok_or_else(|| format!("invalid hex digit: {}", pair[1] as char))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_valid_inputs_and_ignores_ascii_whitespace() {
        for sample in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            "中文 🦀 rift".as_bytes(),
        ] {
            let enc = base64_encode(sample);
            assert_eq!(base64_decode(&enc).unwrap(), sample);
        }
        assert_eq!(base64_decode("  QU JD\nRA==\t").unwrap(), b"ABCD");
    }

    #[test]
    fn base64_decode_rejects_malformed_padding() {
        for invalid in [
            "====",
            "A===",
            "=AAA",
            "A=AA",
            "==AA",
            "AA=A",
            "AA==BBBB",
            "AAA=BBBB",
            "QUJD=",
            "QUJ",
        ] {
            assert!(
                base64_decode(invalid).is_err(),
                "malformed base64 {invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn url_and_hex_codecs_round_trip() {
        let s = "hello world & 终端=100%";
        let u = url_encode(s);
        assert_eq!(url_decode(&u).unwrap(), s);
        assert!(url_decode("%2").is_err());

        let h = hex_encode(b"\x00\xab\xff");
        assert_eq!(h, "00abff");
        assert_eq!(hex_decode("00 AB ff").unwrap(), vec![0x00, 0xab, 0xff]);
        assert!(hex_decode("abc").is_err());
    }
}
