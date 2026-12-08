//! Basis pengetahuan chatbot lewat API layanan di loopback.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::settings::Endpoint;

/// Batas yang sama dengan layanan, supaya berkas bermasalah disebut sebelum dikirim.
const MAX_FILE: u64 = 1 << 20;
const MAX_FILES: usize = 100;
const MAX_BATCH: u64 = 19 << 20;
/// Menyusun embedding banyak dokumen di CPU bisa lama.
const TIMEOUT: Duration = Duration::from_secs(600);

/// Untuk siapa sebuah dokumen; nilainya sama dengan yang diterima layanan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    #[default]
    Cs,
    Pelatihan,
    Panduan,
}

impl Category {
    pub const ALL: [Category; 3] = [Category::Cs, Category::Pelatihan, Category::Panduan];

    fn wire(self) -> &'static str {
        match self {
            Category::Cs => "cs",
            Category::Pelatihan => "pelatihan",
            Category::Panduan => "panduan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Category::Cs => "Chatbot CS",
            Category::Pelatihan => "Pelatihan karyawan",
            Category::Panduan => "Panduan aplikasi",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub source: String,
    pub words: u64,
    pub chunks: u64,
    pub created_at: u64,
    #[serde(default)]
    pub category: Category,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Chatbot belum selesai dimuat; tanyakan lagi nanti.
    Loading,
    Message(String),
}

fn message(text: impl Into<String>) -> Failure {
    Failure::Message(text.into())
}

fn exchange(
    endpoint: &Endpoint,
    request: &str,
    headers: &str,
    body: &[u8],
) -> std::io::Result<Vec<u8>> {
    let address = endpoint
        .address
        .to_socket_addrs()?
        .next()
        .ok_or(std::io::ErrorKind::AddrNotAvailable)?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let head = format!(
        "{request} HTTP/1.1\r\nHost: {}\r\nX-API-Key: {}\r\n{headers}Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        endpoint.address,
        endpoint.api_key.as_deref().unwrap_or_default(),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    let mut response = Vec::new();
    stream.take(8 << 20).read_to_end(&mut response)?;
    Ok(response)
}

fn call(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    headers: &str,
    body: &[u8],
) -> Result<Value, Failure> {
    let request = format!("{method} {}{path}", endpoint.api_prefix);
    let response = exchange(endpoint, &request, headers, body)
        .map_err(|e| message(format!("Layanan tidak menjawab ({e}). Tekan Start dahulu.")))?;
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| message("Jawaban layanan tidak dikenali."))?;
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if status == 200 {
        Ok(value)
    } else {
        Err(refusal(status, &value["error"]))
    }
}

fn refusal(status: u16, error: &Value) -> Failure {
    let said = error["message"].as_str().unwrap_or_default();
    match error["code"].as_str().unwrap_or_default() {
        "chat_disabled" => message("Chatbot dimatikan (FSA_CHAT_ENABLED=false di esas.env)."),
        "chat_unavailable" => match error["details"]["reason"].as_str().unwrap_or_default() {
            "loading" => Failure::Loading,
            "kb_not_writable" => message("Folder basis pengetahuan tidak bisa ditulis."),
            reason => message(format!(
                "Model chatbot belum lengkap atau rusak ({reason}); pasang ulang aplikasi."
            )),
        },
        _ if status == 401 => message("API key tidak diterima; Restart layanan."),
        _ if status == 429 => message("Terlalu banyak permintaan; coba lagi sebentar."),
        _ => match error["details"]["file"].as_str() {
            Some(file) => message(format!("{file}: {said}")),
            None => message(format!("Ditolak layanan ({status}). {said}")),
        },
    }
}

pub fn list(endpoint: &Endpoint) -> Result<Vec<Document>, Failure> {
    let value = call(endpoint, "GET", "/kb/list", "", b"")?;
    serde_json::from_value(value["documents"].clone())
        .map_err(|_| message("Daftar dokumen tidak dikenali."))
}

pub fn delete(endpoint: &Endpoint, id: &str) -> Result<(), Failure> {
    call(endpoint, "DELETE", &format!("/kb/{id}"), "", b"").map(drop)
}

/// Nama dan isi satu berkas yang layak dikirim.
fn read(path: &Path) -> Result<(String, Vec<u8>), Failure> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = name.to_lowercase();
    if !(lower.ends_with(".md") || lower.ends_with(".txt")) {
        return Err(message(format!("{name}: hanya berkas .md atau .txt.")));
    }
    let failed = |e: std::io::Error| message(format!("{name}: {e}"));
    if std::fs::metadata(path).map_err(failed)?.len() > MAX_FILE {
        return Err(message(format!("{name}: lebih besar dari 1 MB.")));
    }
    let content = std::fs::read(path).map_err(failed)?;
    let name = name.replace(['"', '\r', '\n'], "_");
    Ok((name, content))
}

