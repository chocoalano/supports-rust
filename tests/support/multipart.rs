//! Badan `multipart/form-data` rakitan tangan untuk uji dan perekam.

/// Pembatas tetap: tidak mungkin muncul di dalam citra uji (diperiksa di `body`).
pub const BOUNDARY: &str = "----esas-vision-uji-7f3a91c2b8d4e605";

/// Jenis isi menurut ekstensi nama file, seperti yang dikirim `curl -F`.
pub fn content_type_of(filename: &str) -> &'static str {
    match filename
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}

/// `(Content-Type, badan)`. `fields` adalah bagian teks, `files` adalah `(nama field, nama file,
/// isi)`; nama file ditulis apa adanya (UTF-8) dan tidak boleh memuat tanda kutip.
pub fn body(fields: &[(&str, &str)], files: &[(&str, &str, Vec<u8>)]) -> (String, Vec<u8>) {
    let mut out = Vec::new();
    for (name, value) in fields {
        out.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (name, filename, data) in files {
        assert!(
            !filename.contains('"') && !filename.contains('\\') && !filename.contains('\n'),
            "nama file uji tidak boleh memuat tanda kutip: {filename:?}"
        );
        out.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
                content_type_of(filename)
            )
            .as_bytes(),
        );
        assert!(
            !data
                .windows(BOUNDARY.len())
                .any(|w| w == BOUNDARY.as_bytes()),
            "isi berkas memuat pembatas"
        );
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), out)
}
