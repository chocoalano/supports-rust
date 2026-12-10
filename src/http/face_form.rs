//! Form `multipart/form-data` dan galat validasi gaya FastAPI (HTTP 422 `{"detail":[...]}`).
//!
//! Perilaku mengikuti `internal/httpapi/multipart.go` pada layanan Go: bagian dibaca berurutan,
//! unggahan yang melebihi batasnya ditandai `too_large` dan sisanya dibuang potongan demi
//! potongan, sehingga memori tidak pernah melebihi batas per-unggahan.

use std::collections::HashMap;

use axum::Json;
use axum::extract::Multipart;
use axum::extract::multipart::MultipartError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::error::ApiError;

/// Batas Starlette: satu field teks, jumlah bagian, dan batas kita untuk seluruh field teks.
pub const MAX_FIELD_BYTES: usize = 1 << 20;
const MAX_ALL_FIELD_BYTES: usize = 2 * MAX_FIELD_BYTES;
const MAX_PARTS: usize = 1000;
/// Berapa nama bagian dan file asing yang diingat.
const MAX_REMEMBERED: usize = 64;
const MAX_NAME_CHARS: usize = 255;

/// Satu-satunya field yang boleh berisi beberapa file; field lain hanya menyimpan yang terakhir.
pub const MULTI_FILE: &str = "images";

/// Satu unggahan. `data` kosong bila `too_large`: isinya tidak pernah ditahan.
#[derive(Debug, Default, Clone)]
pub struct Upload {
    /// `None` bila bagian tidak membawa nama file (atau kosong).
    pub filename: Option<String>,
    pub content_type: String,
    pub data: Vec<u8>,
    pub too_large: bool,
    /// Bagiannya tidak membawa parameter `filename` sama sekali: Starlette membacanya sebagai teks.
    pub not_file: bool,
}

#[derive(Debug, Default)]
pub struct Form {
    pub fields: HashMap<String, String>,
    pub files: HashMap<String, Vec<Upload>>,
    /// Nama bagian menurut urutan pertama muncul, file maupun field (paling banyak 64).
    pub order: Vec<String>,
    /// File yang dikirim dengan nama yang tidak dibaca sebagai file: nama -> nama file.
    pub strays: HashMap<String, String>,
}

impl Form {
    /// Unggahan terakhir pada `name`: yang dipakai FastAPI untuk field file tunggal.
    pub fn last_file(&self, name: &str) -> Option<&Upload> {
        self.files.get(name).and_then(|v| v.last())
    }

    fn seen(&mut self, name: &str) {
        if self.order.len() < MAX_REMEMBERED && !self.order.iter().any(|n| n == name) {
            self.order.push(name.to_string());
        }
    }
}

/// Penolakan saat membaca badan: envelope `ApiError`, atau `{"detail": "..."}` polos seperti
/// batas parser multipart Starlette.
#[derive(Debug)]
pub enum Rejection {
    Api(ApiError),
    Detail(StatusCode, String),
}

impl From<ApiError> for Rejection {
    fn from(e: ApiError) -> Self {
        Rejection::Api(e)
    }
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        match self {
            Rejection::Api(e) => e.into_response(),
            Rejection::Detail(status, msg) => {
                (status, Json(json!({ "detail": msg }))).into_response()
            }
        }
    }
}

/// Menambahkan satu potongan ke unggahan. Begitu jumlahnya melewati `limit`, unggahan ditandai
/// `too_large`, isi yang sudah ada dilepas, dan potongan berikutnya dibuang: `data` tidak pernah
/// melebihi `limit`.
fn absorb(data: &mut Vec<u8>, too_large: &mut bool, chunk: &[u8], limit: u64) {
    if *too_large {
        return;
    }
    if (data.len() as u64).saturating_add(chunk.len() as u64) > limit {
        *too_large = true;
        *data = Vec::new();
    } else {
        data.extend_from_slice(chunk);
    }
}

/// Nama file hanya diulang kembali ke pemanggil; karakter kontrol dibuang dan panjangnya dipotong.
fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

