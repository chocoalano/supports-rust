//! Status yang ditampilkan: gabungan pengelola layanan dan jawaban API.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::service::State;
use crate::settings::Endpoint;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Down,
    Ready,
    Unready(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    Stopped,
    Starting,
    Ready,
    Problem(String),
}

/// `GET <prefix>/speech/ready` lewat loopback.
pub fn probe(endpoint: &Endpoint, timeout: Duration) -> Health {
    let ask = || -> std::io::Result<String> {
        let address = endpoint
            .address
            .to_socket_addrs()?
            .next()
            .ok_or(std::io::ErrorKind::AddrNotAvailable)?;
        let mut stream = TcpStream::connect_timeout(&address, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        // Satu kali tulis: `write!` langsung ke soket memecahnya menjadi banyak paket.
        let request = format!(
            "GET {}/speech/ready HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            endpoint.api_prefix, endpoint.address
        );
        stream.write_all(request.as_bytes())?;
        let mut response = String::new();
        stream.take(64 * 1024).read_to_string(&mut response)?;
        Ok(response)
    };
    let Ok(response) = ask() else {
        return Health::Down;
    };
    match response.split_whitespace().nth(1) {
        Some("200") => Health::Ready,
        _ => {
            let reason = response
                .split_once("\"reason\":\"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map_or("jawaban tidak dikenal", |(reason, _)| reason);
            Health::Unready(reason.to_string())
        }
    }
}

fn explain(reason: &str) -> String {
    match reason {
        "model_not_provisioned" => "Model tidak ditemukan; pasang ulang aplikasi",
        "model_not_verified" => "Model rusak; pasang ulang aplikasi",
        "model_incompatible" => "Model tidak cocok dengan versi layanan",
        "engine_not_installed" => "Pustaka mesin gagal dimuat; pasang ulang aplikasi",
        "engine_failed_to_load" => "Mesin transkripsi gagal membuka model; lihat log",
        "cpu_not_supported" => "CPU komputer ini tidak didukung (butuh AVX2)",
        "disabled" => "Transkripsi dimatikan di konfigurasi",
        other => return format!("Layanan belum siap: {other}"),
    }
    .to_string()
}

pub fn combine(state: &State, health: &Health) -> Status {
    match (state, health) {
        (State::NotInstalled, _) => Status::NotInstalled,
        (State::Stopped, _) => Status::Stopped,
        (State::Failed(message), _) => Status::Problem(message.clone()),
        (State::Running, Health::Ready) => Status::Ready,
        (State::Running, Health::Down) => Status::Starting,
        (State::Running, Health::Unready(reason)) if reason == "loading" => Status::Starting,
        (State::Running, Health::Unready(reason)) => Status::Problem(explain(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn answering(status: &str, body: &str) -> Endpoint {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let n = stream.read(&mut request).unwrap();
            assert!(
                String::from_utf8_lossy(&request[..n]).starts_with("GET /api/v1/speech/ready ")
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        Endpoint {
            address,
            api_prefix: "/api/v1".into(),
            api_key: None,
        }
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn the_api_answer_is_understood() {
        assert_eq!(probe(&answering("200 OK", "{}"), WAIT), Health::Ready);
        let reason = r#"{"status":"not_ready","stt":{"reason":"model_not_provisioned"}}"#;
        assert_eq!(
            probe(&answering("503 Service Unavailable", reason), WAIT),
            Health::Unready("model_not_provisioned".into())
        );
    }

    #[test]
    fn nothing_listening_is_down() {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .to_string();
        let endpoint = Endpoint {
            address,
            api_prefix: "/api/v1".into(),
            api_key: None,
        };
        assert_eq!(probe(&endpoint, WAIT), Health::Down);
    }

    #[test]
    fn another_program_on_the_port_does_not_count_as_our_service() {
        assert_eq!(combine(&State::Stopped, &Health::Ready), Status::Stopped);
    }

    #[test]
    fn a_running_service_is_starting_until_it_is_ready() {
        let running = State::Running;
        assert_eq!(combine(&running, &Health::Down), Status::Starting);
        assert_eq!(
            combine(&running, &Health::Unready("loading".into())),
            Status::Starting
        );
        assert_eq!(combine(&running, &Health::Ready), Status::Ready);
        assert!(matches!(
            combine(&running, &Health::Unready("model_not_provisioned".into())),
            Status::Problem(m) if m.contains("Model")
        ));
        assert!(matches!(
            combine(&State::Failed("kode 3".into()), &Health::Down),
            Status::Problem(_)
        ));
        assert_eq!(
            combine(&State::NotInstalled, &Health::Down),
            Status::NotInstalled
        );
    }
}
