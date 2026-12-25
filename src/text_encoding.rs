//! Text files that are not UTF-8: read without failing, written back in their own encoding.

/// How the characters of a file are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    /// Superset of the printable part of Latin-1. Every byte has its own character, so whatever
    /// is not edited is written back unchanged.
    Windows1252,
}

/// Characters of the bytes 0x80 to 0x9F in Windows-1252 (WHATWG, no undefined byte).
const WINDOWS_1252_HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

impl TextEncoding {
    /// Decode a whole file so that [`Self::encode`] gives back the same bytes.
    ///
    /// Anything that is not UTF-8 is read as Windows-1252. If the file also has UTF-8 parts, their
    /// accents look wrong but are not damaged.
    pub fn decode(bytes: &[u8]) -> (Self, String) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return (Self::Utf8, text.to_string());
        }
        let text = bytes.iter().map(|&byte| match byte {
            0x80..=0x9f => WINDOWS_1252_HIGH[usize::from(byte - 0x80)],
            _ => char::from(byte),
        });
        (Self::Windows1252, text.collect())
    }

    /// Whether `bytes` are partly UTF-8, partly not: no single encoding suits text typed there.
    pub fn is_mixed(bytes: &[u8]) -> bool {
        std::str::from_utf8(bytes).is_err()
            && bytes.utf8_chunks().any(|chunk| !chunk.valid().is_ascii())
    }

    /// Bytes of `text`, or the first character this encoding does not have.
    pub fn encode(self, text: &str) -> Result<Vec<u8>, char> {
        if self == Self::Utf8 {
            return Ok(text.as_bytes().to_vec());
        }
        text.chars()
            .map(|c| {
                let high = WINDOWS_1252_HIGH.iter().position(|&h| h == c);
                match (high, u8::try_from(c)) {
                    (Some(i), _) => Ok(0x80 + i as u8),
                    (None, Ok(byte)) if !(0x80..=0x9f).contains(&byte) => Ok(byte),
                    _ => Err(c),
                }
            })
            .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Windows1252 => "Windows-1252",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_then_encoding_gives_back_every_byte() {
        let all: Vec<u8> = (0..=0xff).collect();
        let files: [&[u8]; 4] = [b"", "é → 日".as_bytes(), &all, b"caf\xc3\xa9 caf\xe9"];
        for bytes in files {
            let (encoding, text) = TextEncoding::decode(bytes);
            assert_eq!(encoding.encode(&text).unwrap(), bytes);
        }
        assert!(TextEncoding::is_mixed(files[3]));
        assert!(!TextEncoding::is_mixed(files[1]) && !TextEncoding::is_mixed(b"caf\xe9"));
        assert_eq!(TextEncoding::Windows1252.encode("a→"), Err('→'));
    }
}
