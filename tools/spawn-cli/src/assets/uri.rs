//! glTF URI handling: `data:` URIs (base64) and percent-encoded relative paths.
//!
//! Hand-written instead of pulling `base64`/`urlencoding` (not approved): both
//! are a few dozen lines and only run on cook-time input.

/// A decoded glTF `uri` value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GltfUri {
    /// Embedded bytes from a `data:[<mime>][;base64],<payload>` URI.
    Data(Vec<u8>),
    /// A relative reference to a file next to the glTF, percent-decoded.
    Relative(String),
}

/// Parses `uri`. `max_bytes` bounds the decoded size of a `data:` URI.
///
/// Errors are human-readable reasons; the caller adds file and field.
pub(crate) fn parse_gltf_uri(uri: &str, max_bytes: usize) -> Result<GltfUri, String> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (header, payload) = rest
            .split_once(',')
            .ok_or_else(|| "`data:` URI has no `,` before its payload".to_owned())?;
        if !header.ends_with(";base64") {
            return Err("only base64 `data:` URIs are supported".to_owned());
        }
        return decode_base64(payload, max_bytes).map(GltfUri::Data);
    }
    if uri.contains("://") || uri.starts_with('/') {
        return Err(format!(
            "URI `{uri}` is not relative; only files next to the glTF can be referenced"
        ));
    }
    percent_decode(uri).map(GltfUri::Relative)
}

/// Decodes standard base64 (RFC 4648, `=` padding optional).
pub(crate) fn decode_base64(text: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let trimmed = text.trim_end_matches('=');
    if text.len() - trimmed.len() > 2 {
        return Err("base64 payload has more than two `=` padding characters".to_owned());
    }
    let decoded_len = trimmed.len() / 4 * 3 + (trimmed.len() % 4 * 3) / 4;
    if decoded_len > max_bytes {
        return Err(format!(
            "base64 payload decodes to {decoded_len} bytes, more than the limit of {max_bytes}"
        ));
    }
    if trimmed.len() % 4 == 1 {
        return Err("base64 payload has an invalid length".to_owned());
    }
    let mut out = Vec::with_capacity(decoded_len);
    let mut accumulator: u32 = 0;
    let mut bits = 0_u32;
    for byte in trimmed.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => {
                return Err(format!(
                    "base64 payload has an invalid character `{}`",
                    byte.escape_ascii()
                ));
            }
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((accumulator >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

/// Decodes `%XX` escapes; the result must be UTF-8.
fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'%' {
            let hex = bytes
                .get(i + 1..i + 3)
                .and_then(|pair| std::str::from_utf8(pair).ok())
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| format!("URI `{text}` has an invalid `%` escape"))?;
            out.push(hex);
            i += 3;
        } else {
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("URI `{text}` does not decode to UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn decodes_base64_with_and_without_padding() {
        assert_eq!(decode_base64("", 16), Ok(Vec::new()));
        assert_eq!(decode_base64("TQ==", 16), Ok(b"M".to_vec()));
        assert_eq!(decode_base64("TWE", 16), Ok(b"Ma".to_vec()));
        assert_eq!(decode_base64("TWFu", 16), Ok(b"Man".to_vec()));
        assert_eq!(decode_base64("AP8A/w==", 16), Ok(vec![0, 255, 0, 255]));
        assert!(decode_base64("TWFu!", 16).is_err());
        assert!(decode_base64("T", 16).is_err());
        assert!(decode_base64("TWFuTWFu", 3).is_err());
    }

    #[test]
    fn parses_data_and_relative_uris() {
        assert_eq!(
            parse_gltf_uri("data:application/octet-stream;base64,AQID", 16),
            Ok(GltfUri::Data(vec![1, 2, 3]))
        );
        assert_eq!(
            parse_gltf_uri("textures/my%20crate.png", 16),
            Ok(GltfUri::Relative("textures/my crate.png".to_owned()))
        );
        assert!(parse_gltf_uri("data:text/plain,hello", 16).is_err());
        assert!(parse_gltf_uri("https://example.com/a.png", 16).is_err());
        assert!(parse_gltf_uri("/etc/passwd", 16).is_err());
        assert!(parse_gltf_uri("bad%zz", 16).is_err());
        assert!(parse_gltf_uri("bad%", 16).is_err());
    }

    proptest! {
        #[test]
        fn base64_round_trips(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut text = String::new();
            for chunk in bytes.chunks(3) {
                let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
                let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
                for i in 0..=chunk.len() {
                    text.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
                }
            }
            prop_assert_eq!(decode_base64(&text, 64), Ok(bytes));
        }

        #[test]
        fn uri_parsing_never_panics(text in ".{0,64}") {
            let _ = parse_gltf_uri(&text, 64);
        }
    }
}
