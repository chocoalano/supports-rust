//! Log pemakaian CPU dan RAM: ditulis layanan, dibaca jendela kontrol.

use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "penggunaan.csv";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Detik sejak 1970 (UTC).
    pub time: u64,
    /// Persen dari seluruh inti komputer, 0 sampai 100.
    pub service_cpu: f32,
    pub service_mb: u32,
    pub system_cpu: f32,
    pub system_mb: u32,
    pub total_mb: u32,
}

/// Berkas pemakaian berada di sebelah log layanan.
pub fn path_beside(log_file: &Path) -> PathBuf {
    log_file.with_file_name(FILE_NAME)
}

const HEADER: &str = "waktu_utc,unix,cpu_layanan_persen,ram_layanan_mb,cpu_komputer_persen,ram_komputer_mb,ram_total_mb";

fn previous(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// `2026-12-08T09:30:00Z`. Kalender dari algoritme `civil_from_days` Howard Hinnant.
fn utc(unix: u64) -> String {
    let (days, seconds) = (unix / 86_400, unix % 86_400);
    let z = days as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Menambah satu baris; berkas yang sudah mencapai `max_bytes` disisihkan menjadi `.1`.
pub fn append(path: &Path, sample: &Sample, max_bytes: u64) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= max_bytes) {
        std::fs::rename(path, previous(path))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let mut text = String::new();
    if file.metadata()?.len() == 0 {
        text = format!("{HEADER}\n");
    }
    let s = sample;
    text.push_str(&format!(
        "{},{},{:.1},{},{:.1},{},{}\n",
        utc(s.time),
        s.time,
        s.service_cpu,
        s.service_mb,
        s.system_cpu,
        s.system_mb,
        s.total_mb
    ));
    file.write_all(text.as_bytes())
}

fn parse_line(line: &str) -> Option<Sample> {
    let mut fields = line.split(',').skip(1);
    let mut next = || fields.next();
    let sample = Sample {
        time: next()?.parse().ok()?,
        service_cpu: next()?.parse().ok()?,
        service_mb: next()?.parse().ok()?,
        system_cpu: next()?.parse().ok()?,
        system_mb: next()?.parse().ok()?,
        total_mb: next()?.parse().ok()?,
    };
    next().is_none().then_some(sample)
}

fn read(path: &Path) -> Vec<Sample> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    // Yang sesudah baris baru terakhir belum selesai ditulis.
    let complete = &text[..text.rfind('\n').map_or(0, |end| end + 1)];
    complete.lines().filter_map(parse_line).collect()
}

/// Sampel sejak `since`, urut waktu. Baris rusak atau setengah tertulis dilewati.
pub fn read_since(path: &Path, since: u64) -> Vec<Sample> {
    let mut samples = read(path);
    // Berkas lama hanya dibaca bila yang sekarang belum mencakup seluruh rentang.
    if samples.first().is_none_or(|s| s.time > since) {
        let mut older = read(&previous(path));
        older.append(&mut samples);
        samples = older;
    }
    samples.retain(|s| s.time >= since);
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: u64) -> Sample {
        Sample {
            time,
            service_cpu: 12.5,
            service_mb: 640,
            system_cpu: 33.5,
            system_mb: 9_000,
            total_mb: 16_384,
        }
    }

    fn times(samples: &[Sample]) -> Vec<u64> {
        samples.iter().map(|s| s.time).collect()
    }

    #[test]
    fn a_sample_survives_the_trip_through_a_readable_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baru").join(FILE_NAME);
        // 29 Februari tahun kabisat: penanggalan di kolom pertama harus tepat.
        let first = at(951_782_400 + 3_661);
        append(&path, &first, 1 << 20).unwrap();
        append(&path, &at(first.time + 2), 1 << 20).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "waktu_utc,unix,cpu_layanan_persen,ram_layanan_mb,cpu_komputer_persen,ram_komputer_mb,ram_total_mb"
        );
        assert_eq!(
            lines.next().unwrap(),
            "2000-02-29T01:01:01Z,951786061,12.5,640,33.5,9000,16384"
        );
        assert_eq!(read_since(&path, 0), [first, at(first.time + 2)]);
    }

    #[test]
    fn broken_and_half_written_lines_are_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(FILE_NAME);
        append(&path, &at(100), 1 << 20).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        // Baris terakhir belum selesai: angkanya terpotong tetapi tampak sah.
        write!(file, "sampah\nx,200,1,2,3\ny,300,1.0,2,3.0,4,5").unwrap();
        assert_eq!(times(&read_since(&path, 0)), [100]);
        assert!(read_since(&temp.path().join("tidak-ada.csv"), 0).is_empty());
    }

    #[test]
    fn a_full_file_moves_aside_and_is_still_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(FILE_NAME);
        for time in 1..=6 {
            append(&path, &at(time), 200).unwrap();
        }
        let previous = temp.path().join("penggunaan.csv.1");
        assert!(previous.is_file());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("waktu_utc,")
        );
        let kept = times(&read_since(&path, 0));
        assert!(kept.len() >= 3 && kept.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*kept.last().unwrap(), 6);
        assert!(
            kept.len() > std::fs::read_to_string(&path).unwrap().lines().count() - 1,
            "berkas lama ikut dibaca"
        );
    }

    #[test]
    fn only_the_requested_period_is_returned() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(FILE_NAME);
        for time in [10, 20, 30] {
            append(&path, &at(time), 1 << 20).unwrap();
        }
        assert_eq!(times(&read_since(&path, 20)), [20, 30]);
    }
}