fn unreadable(e: MultipartError) -> Rejection {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::new(
            413,
            "payload_too_large",
            "The upload is larger than this service accepts.",
        )
        .with("limit", "upload")
        .into()
    } else {
        ApiError::new(
            422,
            "invalid_request",
            "The multipart body could not be read.",
        )
        .into()
    }
}

fn refused(message: &str) -> Rejection {
    Rejection::Detail(StatusCode::BAD_REQUEST, message.to_string())
}

/// Membaca badan multipart secara berurutan.
///
/// Bagian bernama di `file_limits` disimpan sebagai [`Upload`] di memori sampai batasnya (lebih
/// dari itu ditandai `too_large` dan sisanya dibuang). Bagian ber-`filename` dengan nama lain
/// dicatat di `strays` lalu dilewati; bagian lainnya menjadi field teks (yang terakhir menang).
/// Nama semua bagian dicatat di `order`, sehingga penanganan yang menolak field asing (OCR)
/// cukup membandingkan `order` dengan daftar field yang dikenalnya.
pub async fn parse(
    mut multipart: Multipart,
    file_limits: &[(&str, u64)],
) -> Result<Form, Rejection> {
    let mut form = Form::default();
    let (mut files, mut fields, mut field_bytes) = (0usize, 0usize, 0usize);
    while let Some(mut field) = multipart.next_field().await.map_err(unreadable)? {
        let name = field.name().unwrap_or_default().to_string();
        form.seen(&name);
        let raw_filename = field.file_name().map(str::to_string);
        let named = raw_filename.is_some();
        if named {
            files += 1;
            if files > MAX_PARTS {
                return Err(refused("Too many files. Maximum number of files is 1000."));
            }
        } else {
            fields += 1;
            if fields > MAX_PARTS {
                return Err(refused(
                    "Too many fields. Maximum number of fields is 1000.",
                ));
            }
        }
        let limit = file_limits
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, l)| *l);
        match limit {
            None if !named => {
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(unreadable)? {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > MAX_FIELD_BYTES {
                        return Err(refused("Part exceeded maximum size of 1024KB."));
                    }
                }
                field_bytes += bytes.len();
                if field_bytes > MAX_ALL_FIELD_BYTES {
                    return Err(refused("Form fields are too large."));
                }
                form.fields
                    .insert(name, String::from_utf8_lossy(&bytes).into_owned());
            }
            None => {
                // File yang tidak dibaca handler: isinya dilewati oleh `next_field`.
                if form.strays.len() < MAX_REMEMBERED {
                    let shown = raw_filename.as_deref().map(clean_name).unwrap_or_default();
                    form.strays.insert(name, shown);
                }
            }
            Some(limit) => {
                let mut upload = Upload {
                    filename: raw_filename
                        .as_deref()
                        .filter(|f| !f.is_empty())
                        .map(clean_name),
                    content_type: field.content_type().unwrap_or_default().to_string(),
                    not_file: !named,
                    ..Upload::default()
                };
                while let Some(chunk) = field.chunk().await.map_err(unreadable)? {
                    absorb(&mut upload.data, &mut upload.too_large, &chunk, limit);
                }
                let slot = form.files.entry(name.clone()).or_default();
                if name != MULTI_FILE {
                    slot.clear();
                }
                slot.push(upload);
            }
        }
    }
    Ok(form)
}

// --- Galat validasi gaya FastAPI -----------------------------------------------------------

/// Satu galat validasi dalam bentuk FastAPI/pydantic: `{"type","loc","msg","input","ctx"?}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldError {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub loc: Vec<Value>,
    pub msg: String,
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctx: Option<Box<Map<String, Value>>>,
}

impl FieldError {
    /// Galat pada field badan `name`: `loc` = `["body", name]`.
    pub fn new(
        kind: &'static str,
        name: &str,
        msg: impl Into<String>,
        input: impl Into<Value>,
        ctx: Option<Map<String, Value>>,
    ) -> Self {
        Self {
            kind,
            loc: vec!["body".into(), name.into()],
            msg: msg.into(),
            input: input.into(),
            ctx: ctx.map(Box::new),
        }
    }
}

