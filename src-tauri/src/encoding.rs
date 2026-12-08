//! The encoding a text file is read in: UTF-8 or UTF-16 by their byte-order marks, UTF-8 when the
//! bytes are valid UTF-8, and Windows-1251 otherwise, the single-byte encoding that Ukrainian
//! exports (EDBO's CSVs) and old Windows tools write. The viewer may ask for another one.

/// What a text file is read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    /// UTF-8 starting with its byte-order mark, which is left out of the text.
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1251,
    Windows1252,
}

impl Encoding {
    /// The name the viewer shows and asks with.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf8Bom => "utf-8-bom",
            Encoding::Utf16Le => "utf-16le",
            Encoding::Utf16Be => "utf-16be",
            Encoding::Windows1251 => "windows-1251",
            Encoding::Windows1252 => "windows-1252",
        }
    }

    /// One of [`Encoding::name`]'s names. UTF-8 leaves a byte-order mark out either way.
    pub fn named(name: &str) -> Option<Encoding> {
        Some(match name {
            "utf-8" => Encoding::Utf8,
            "utf-8-bom" => Encoding::Utf8Bom,
            "utf-16le" => Encoding::Utf16Le,
            "utf-16be" => Encoding::Utf16Be,
            "windows-1251" => Encoding::Windows1251,
            "windows-1252" => Encoding::Windows1252,
            _ => return None,
        })
    }

    /// Two bytes a character: its NULs are no sign of a binary file, and a cut keeps pairs whole.
    pub fn wide(self) -> bool {
        matches!(self, Encoding::Utf16Le | Encoding::Utf16Be)
    }
}

/// The encoding of a file's first bytes (all of it, or a part cut anywhere).
pub fn guess(bytes: &[u8]) -> Encoding {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Encoding::Utf8Bom;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Encoding::Utf16Le;
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Encoding::Utf16Be;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => Encoding::Utf8,
        // A character cut in two at the end of the part read: still UTF-8.
        Err(e) if e.error_len().is_none() => Encoding::Utf8,
        Err(_) => Encoding::Windows1251,
    }
}

/// `bytes` as text in `encoding`, a byte-order mark left out and bad bytes replaced.
pub fn decode(bytes: &[u8], encoding: Encoding) -> String {
    match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => {
            let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            String::from_utf8_lossy(body).into_owned()
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let le = encoding == Encoding::Utf16Le;
            let mark: &[u8] = if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
            let body = bytes.strip_prefix(mark).unwrap_or(bytes);
            let units = body.as_chunks::<2>().0.iter().map(|&p| {
                if le {
                    u16::from_le_bytes(p)
                } else {
                    u16::from_be_bytes(p)
                }
            });
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        Encoding::Windows1251 => single_byte(bytes, &WINDOWS_1251),
        Encoding::Windows1252 => single_byte(bytes, &WINDOWS_1252),
    }
}

fn single_byte(bytes: &[u8], high: &[u16; 128]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else {
                char::from_u32(u32::from(high[usize::from(b - 0x80)]))
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
            }
        })
        .collect()
}

/// Windows-1251's bytes 0x80 to 0xFF, as the WHATWG Encoding Standard maps them.
const WINDOWS_1251: [u16; 128] = {
    let mut t = [0u16; 128];
    let first: [u16; 64] = [
        0x0402, 0x0403, 0x201A, 0x0453, 0x201E, 0x2026, 0x2020, 0x2021, 0x20AC, 0x2030, 0x0409,
        0x2039, 0x040A, 0x040C, 0x040B, 0x040F, 0x0452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x0098, 0x2122, 0x0459, 0x203A, 0x045A, 0x045C, 0x045B, 0x045F, 0x00A0,
        0x040E, 0x045E, 0x0408, 0x00A4, 0x0490, 0x00A6, 0x00A7, 0x0401, 0x00A9, 0x0404, 0x00AB,
        0x00AC, 0x00AD, 0x00AE, 0x0407, 0x00B0, 0x00B1, 0x0406, 0x0456, 0x0491, 0x00B5, 0x00B6,
        0x00B7, 0x0451, 0x2116, 0x0454, 0x00BB, 0x0458, 0x0405, 0x0455, 0x0457,
    ];
    let mut i = 0;
    while i < 64 {
        t[i] = first[i];
        // 0xC0 to 0xFF are А to я in order.
        t[64 + i] = 0x0410 + i as u16;
        i += 1;
    }
    t
};

/// Windows-1252's bytes 0x80 to 0xFF: 0xA0 and up are Latin-1's own.
const WINDOWS_1252: [u16; 128] = {
    let mut t = [0u16; 128];
    let first: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    let mut i = 0;
    while i < 128 {
        t[i] = if i < 32 { first[i] } else { 0x80 + i as u16 };
        i += 1;
    }
    t
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_by_mark_then_by_validity() {
        assert_eq!(guess(b"plain"), Encoding::Utf8);
        assert_eq!(guess("Прізвище;Ім'я".as_bytes()), Encoding::Utf8);
        assert_eq!(guess(b"\xEF\xBB\xBFa,b"), Encoding::Utf8Bom);
        assert_eq!(guess(b"\xFF\xFEa\0"), Encoding::Utf16Le);
        assert_eq!(guess(b"\xFE\xFF\0a"), Encoding::Utf16Be);
        // "Прізвище" in Windows-1251.
        assert_eq!(
            guess(b"\xcf\xf0\xb3\xe7\xe2\xe8\xf9\xe5;x"),
            Encoding::Windows1251
        );
        // A two-byte character cut after its first byte is still UTF-8.
        assert_eq!(guess(&"aї".as_bytes()[..2]), Encoding::Utf8);
    }

    #[test]
    fn decodes_each_encoding() {
        assert_eq!(
            decode(b"\xcf\xf0\xb3\xe7\xe2\xe8\xf9\xe5", Encoding::Windows1251),
            "Прізвище"
        );
        assert_eq!(
            decode(
                b"\xa5\xb4\xaa\xba\xaf\xbf\xb2\xb3\xb9",
                Encoding::Windows1251
            ),
            "ҐґЄєЇїІі№"
        );
        assert_eq!(decode(b"\xc0\xdf\xe0\xff", Encoding::Windows1251), "АЯая");
        assert_eq!(
            decode(b"caf\xe9 \x80\x9f", Encoding::Windows1252),
            "café €Ÿ"
        );
        assert_eq!(decode(b"\xEF\xBB\xBFok", Encoding::Utf8Bom), "ok");
        assert_eq!(decode(b"\xEF\xBB\xBFok", Encoding::Utf8), "ok");
        assert_eq!(decode(b"\xFF\xFEo\0k\0\x16\x04", Encoding::Utf16Le), "okЖ");
        assert_eq!(decode(b"\xFE\xFF\0o\0k", Encoding::Utf16Be), "ok");
        // A lone surrogate and a byte with no pair.
        assert_eq!(decode(b"\x00\xD8a\0b", Encoding::Utf16Le), "\u{fffd}a");
        assert_eq!(decode(b"ok\xff", Encoding::Utf8), "ok\u{fffd}");
        for name in [
            "utf-8",
            "utf-8-bom",
            "utf-16le",
            "utf-16be",
            "windows-1251",
            "windows-1252",
        ] {
            assert!(Encoding::named(name).is_some(), "{name}");
        }
        assert_eq!(Encoding::named("koi8-u"), None);
    }
}
