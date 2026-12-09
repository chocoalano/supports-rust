//! Inspeksi header gambar tanpa mendekode piksel (port `internal/face/media.go`).
//!
//! Tidak ada piksel yang didekode atau dialokasikan, sehingga gambar yang tak akan
//! terselamatkan oleh dekoder dapat ditolak lebih dulu. Semua fungsi aman terhadap
//! byte sembarang: seluruh pembacaan memakai `get`.

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

type Reader = fn(&[u8]) -> Option<(u32, u32)>;

fn be16(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_be_bytes([b[0], b[1]])))
}

fn le16(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_le_bytes([b[0], b[1]])))
}

fn be32(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn le32(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Tipe media menurut awalan byte, atau `None` bila bukan format yang dibaca.
pub fn sniffed_image_type(p: &[u8]) -> Option<&'static str> {
    if p.len() >= 12 && &p[..4] == b"RIFF" && &p[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if p.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if p.starts_with(PNG_SIG) {
        Some("image/png")
    } else if p.starts_with(b"BM") {
        Some("image/bmp")
    } else if p.starts_with(b"GIF8") {
        Some("image/gif")
    } else {
        None
    }
}

/// Lebar dan tinggi sebagaimana dinyatakan header; `None` bila tak terbaca atau salah satunya nol.
///
/// Pembaca pertama yang mengenali formatnya menentukan hasil, persis seperti Go.
pub fn image_dimensions(p: &[u8]) -> Option<(u32, u32)> {
    let readers: [Reader; 5] = [png_size, jpeg_size, gif_size, bmp_size, webp_size];
    for read in readers {
        if let Some((w, h)) = read(p) {
            return (w > 0 && h > 0).then_some((w, h));
        }
    }
    None
}

fn png_size(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 24 || &p[..8] != PNG_SIG || &p[12..16] != b"IHDR" {
        return None;
    }
    Some((be32(p, 16)?, be32(p, 20)?))
}

fn gif_size(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 10 || &p[..4] != b"GIF8" {
        return None;
    }
    Some((le16(p, 6)?, le16(p, 8)?))
}

fn bmp_size(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 26 || !p.starts_with(b"BM") {
        return None;
    }
    if le32(p, 14)? == 12 {
        // Header OS/2: bidang 16-bit.
        return Some((le16(p, 18)?, le16(p, 20)?));
    }
    // Tinggi negatif hanya berarti baris disimpan dari atas ke bawah.
    let w = le32(p, 18)? as i32;
    let h = le32(p, 22)? as i32;
    Some((w.unsigned_abs(), h.unsigned_abs()))
}

fn webp_size(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 30 || &p[..4] != b"RIFF" || &p[8..12] != b"WEBP" {
        return None;
    }
    match &p[12..16] {
        b"VP8 " => {
            if &p[23..26] != b"\x9d\x01\x2a" {
                return None;
            }
            Some((le16(p, 26)? & 0x3FFF, le16(p, 28)? & 0x3FFF))
        }
        b"VP8L" => {
            if p[20] != 0x2F {
                return None;
            }
            let bits = le32(p, 21)?;
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => {
            let w = u32::from(p[24]) | u32::from(p[25]) << 8 | u32::from(p[26]) << 16;
            let h = u32::from(p[27]) | u32::from(p[28]) << 8 | u32::from(p[29]) << 16;
            Some((w + 1, h + 1))
        }
        _ => None,
    }
}

fn jpeg_size(p: &[u8]) -> Option<(u32, u32)> {
    if !p.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    // Dijalani segmen demi segmen, tidak dicari: APP1 kamera memuat JPEG kedua yang penanda ukurannya
    // bukan milik gambar.
    let end = p.len();
    let mut pos = 2usize;
    while pos + 4 <= end {
        if p[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = p[pos + 1];
        if marker == 0xFF {
            pos += 1;
            continue;
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            pos += 2;
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        let length = be16(p, pos + 2)? as usize;
        if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC {
            if pos + 9 > end {
                return None;
            }
            return Some((be16(p, pos + 7)?, be16(p, pos + 5)?));
        }
        pos += 2 + length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const MEDIA_CASES: &str = include_str!("../../tests/fixtures/face/media_cases.json");

    #[derive(Deserialize)]
    struct Case {
        name: String,
        b64: String,
        #[serde(rename = "type")]
        kind: Option<String>,
        dims: Option<Vec<u32>>,
    }

    /// Dekoder base64 standar sederhana (tanpa crate); galat pada karakter tak sah.
    fn b64_decode(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut acc, mut bits) = (0u32, 0u32);
        for c in s.bytes() {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => break,
                b'\r' | b'\n' => continue,
                _ => panic!("karakter base64 tak sah: {c}"),
            };
            acc = (acc << 6) | u32::from(v);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        out
    }

    fn cases() -> Vec<Case> {
        serde_json::from_str(MEDIA_CASES).expect("media_cases.json")
    }

    #[test]
    fn header_cases_match_python_baseline() {
        let cases = cases();
        assert!(cases.len() >= 54);
        for c in &cases {
            let data = b64_decode(&c.b64);
            assert_eq!(
                sniffed_image_type(&data),
                c.kind.as_deref(),
                "{}: tipe",
                c.name
            );
            let want = c.dims.as_ref().map(|d| (d[0], d[1]));
            assert_eq!(image_dimensions(&data), want, "{}: dimensi", c.name);
        }
    }

    #[test]
    fn huge_declared_dimensions_are_reported_not_allocated() {
        let mut p = Vec::from(PNG_SIG);
        p.extend_from_slice(&13u32.to_be_bytes());
        p.extend_from_slice(b"IHDR");
        p.extend_from_slice(&60000u32.to_be_bytes());
        p.extend_from_slice(&60000u32.to_be_bytes());
        assert_eq!(p.len(), 24);
        assert_eq!(sniffed_image_type(&p), Some("image/png"));
        assert_eq!(image_dimensions(&p), Some((60000, 60000)));
    }

    #[test]
    fn zero_dimension_is_unreadable() {
        let mut p = Vec::from(PNG_SIG);
        p.extend_from_slice(&13u32.to_be_bytes());
        p.extend_from_slice(b"IHDR");
        p.extend_from_slice(&0u32.to_be_bytes());
        p.extend_from_slice(&5u32.to_be_bytes());
        assert_eq!(image_dimensions(&p), None);
    }

    #[test]
    fn truncated_and_garbage_headers_do_not_panic() {
        for c in cases() {
            let data = b64_decode(&c.b64);
            // Semua awalan pendek, lalu melompat agar berkas besar tetap cepat.
            let mut n = 0;
            while n <= data.len() {
                let _ = sniffed_image_type(&data[..n]);
                let _ = image_dimensions(&data[..n]);
                n += if n < 700 { 1 } else { 997 };
            }
            let _ = image_dimensions(&data);
        }
        for junk in [
            &b""[..],
            b"\xff",
            b"\xff\xd8\xff",
            b"\xff\xd8\xff\xff\xff\xff\xff\xff\xff\xff",
            b"RIFF",
            b"BM",
            b"GIF8",
        ] {
            let _ = sniffed_image_type(junk);
            assert_eq!(image_dimensions(junk), None);
        }
    }

    #[test]
    fn jpeg_walk_ignores_size_marker_inside_exif_thumbnail() {
        // APP1 berisi JPEG kedua yang berukuran 3x2; gambar sebenarnya 40x30.
        let mut thumb = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x02, 0x00, 0x03, 0x01, 0x01, 0x11,
            0x00,
        ];
        thumb.extend_from_slice(&[0xFF, 0xD9]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&thumb);
        let mut p = vec![0xFF, 0xD8, 0xFF, 0xE1];
        p.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        p.extend_from_slice(&app1);
        p.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x1E, 0x00, 0x28, 0x01, 0x01, 0x11, 0x00,
        ]);
        assert_eq!(sniffed_image_type(&p), Some("image/jpeg"));
        assert_eq!(image_dimensions(&p), Some((40, 30)));
    }

    #[test]
    fn bmp_negative_height_is_top_down_rows() {
        let mut p = vec![0u8; 26];
        p[0] = b'B';
        p[1] = b'M';
        p[14..18].copy_from_slice(&40u32.to_le_bytes());
        p[18..22].copy_from_slice(&7i32.to_le_bytes());
        p[22..26].copy_from_slice(&(-5i32).to_le_bytes());
        assert_eq!(image_dimensions(&p), Some((7, 5)));
    }

    #[test]
    fn bmp_os2_header_uses_16_bit_fields() {
        let mut p = vec![0u8; 26];
        p[0] = b'B';
        p[1] = b'M';
        p[14..18].copy_from_slice(&12u32.to_le_bytes());
        p[18..20].copy_from_slice(&9u16.to_le_bytes());
        p[20..22].copy_from_slice(&4u16.to_le_bytes());
        assert_eq!(image_dimensions(&p), Some((9, 4)));
    }
}