/// Field wajib yang tidak dikirim.
pub fn missing(field: &str) -> FieldError {
    FieldError::new("missing", field, "Field required", Value::Null, None)
}

/// HTTP 422 `{"detail": [...]}`.
pub fn validation_response(errors: Vec<FieldError>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({ "detail": errors })),
    )
        .into_response()
}

/// Bilangan bulat ditulis tanpa pecahan (`1`, bukan `1.0`), seperti pydantic.
fn py_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn num_value(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

/// Field float opsional dengan batas, seperti `float | None = Form(ge=lo, le=hi)`. Kosong atau
/// tidak dikirim berarti `None`.
pub fn opt_float(form: &Form, name: &str, lo: f64, hi: f64) -> Result<Option<f64>, FieldError> {
    let raw = match form.fields.get(name) {
        Some(raw) if !raw.is_empty() => raw,
        _ => return Ok(None),
    };
    let error = |kind: &'static str, msg: String, ctx: Option<Map<String, Value>>| {
        FieldError::new(kind, name, msg, raw.as_str(), ctx)
    };
    let Ok(v) = raw.trim().parse::<f64>() else {
        return Err(error(
            "float_parsing",
            "Input should be a valid number, unable to parse string as a number".into(),
            None,
        ));
    };
    // NaN ditolak lewat batas atas, yang diperiksa lebih dulu seperti di pydantic.
    if v.is_nan() || v > hi {
        let mut ctx = Map::new();
        ctx.insert("le".into(), num_value(hi));
        return Err(error(
            "less_than_equal",
            format!("Input should be less than or equal to {}", py_num(hi)),
            Some(ctx),
        ));
    }
    if v < lo {
        let mut ctx = Map::new();
        ctx.insert("ge".into(), num_value(lo));
        return Err(error(
            "greater_than_equal",
            format!("Input should be greater than or equal to {}", py_num(lo)),
            Some(ctx),
        ));
    }
    Ok(Some(v))
}