/// Mengunggah semua berkas; hasilnya jumlah dokumen yang tersimpan.
pub fn upload(
    endpoint: &Endpoint,
    files: &[PathBuf],
    category: Category,
) -> Result<usize, Failure> {
    let files = files
        .iter()
        .map(|path| read(path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut stored = 0;
    let mut rest = files.as_slice();
    while !rest.is_empty() {
        let mut size = 0;
        let count = rest
            .iter()
            .take(MAX_FILES)
            .take_while(|(_, content)| {
                size += content.len() as u64;
                size <= MAX_BATCH
            })
            .count();
        let (batch, later) = rest.split_at(count);
        stored += send(endpoint, batch, category)?;
        rest = later;
    }
    Ok(stored)
}

fn send(
    endpoint: &Endpoint,
    files: &[(String, Vec<u8>)],
    category: Category,
) -> Result<usize, Failure> {
    // Batas acak supaya tidak pernah muncul di dalam isi berkas.
    let boundary = format!("esas-{}", crate::settings::new_api_key());
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"category\"\r\n\r\n{}\r\n",
        category.wire()
    )
    .into_bytes();
    for (name, content) in files {
        let part = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; \
             filename=\"{name}\"\r\nContent-Type: text/markdown\r\n\r\n"
        );
        body.extend_from_slice(part.as_bytes());
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let header = format!("Content-Type: multipart/form-data; boundary={boundary}\r\n");
    let value = call(endpoint, "POST", "/kb/ingest", &header, &body)?;
    Ok(value["documents"].as_array().map_or(0, Vec::len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Layanan tiruan: menjawab tiap permintaan dengan jawaban berikutnya dalam daftar.
    fn service(answers: &[(u16, &str)]) -> (Endpoint, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answers: Vec<(u16, String)> =
            answers.iter().map(|(s, b)| (*s, b.to_string())).collect();
        let record = seen.clone();
        std::thread::spawn(move || {
            for ((status, body), stream) in answers.into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push_str(&line);
                }
                let length = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(String::from)
                    })
                    .map_or(0, |v| v.trim().parse().unwrap());
                let mut content = vec![0; length];
                reader.read_exact(&mut content).unwrap();
                record
                    .lock()
                    .unwrap()
                    .push(head + "\n" + &String::from_utf8_lossy(&content));
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let endpoint = Endpoint {
            address,
            api_prefix: "/api/v1".into(),
            api_key: Some("kunci".into()),
        };
        (endpoint, seen)
    }

    const LIST: &str = r#"{"documents":[{"id":"a1","title":"Pengiriman","source":"kirim.md",
        "words":33,"chunks":1,"created_at":100}],"total":1}"#;

    #[test]
    fn documents_are_listed_with_the_api_key() {
        let (endpoint, seen) = service(&[(200, LIST)]);
        let documents = list(&endpoint).unwrap();
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0].title, "Pengiriman");
        assert_eq!(documents[0].category, Category::Cs);
        assert_eq!(
            (
                documents[0].words,
                documents[0].chunks,
                documents[0].created_at
            ),
            (33, 1, 100)
        );
        let request = seen.lock().unwrap()[0].clone();
        assert!(
            request.starts_with("GET /api/v1/kb/list HTTP/1.1"),
            "{request}"
        );
        assert!(request.contains("X-API-Key: kunci"), "{request}");
    }

    #[test]
    fn a_listed_document_says_what_it_is_for() {
        let list_of_one = LIST.replace("\"words\":33", "\"category\":\"panduan\",\"words\":33");
        let (endpoint, _) = service(&[(200, &list_of_one)]);
        assert_eq!(list(&endpoint).unwrap()[0].category, Category::Panduan);
    }

    #[test]
    fn several_files_go_up_in_one_request() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("Pengiriman ü.md");
        let second = temp.path().join("garansi.TXT");
        std::fs::write(&first, "Isi pertama ü").unwrap();
        std::fs::write(&second, "Isi kedua").unwrap();
        let (endpoint, seen) = service(&[(200, r#"{"documents":[{},{}]}"#)]);
        assert_eq!(
            upload(&endpoint, &[first, second], Category::Pelatihan).unwrap(),
            2
        );
        let request = seen.lock().unwrap()[0].clone();
        assert!(request.starts_with("POST /api/v1/kb/ingest HTTP/1.1"));
        assert!(request.contains("multipart/form-data; boundary="));
        for part in [
            "filename=\"Pengiriman ü.md\"",
            "Isi pertama ü",
            "filename=\"garansi.TXT\"",
            "Isi kedua",
            "name=\"category\"\r\n\r\npelatihan\r\n",
        ] {
            assert!(request.contains(part), "{part}: {request}");
        }
    }

    #[test]
    fn a_big_collection_is_split_into_requests_the_service_accepts() {
        let temp = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..150)
            .map(|i| {
                let path = temp.path().join(format!("{i}.md"));
                std::fs::write(&path, "isi").unwrap();
                path
            })
            .collect();
        let (endpoint, seen) = service(&[
            (200, r#"{"documents":[{}]}"#),
            (200, r#"{"documents":[{}]}"#),
        ]);
        assert_eq!(upload(&endpoint, &files, Category::Cs).unwrap(), 2);
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].matches("filename=").count(), 100);
        assert_eq!(seen[1].matches("filename=").count(), 50);
    }

    #[test]
    fn unusable_files_are_named_before_anything_is_sent() {
        let temp = tempfile::tempdir().unwrap();
        let good = temp.path().join("a.md");
        let wrong = temp.path().join("foto.png");
        let big = temp.path().join("besar.md");
        std::fs::write(&good, "isi").unwrap();
        std::fs::write(&wrong, "isi").unwrap();
        std::fs::write(&big, vec![b'a'; (1 << 20) + 1]).unwrap();
        let (endpoint, seen) = service(&[]);
        for (bad, word) in [(wrong, "foto.png"), (big, "besar.md")] {
            let error = upload(&endpoint, &[good.clone(), bad], Category::Cs).unwrap_err();
            let Failure::Message(text) = error else {
                panic!("{error:?}")
            };
            assert!(text.contains(word), "{text}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_document_is_deleted_by_its_id() {
        let (endpoint, seen) = service(&[(200, r#"{"deleted":"a1"}"#)]);
        delete(&endpoint, "a1").unwrap();
        assert!(seen.lock().unwrap()[0].starts_with("DELETE /api/v1/kb/a1 HTTP/1.1"));
    }

    #[test]
    fn refusals_are_said_in_words_and_loading_is_told_apart() {
        let unavailable = |reason: &str| {
            format!(
                r#"{{"error":{{"code":"chat_unavailable","message":"x","details":{{"reason":"{reason}"}}}}}}"#
            )
        };
        let loading = unavailable("loading");
        let missing = unavailable("model_not_provisioned");
        let (endpoint, _) = service(&[
            (503, &loading),
            (503, &missing),
            (
                503,
                r#"{"error":{"code":"chat_disabled","message":"x","details":{}}}"#,
            ),
            (
                422,
                r#"{"error":{"code":"invalid_request","message":"The file is empty.","details":{"file":"a.md"}}}"#,
            ),
        ]);
        assert_eq!(list(&endpoint).unwrap_err(), Failure::Loading);
        let said = |result: Result<Vec<Document>, Failure>| match result {
            Err(Failure::Message(text)) => text,
            other => panic!("{other:?}"),
        };
        assert!(said(list(&endpoint)).contains("pasang ulang"));
        assert!(said(list(&endpoint)).contains("dimatikan"));
        let text = said(list(&endpoint));
        assert!(text.contains("a.md") && text.contains("empty"), "{text}");

        let nobody = Endpoint {
            address: "127.0.0.1:1".into(),
            ..endpoint
        };
        assert!(said(list(&nobody)).contains("Start"));
    }
}
