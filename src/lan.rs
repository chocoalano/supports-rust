//! Alamat layanan di jaringan lokal. Komputer lain memanggil layanan dengan IP, dan IP dari DHCP
//! bisa berganti sesudah restart: tanpa catatan, yang terlihat hanya "timeout" di aplikasi.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;

/// IPv4 antarmuka yang dipakai komputer ini keluar. UDP `connect` hanya memilih rute; tidak ada
/// paket yang dikirim. `None` bila komputer tidak punya rute (belum tersambung ke jaringan).
pub fn primary_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Alamat yang perlu dipakai komputer lain untuk menghubungi layanan yang mendengarkan di `listen`.
pub fn reachable_at(listen: SocketAddr, detected: Option<Ipv4Addr>) -> Option<SocketAddr> {
    match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            detected.map(|ip| SocketAddr::new(ip.into(), listen.port()))
        }
        ip if ip.is_loopback() || ip.is_unspecified() => None,
        _ => Some(listen),
    }
}

/// Mencatat `current` di `file` dan mengembalikan alamat sebelumnya bila berbeda. Gagal menulis
/// tidak mengganggu layanan; hasilnya hanya tanpa peringatan.
pub fn remember(file: &Path, current: &str) -> Option<String> {
    let previous = std::fs::read_to_string(file)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    if previous.as_deref() != Some(current) {
        let _ = std::fs::write(file, format!("{current}\n"));
    }
    previous.filter(|previous| previous != current)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_wildcard_listener_is_reached_through_the_detected_lan_address() {
        let lan = Some(Ipv4Addr::new(172, 16, 1, 115));
        assert_eq!(
            reachable_at(addr("0.0.0.0:8002"), lan),
            Some(addr("172.16.1.115:8002"))
        );
        // Tanpa jaringan tidak ada yang bisa dikatakan.
        assert_eq!(reachable_at(addr("0.0.0.0:8002"), None), None);
        // Alamat yang dipilih operator dipakai apa adanya.
        assert_eq!(
            reachable_at(addr("10.0.0.5:8002"), lan),
            Some(addr("10.0.0.5:8002"))
        );
        // Loopback tidak bisa dicapai komputer lain.
        assert_eq!(reachable_at(addr("127.0.0.1:8002"), lan), None);
    }

    #[test]
    fn a_changed_address_is_reported_once_and_then_becomes_the_new_normal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("alamat-terakhir.txt");
        assert_eq!(remember(&file, "172.16.1.115:8002"), None, "pertama kali");
        assert_eq!(remember(&file, "172.16.1.115:8002"), None, "tidak berubah");
        assert_eq!(
            remember(&file, "172.16.1.200:8002").as_deref(),
            Some("172.16.1.115:8002")
        );
        assert_eq!(remember(&file, "172.16.1.200:8002"), None, "sudah dicatat");
    }

    #[test]
    fn an_unwritable_note_does_not_stop_the_service() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            remember(&dir.path().join("tidak/ada/a.txt"), "1.2.3.4:5"),
            None
        );
    }
}