/// Field bool dengan nilai bawaan, seperti `bool = Form(default)`.
pub fn bool_field(form: &Form, name: &str, default: bool) -> Result<bool, FieldError> {
    let raw = match form.fields.get(name) {
        Some(raw) if !raw.is_empty() => raw,
        _ => return Ok(default),
    };
    match raw.trim().to_lowercase().as_str() {
        "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
        "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
        _ => Err(FieldError::new(
            "bool_parsing",
            name,
            "Input should be a valid boolean, unable to interpret input",
            raw.as_str(),
            None,
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::post;
    use futures_util::stream;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    const BOUNDARY: &str = "XBOUNDARYX";

    /// Satu bagian multipart: (nama, nama file, content type, isi).
    type Part<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a [u8]);

    fn body_of(parts: &[Part<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, filename, ctype, data) in parts {
            out.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
            let mut disposition = format!("Content-Disposition: form-data; name=\"{name}\"");
            if let Some(f) = filename {
                disposition.push_str(&format!("; filename=\"{f}\""));
            }
            out.extend_from_slice(disposition.as_bytes());
            out.extend_from_slice(b"\r\n");
            if let Some(c) = ctype {
                out.extend_from_slice(format!("Content-Type: {c}\r\n").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        out
    }

    /// Menjalankan `parse` lewat router sungguhan; badan dikirim per `chunk` byte.
    async fn run(
        body: Vec<u8>,
        chunk: usize,
        limits: &'static [(&'static str, u64)],
    ) -> (StatusCode, Option<Result<Form, Rejection>>) {
        let slot: Arc<Mutex<Option<Result<Form, Rejection>>>> = Arc::default();
        let sink = slot.clone();
        let app = Router::new().route(
            "/",
            post(move |multipart: Multipart| {
                let sink = sink.clone();
                async move {
                    *sink.lock().unwrap() = Some(parse(multipart, limits).await);
                }
            }),
        );
        let pieces: Vec<Result<Vec<u8>, std::io::Error>> =
            body.chunks(chunk).map(|c| Ok(c.to_vec())).collect();
        let request = Request::post("/")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(Body::from_stream(stream::iter(pieces)))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let _ = response.into_body().collect().await;
        let result = slot.lock().unwrap().take();
        (status, result)
    }

    async fn parsed(parts: &[Part<'_>], limits: &'static [(&'static str, u64)]) -> Form {
        let (_, result) = run(body_of(parts), 64, limits).await;
        result.expect("handler ran").expect("parse ok")
    }

    fn form_with(fields: &[(&str, &str)]) -> Form {
        let mut f = Form::default();
        for (k, v) in fields {
            f.fields.insert(k.to_string(), v.to_string());
        }
        f
    }

    async fn json_of(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn opt_float_rejects_nan_and_orders_bounds() {
        let e = opt_float(
            &form_with(&[("match_threshold", "2")]),
            "match_threshold",
            -1.0,
            1.0,
        )
        .unwrap_err();
        assert_eq!(e.kind, "less_than_equal");
        assert_eq!(e.msg, "Input should be less than or equal to 1");
        assert_eq!(serde_json::to_value(&e).unwrap()["ctx"], json!({"le": 1}));

        let e = opt_float(
            &form_with(&[("match_threshold", "-3")]),
            "match_threshold",
            -1.0,
            1.0,
        )
        .unwrap_err();
        assert_eq!(e.kind, "greater_than_equal");
        assert_eq!(e.msg, "Input should be greater than or equal to -1");
        assert_eq!(serde_json::to_value(&e).unwrap()["ctx"], json!({"ge": -1}));

        // NaN lolos pembandingan biasa; harus ditolak, dan lewat batas atas lebih dulu.
        for raw in ["nan", "NaN", " inf "] {
            let e = opt_float(&form_with(&[("x", raw)]), "x", 0.0, 1.0).unwrap_err();
            assert_eq!(e.kind, "less_than_equal", "{raw}");
        }
        let e = opt_float(&form_with(&[("x", "-inf")]), "x", 0.0, 1.0).unwrap_err();
        assert_eq!(e.kind, "greater_than_equal");

        let ok = |raw: &str| opt_float(&form_with(&[("x", raw)]), "x", -1.0, 1.0);
        assert_eq!(ok(" 0.5 ").unwrap(), Some(0.5));
        assert_eq!(ok("1").unwrap(), Some(1.0));
        assert_eq!(ok("-1").unwrap(), Some(-1.0));
        assert_eq!(ok("").unwrap(), None);
        assert_eq!(opt_float(&Form::default(), "x", -1.0, 1.0).unwrap(), None);
    }

    #[test]
    fn opt_float_formats_fractional_bounds() {
        let e = opt_float(&form_with(&[("x", "9")]), "x", 0.0, 0.25).unwrap_err();
        assert_eq!(e.msg, "Input should be less than or equal to 0.25");
        assert_eq!(
            serde_json::to_value(&e).unwrap()["ctx"],
            json!({"le": 0.25})
        );
    }

    #[test]
    fn non_numeric_is_float_parsing() {
        let e = opt_float(
            &form_with(&[("match_threshold", "abc")]),
            "match_threshold",
            -1.0,
            1.0,
        )
        .unwrap_err();
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({
                "type": "float_parsing",
                "loc": ["body", "match_threshold"],
                "msg": "Input should be a valid number, unable to parse string as a number",
                "input": "abc",
            })
        );
    }

    #[test]
    fn bool_field_accepts_the_go_spellings() {
        for raw in ["1", "on", "t", "true", "y", "yes", " TRUE ", "Yes"] {
            assert!(
                bool_field(&form_with(&[("b", raw)]), "b", false).unwrap(),
                "{raw}"
            );
        }
        for raw in ["0", "off", "f", "false", "n", "no", " No "] {
            assert!(
                !bool_field(&form_with(&[("b", raw)]), "b", true).unwrap(),
                "{raw}"
            );
        }
        assert!(bool_field(&form_with(&[("b", "")]), "b", true).unwrap());
        assert!(bool_field(&Form::default(), "b", true).unwrap());
        assert!(!bool_field(&Form::default(), "b", false).unwrap());
        let e = bool_field(&form_with(&[("b", "maybe")]), "b", false).unwrap_err();
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({
                "type": "bool_parsing",
                "loc": ["body", "b"],
                "msg": "Input should be a valid boolean, unable to interpret input",
                "input": "maybe",
            })
        );
    }

    #[test]
    fn missing_required_file_lists_loc_body_images() {
        assert_eq!(
            serde_json::to_value(missing("images")).unwrap(),
            json!({
                "type": "missing",
                "loc": ["body", "images"],
                "msg": "Field required",
                "input": null,
            })
        );
    }

    #[tokio::test]
    async fn validation_response_is_422_detail_list() {
        let errors = vec![
            missing("images"),
            opt_float(&form_with(&[("m", "2")]), "m", -1.0, 1.0).unwrap_err(),
        ];
        let (status, body) = json_of(validation_response(errors)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body,
            json!({"detail": [
                {"type": "missing", "loc": ["body", "images"], "msg": "Field required", "input": null},
                {"type": "less_than_equal", "loc": ["body", "m"],
                 "msg": "Input should be less than or equal to 1", "input": "2", "ctx": {"le": 1}},
            ]})
        );
    }

    #[test]
    fn absorb_never_holds_more_than_the_limit() {
        let mut data = Vec::new();
        let mut too_large = false;
        let mut peak = 0;
        for _ in 0..50 {
            absorb(&mut data, &mut too_large, &[7u8; 100], 1000);
            peak = peak.max(data.len());
        }
        assert!(too_large);
        assert!(peak <= 1000, "peak {peak}");
        assert!(data.is_empty(), "isi dibuang begitu melewati batas");

        // Tepat pada batas masih sah.
        let (mut data, mut too_large) = (Vec::new(), false);
        absorb(&mut data, &mut too_large, &[1u8; 1000], 1000);
        assert!(!too_large);
        assert_eq!(data.len(), 1000);
        absorb(&mut data, &mut too_large, &[1u8; 1], 1000);
        assert!(too_large);
    }

    #[tokio::test]
    async fn file_over_limit_is_marked_not_buffered_whole() {
        const LIMIT: usize = 4096;
        let big = vec![0xAB; LIMIT * 50];
        let body = body_of(&[
            ("images", Some("big.jpg"), Some("image/jpeg"), &big),
            ("note", None, None, b"setelah"),
        ]);
        let (_, result) = run(body, 1024, &[("images", LIMIT as u64)]).await;
        let form = result.unwrap().unwrap();
        let up = &form.files["images"][0];
        assert!(up.too_large);
        assert!(
            up.data.is_empty(),
            "sisanya dibuang, bukan ditahan: {}",
            up.data.len()
        );
        assert!(up.data.capacity() <= LIMIT + 1024);
        assert_eq!(up.filename.as_deref(), Some("big.jpg"));
        // Bagian sesudahnya tetap terbaca.
        assert_eq!(form.fields["note"], "setelah");

        // Persis pada batas: tidak ditandai.
        let exact = vec![1u8; LIMIT];
        let form = parsed(
            &[("images", Some("a.jpg"), None, &exact)],
            &[("images", 4096)],
        )
        .await;
        assert!(!form.files["images"][0].too_large);
        assert_eq!(form.files["images"][0].data.len(), LIMIT);
    }

    #[tokio::test]
    async fn non_ascii_filename_survives() {
        let form = parsed(
            &[("images", Some("foto-é.jpg"), Some("image/jpeg"), b"abc")],
            &[("images", 100)],
        )
        .await;
        let up = &form.files["images"][0];
        assert_eq!(up.filename.as_deref(), Some("foto-é.jpg"));
        assert_eq!(up.content_type, "image/jpeg");
        assert_eq!(up.data, b"abc");
    }

    #[tokio::test]
    async fn repeated_images_keep_order_other_files_keep_the_last() {
        let form = parsed(
            &[
                ("images", Some("0.jpg"), None, b"0"),
                ("images", Some("1.jpg"), None, b"1"),
                ("video", Some("a.mp4"), None, b"first"),
                ("images", Some("2.jpg"), None, b"2"),
                ("images", Some("3.jpg"), None, b"3"),
                ("video", Some("b.mp4"), None, b"second"),
                ("images", Some("4.jpg"), None, b"4"),
            ],
            &[("images", 10), ("video", 10)],
        )
        .await;
        let names: Vec<_> = form.files["images"]
            .iter()
            .map(|u| u.filename.clone().unwrap())
            .collect();
        assert_eq!(names, ["0.jpg", "1.jpg", "2.jpg", "3.jpg", "4.jpg"]);
        assert_eq!(form.files["video"].len(), 1);
        assert_eq!(form.last_file("video").unwrap().data, b"second");
        assert_eq!(form.order, ["images", "video"]);
    }

    #[tokio::test]
    async fn text_field_sent_twice_last_wins() {
        let form = parsed(
            &[
                ("match_threshold", None, None, b"0.1"),
                ("other", None, None, b"x"),
                ("match_threshold", None, None, b"0.9"),
            ],
            &[],
        )
        .await;
        assert_eq!(form.fields["match_threshold"], "0.9");
        assert_eq!(form.order, ["match_threshold", "other"]);
    }

    #[tokio::test]
    async fn file_where_text_is_expected_is_a_stray() {
        let form = parsed(
            &[
                ("languages", Some("l\t.txt"), Some("text/plain"), b"en"),
                ("file", Some("doc.pdf"), None, b"pdf"),
            ],
            &[("file", 100)],
        )
        .await;
        assert_eq!(form.strays["languages"], "l.txt");
        assert!(!form.fields.contains_key("languages"));
        assert!(!form.files.contains_key("languages"));
        assert_eq!(form.files["file"].len(), 1);
        assert_eq!(form.order, ["languages", "file"]);
    }

    #[tokio::test]
    async fn limited_name_without_filename_is_still_read() {
        let form = parsed(&[("file", None, None, b"teks")], &[("file", 100)]).await;
        let up = form.last_file("file").unwrap();
        assert_eq!(up.filename, None);
        assert_eq!(up.data, b"teks");
        assert!(form.fields.is_empty());
    }

    #[tokio::test]
    async fn oversized_text_field_is_a_bare_detail_400() {
        let big = vec![b'a'; MAX_FIELD_BYTES + 1];
        let (_, result) = run(body_of(&[("t", None, None, &big)]), 8192, &[]).await;
        match result.unwrap().unwrap_err() {
            Rejection::Detail(status, msg) => {
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(msg, "Part exceeded maximum size of 1024KB.");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn too_many_parts_is_a_bare_detail_400() {
        let parts: Vec<Part<'_>> = (0..=MAX_PARTS)
            .map(|_| ("a", None, None, &b"1"[..]))
            .collect();
        let (_, result) = run(body_of(&parts), 4096, &[]).await;
        match result.unwrap().unwrap_err() {
            Rejection::Detail(status, msg) => {
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(msg, "Too many fields. Maximum number of fields is 1000.");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn truncated_body_is_invalid_request() {
        let mut body = body_of(&[("images", Some("a.jpg"), None, b"abcdef")]);
        body.truncate(body.len() - 30);
        let (_, result) = run(body, 64, &[("images", 100)]).await;
        match result.unwrap().unwrap_err() {
            Rejection::Api(e) => {
                assert_eq!((e.status, e.code), (422, "invalid_request"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn rejection_renders_both_shapes() {
        let (status, body) =
            json_of(Rejection::Detail(StatusCode::BAD_REQUEST, "x".into()).into_response()).await;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, json!({"detail": "x"}))
        );
        let (status, body) = json_of(Rejection::from(ApiError::internal()).into_response()).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"]["code"], "internal_error");
    }
}
