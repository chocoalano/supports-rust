//! Menyiapkan data grafik pemakaian: rentang, ringkasan, dan penyederhanaan titik.

use crate::usage::Sample;

/// Titik terbanyak yang digambar untuk satu rentang.
const MAX_POINTS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    FiveMinutes,
    Hour,
    Day,
}

impl Range {
    pub const ALL: [Range; 3] = [Range::FiveMinutes, Range::Hour, Range::Day];

    pub fn seconds(self) -> u64 {
        match self {
            Range::FiveMinutes => 300,
            Range::Hour => 3_600,
            Range::Day => 86_400,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Range::FiveMinutes => "5 menit",
            Range::Hour => "1 jam",
            Range::Day => "24 jam",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    /// `None` bila sampel terakhir sudah basi (layanan tidak berjalan).
    pub current: Option<f32>,
    pub average: f32,
    pub peak: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Detik relatif terhadap sekarang; nol atau negatif.
    pub at: f64,
    pub service_cpu: f32,
    pub system_cpu: f32,
    pub service_mb: f32,
    pub system_mb: f32,
}

/// Sampel lebih tua dari ini berarti perekaman sedang berhenti.
const STALE_SECONDS: u64 = 10;

fn within(samples: &[Sample], now: u64, range: Range) -> &[Sample] {
    let since = now.saturating_sub(range.seconds());
    &samples[samples.partition_point(|s| s.time < since)..]
}

pub fn summary(
    samples: &[Sample],
    now: u64,
    range: Range,
    value: fn(&Sample) -> f32,
) -> Option<Summary> {
    let samples = within(samples, now, range);
    let last = samples.last()?;
    let sum: f64 = samples.iter().map(|s| f64::from(value(s))).sum();
    Some(Summary {
        current: (now.saturating_sub(last.time) <= STALE_SECONDS).then(|| value(last)),
        average: (sum / samples.len() as f64) as f32,
        peak: samples.iter().map(value).fold(0.0, f32::max),
    })
}

fn average(bucket: &[Sample], now: u64) -> Point {
    let mean =
        |value: fn(&Sample) -> f64| bucket.iter().map(value).sum::<f64>() / bucket.len() as f64;
    Point {
        at: mean(|s| s.time as f64) - now as f64,
        service_cpu: mean(|s| f64::from(s.service_cpu)) as f32,
        system_cpu: mean(|s| f64::from(s.system_cpu)) as f32,
        service_mb: mean(|s| f64::from(s.service_mb)) as f32,
        system_mb: mean(|s| f64::from(s.system_mb)) as f32,
    }
}

/// Potongan garis: jeda perekaman tidak disambung.
pub fn segments(samples: &[Sample], now: u64, range: Range) -> Vec<Vec<Point>> {
    // Wadah dipatok ke waktu mutlak, bukan ke "sekarang", agar garis tidak bergoyang.
    let width = (range.seconds() / MAX_POINTS).max(1);
    let bucket = |s: &Sample| s.time / width;
    within(samples, now, range)
        .chunk_by(|a, b| b.time.saturating_sub(a.time) <= STALE_SECONDS)
        .map(|segment| {
            segment
                .chunk_by(|a, b| bucket(a) == bucket(b))
                .map(|group| average(group, now))
                .collect()
        })
        .collect()
}

fn comma(value: f32) -> String {
    format!("{value:.1}").replace('.', ",")
}

pub fn percent(value: f32) -> String {
    format!("{} %", comma(value))
}

pub fn memory(megabytes: f32) -> String {
    if megabytes < 1_024.0 {
        format!("{megabytes:.0} MB")
    } else {
        format!("{} GB", comma(megabytes / 1_024.0))
    }
}

pub fn ago(seconds: f64) -> String {
    let total = seconds.abs().round() as u64;
    let (hours, minutes, seconds) = (total / 3_600, total / 60 % 60, total % 60);
    let parts = [(hours, "j"), (minutes, "mnt"), (seconds, "dtk")];
    // Di atas satu jam, detik tidak lagi berarti.
    let parts = if hours > 0 { &parts[..2] } else { &parts[..] };
    let text: Vec<String> = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n} {unit}"))
        .collect();
    if text.is_empty() {
        "sekarang".into()
    } else {
        format!("{} lalu", text.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: u64, cpu: f32) -> Sample {
        Sample {
            time,
            service_cpu: cpu,
            service_mb: 500,
            system_cpu: cpu * 2.0,
            system_mb: 8_000,
            total_mb: 16_000,
        }
    }

    fn cpu(s: &Sample) -> f32 {
        s.service_cpu
    }

    #[test]
    fn the_summary_covers_only_the_chosen_range() {
        let now = 100_000;
        let samples = [
            at(now - 3_000, 90.0),
            at(now - 200, 10.0),
            at(now - 100, 50.0),
            at(now - 2, 30.0),
        ];
        let s = summary(&samples, now, Range::FiveMinutes, cpu).unwrap();
        assert_eq!((s.current, s.average, s.peak), (Some(30.0), 30.0, 50.0));
        let s = summary(&samples, now, Range::Hour, cpu).unwrap();
        assert_eq!((s.average, s.peak), (45.0, 90.0));
        assert_eq!(summary(&[], now, Range::Day, cpu), None);
    }

    #[test]
    fn a_stale_sample_is_not_shown_as_current() {
        let s = summary(&[at(100, 5.0)], 160, Range::Hour, cpu).unwrap();
        assert_eq!((s.current, s.average), (None, 5.0));
    }

    #[test]
    fn a_pause_in_recording_breaks_the_line() {
        let now = 1_000;
        let samples = [at(900, 1.0), at(902, 2.0), at(960, 3.0), at(962, 4.0)];
        let lines = segments(&samples, now, Range::FiveMinutes);
        let positions: Vec<Vec<f64>> = lines
            .iter()
            .map(|l| l.iter().map(|p| p.at).collect())
            .collect();
        assert_eq!(positions, [vec![-100.0, -98.0], vec![-40.0, -38.0]]);
        assert_eq!(lines[0][1].service_cpu, 2.0);
        assert_eq!(lines[0][1].system_cpu, 4.0);
        assert_eq!(lines[0][1].service_mb, 500.0);
        assert_eq!(lines[0][1].system_mb, 8_000.0);
    }

    #[test]
    fn a_long_range_is_averaged_down_to_a_drawable_number_of_points() {
        let now = 200_000;
        // 24 jam, satu sampel tiap 2 detik, bergantian 0 dan 10.
        let samples: Vec<Sample> = (0..43_200)
            .map(|i| at(now - 86_398 + i * 2, if i % 2 == 0 { 0.0 } else { 10.0 }))
            .collect();
        let lines = segments(&samples, now, Range::Day);
        assert_eq!(lines.len(), 1);
        assert!((250..=301).contains(&lines[0].len()), "{}", lines[0].len());
        // Wadah di kedua ujung hanya terisi sebagian.
        let inner = &lines[0][1..lines[0].len() - 1];
        assert!(inner.iter().all(|p| (p.service_cpu - 5.0).abs() < 0.2));
        assert!(lines[0].windows(2).all(|w| w[0].at < w[1].at));
        assert_eq!(segments(&samples, now, Range::FiveMinutes)[0].len(), 151);
    }

    #[test]
    fn numbers_and_times_are_written_the_indonesian_way() {
        assert_eq!(percent(0.0), "0,0 %");
        assert_eq!(percent(12.34), "12,3 %");
        assert_eq!(memory(640.0), "640 MB");
        assert_eq!(memory(1_536.0), "1,5 GB");
        assert_eq!(ago(0.0), "sekarang");
        assert_eq!(ago(-45.0), "45 dtk lalu");
        assert_eq!(ago(-300.0), "5 mnt lalu");
        assert_eq!(ago(-90.0), "1 mnt 30 dtk lalu");
        assert_eq!(ago(-7_200.0), "2 j lalu");
        assert_eq!(ago(-5_400.0), "1 j 30 mnt lalu");
        assert_eq!(Range::Day.label(), "24 jam");
        assert_eq!(Range::ALL.map(Range::seconds), [300, 3_600, 86_400]);
    }
}
