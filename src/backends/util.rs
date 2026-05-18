//! Backend-shared utilities — image format sniffing + minimal base64
//! codec. Kept dep-free so the runtime stays small and these helpers can
//! be reused by the CLI layer to normalize local file paths into
//! `data:` URLs before adapters see them.

/// Sniff the image file extension from magic bytes. Falls back to png
/// when unrecognized.
pub fn sniff_image_ext(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 3 && &bytes[..3] == b"\xff\xd8\xff" {
        "jpg"
    } else if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        "png"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        "gif"
    } else {
        "png"
    }
}

/// Map a sniffed image extension to its MIME type for `data:` URLs.
pub fn ext_to_mime(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/png",
    }
}

/// Minimal base64 decoder (no external dep). Handles the standard
/// alphabet with optional `=` padding.
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0u8;
    for c in s.bytes() {
        let v: u8 = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            other => return Err(format!("invalid base64 char {:#02x}", other)),
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Minimal base64 encoder (no external dep). Standard alphabet with
/// `=` padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push('=');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_png() {
        assert_eq!(sniff_image_ext(b"\x89PNG\r\n\x1a\n....."), "png");
    }

    #[test]
    fn sniff_jpeg() {
        assert_eq!(sniff_image_ext(b"\xff\xd8\xff....."), "jpg");
    }

    #[test]
    fn sniff_webp() {
        assert_eq!(sniff_image_ext(b"RIFF\0\0\0\0WEBP...."), "webp");
    }

    #[test]
    fn base64_roundtrip() {
        for sample in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
        ] {
            let encoded = base64_encode(sample);
            let decoded = base64_decode(&encoded).unwrap();
            assert_eq!(decoded, sample, "roundtrip failed for {:?}", sample);
        }
    }

    #[test]
    fn ext_mime_mapping() {
        assert_eq!(ext_to_mime("png"), "image/png");
        assert_eq!(ext_to_mime("jpg"), "image/jpeg");
        assert_eq!(ext_to_mime("jpeg"), "image/jpeg");
        assert_eq!(ext_to_mime("webp"), "image/webp");
        assert_eq!(ext_to_mime("gif"), "image/gif");
        assert_eq!(ext_to_mime("unknown"), "image/png");
    }
}
