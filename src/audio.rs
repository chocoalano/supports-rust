//! WAV PCM -> mono 16 kHz f32.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::ApiError;

pub const SAMPLE_RATE: u32 = 16_000;

const MIN_RATE: u32 = 4_000;
const MAX_RATE: u32 = 192_000;
const MAX_CHANNELS: u16 = 32;
/// Frame yang dibaca per blok.
const BLOCK: usize = 16_384;

fn unprocessable(code: &'static str, message: &str) -> ApiError {
    ApiError::new(422, code, message)
}

fn unreadable() -> ApiError {
    unprocessable("audio_decode_failed", "The audio could not be read.").with("container", "wav")
}

fn too_long(seconds: f64, max: f64) -> ApiError {
    unprocessable(
        "audio_too_long",
        &format!("Audio is longer than the maximum of {max} seconds."),
    )
    .with("max_seconds", max)
    .with("duration_seconds", (seconds * 1000.0).round() / 1000.0)
    .with("measured", "metadata")
}

#[derive(Clone, Copy)]
struct Format {
    float: bool,
    channels: usize,
    rate: u32,
    /// Byte per sampel per kanal.
    width: usize,
}

fn parse_fmt(body: &[u8]) -> Result<Format, ApiError> {
    if body.len() < 16 {
        return Err(unreadable());
    }
    let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
    let mut tag = u16_at(0);
    let channels = u16_at(2);
    let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
    let bits = u16_at(14);
    if tag == 0xFFFE {
        if body.len() < 26 {
            return Err(unreadable());
        }
        tag = u16_at(24);
    }
    let supported = match tag {
        1 => matches!(bits, 8 | 16 | 24 | 32),
        3 => matches!(bits, 32 | 64),
        _ => false,
    };
    if !supported {
        return Err(unprocessable(
            "audio_decode_failed",
            "The audio uses a codec this server cannot decode.",
        )
        .with("container", "wav")
        .with("reason", "codec_not_supported"));
    }
    if !(1..=MAX_CHANNELS).contains(&channels) || !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(unreadable());
    }
    Ok(Format {
        float: tag == 3,
        channels: channels as usize,
        rate,
        width: bits as usize / 8,
    })
}

/// Posisi di awal data, formatnya, dan panjang data yang benar-benar ada di file.
fn find_data(file: &mut BufReader<File>, length: u64) -> Result<(Format, u64), ApiError> {
    let mut riff = [0u8; 12];
    if file.read_exact(&mut riff).is_err() || &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Err(
            unprocessable("invalid_upload", "Audio is not a recognisable audio file.")
                .with("supported_containers", vec!["wav"]),
        );
    }
    let mut format = None;
    let mut position = 12u64;
    loop {
        let mut header = [0u8; 8];
        file.read_exact(&mut header).map_err(|_| unreadable())?;
        position += 8;
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
        match &header[..4] {
            b"data" => {
                let format = format.ok_or_else(unreadable)?;
                return Ok((format, size.min(length.saturating_sub(position))));
            }
            b"fmt " => {
                let mut body = vec![0u8; size.min(40) as usize];
                file.read_exact(&mut body).map_err(|_| unreadable())?;
                format = Some(parse_fmt(&body)?);
                let rest = size - body.len() as u64 + (size & 1);
                file.seek(SeekFrom::Current(rest as i64))
                    .map_err(|_| unreadable())?;
            }
            _ => {
                file.seek(SeekFrom::Current((size + (size & 1)) as i64))
                    .map_err(|_| unreadable())?;
            }
        }
        position += size + (size & 1);
    }
}

fn sample(bytes: &[u8], format: Format) -> f32 {
    let b = bytes;
    match (format.float, format.width) {
        (false, 1) => (b[0] as f32 - 128.0) / 128.0,
        (false, 2) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
        (false, 3) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
        (false, _) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        (true, width) => {
            let v = if width == 4 {
                f32::from_le_bytes([b[0], b[1], b[2], b[3]])
            } else {
                f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32
            };
            if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }
    }
}

/// Baca WAV menjadi mono 16 kHz. Durasi ditolak dari header sebelum ada yang didekode.
pub fn read_wav(path: &Path, max_seconds: f64) -> Result<Vec<f32>, ApiError> {
    let file = File::open(path).map_err(|_| ApiError::internal())?;
    let length = file.metadata().map_err(|_| ApiError::internal())?.len();
    let mut file = BufReader::new(file);
    let (format, data) = find_data(&mut file, length)?;

    let frame = format.width * format.channels;
    let frames = data / frame as u64;
    if frames == 0 {
        return Err(unprocessable(
            "audio_decode_failed",
            "The file contains no decodable audio.",
        ));
    }
    let seconds = frames as f64 / format.rate as f64;
    if seconds > max_seconds {
        return Err(too_long(seconds, max_seconds));
    }

    let expected = (seconds * SAMPLE_RATE as f64) as usize + 1;
    let mut out = Vec::with_capacity(expected);
    let mut resampler = (format.rate != SAMPLE_RATE).then(|| Resampler::new(format.rate));
    let mut bytes = vec![0u8; BLOCK * frame];
    let mut mono = Vec::with_capacity(BLOCK);
    let mut left = frames;
    while left > 0 {
        let take = left.min(BLOCK as u64) as usize;
        file.read_exact(&mut bytes[..take * frame])
            .map_err(|_| unreadable())?;
        left -= take as u64;
        mono.clear();
        mono.extend(bytes[..take * frame].chunks_exact(frame).map(|f| {
            let sum: f32 = f
                .chunks_exact(format.width)
                .map(|s| sample(s, format))
                .sum();
            sum / format.channels as f32
        }));
        match &mut resampler {
            Some(r) => r.push(&mono, &mut out),
            None => out.extend_from_slice(&mono),
        }
    }
    if let Some(r) = resampler {
        r.finish(&mut out);
    }
    Ok(out)
}

/// Resampler sinc berjendela Kaiser (polyphase) yang bekerja per blok.
struct Resampler {
    /// Posisi input untuk output ke-n adalah n * num / den.
    num: u64,
    den: u64,
    half: usize,
    table: Vec<f32>,
    buffer: Vec<f32>,
    dropped: u64,
    next: u64,
    received: u64,
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    fn new(rate: u32) -> Self {
        let (mut a, mut b) = (rate as u64, SAMPLE_RATE as u64);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let (num, den) = (rate as u64 / a, SAMPLE_RATE as u64 / a);
        let cutoff = (SAMPLE_RATE as f64 / rate as f64).min(1.0) * 0.94;
        let half = (16.0 / cutoff).ceil() as usize;
        const BETA: f64 = 8.6;
        let norm = bessel_i0(BETA);
        let mut table = Vec::with_capacity(den as usize * 2 * half);
        for phase in 0..den {
            let fraction = phase as f64 / den as f64;
            let start = table.len();
            for k in 0..2 * half {
                let x = fraction + half as f64 - 1.0 - k as f64;
                let angle = std::f64::consts::PI * cutoff * x;
                let sinc = if angle == 0.0 {
                    1.0
                } else {
                    angle.sin() / angle
                };
                let r = x / half as f64;
                let window = bessel_i0(BETA * (1.0 - r * r).max(0.0).sqrt()) / norm;
                table.push((cutoff * sinc * window) as f32);
            }
            let sum: f32 = table[start..].iter().sum();
            table[start..].iter_mut().for_each(|v| *v /= sum);
        }
        Self {
            num,
            den,
            half,
            table,
            buffer: vec![0.0; half],
            dropped: 0,
            next: 0,
            received: 0,
        }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.received += input.len() as u64;
        self.buffer.extend_from_slice(input);
        self.drain(u64::MAX, out);
    }

    fn finish(mut self, out: &mut Vec<f32>) {
        let total = (self.received * self.den + self.num / 2) / self.num;
        self.buffer.extend(std::iter::repeat_n(0.0, 2 * self.half));
        self.drain(total, out);
    }

    fn drain(&mut self, limit: u64, out: &mut Vec<f32>) {
        let taps = 2 * self.half;
        while self.next < limit {
            let position = self.next * self.num;
            let (whole, phase) = (position / self.den, (position % self.den) as usize);
            let from = (whole + 1 - self.dropped) as usize;
            if from + taps > self.buffer.len() {
                break;
            }
            let weights = &self.table[phase * taps..(phase + 1) * taps];
            let value = self.buffer[from..from + taps]
                .iter()
                .zip(weights)
                .map(|(s, w)| s * w)
                .sum();
            out.push(value);
            self.next += 1;
        }
        let keep_from = (self.next * self.num / self.den + 1).saturating_sub(self.dropped) as usize;
        let drop = keep_from.min(self.buffer.len());
        self.buffer.drain(..drop);
        self.dropped += drop as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{sine, wav_raw, wav16};

    fn read(bytes: &[u8], max_seconds: f64) -> Result<Vec<f32>, ApiError> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        read_wav(file.path(), max_seconds)
    }

    fn ok(bytes: &[u8]) -> Vec<f32> {
        read(bytes, 60.0).unwrap()
    }

    /// Amplitudo komponen `hz` (korelasi dengan sinus/cosinus), tepi dibuang.
    fn amplitude(samples: &[f32], hz: f64) -> f64 {
        let body = &samples[400..samples.len() - 400];
        let (mut s, mut c) = (0.0, 0.0);
        for (i, v) in body.iter().enumerate() {
            let phase = i as f64 / SAMPLE_RATE as f64 * hz * std::f64::consts::TAU;
            s += *v as f64 * phase.sin();
            c += *v as f64 * phase.cos();
        }
        2.0 * (s * s + c * c).sqrt() / body.len() as f64
    }

    #[test]
    fn mono_16k_passes_through_unchanged() {
        let got = ok(&wav16(1, 16_000, &[0, 16384, -32768, 32767]));
        assert_eq!(got, vec![0.0, 0.5, -1.0, 32767.0 / 32768.0]);
    }

    #[test]
    fn stereo_is_averaged_to_mono() {
        let got = ok(&wav16(2, 16_000, &[16384, 0, -16384, -16384]));
        assert_eq!(got, vec![0.25, -0.5]);
    }

    #[test]
    fn stereo_44k_and_mono_48k_keep_duration_and_pitch() {
        for (channels, rate) in [(2u16, 44_100u32), (1, 48_000), (1, 8_000)] {
            let mono = sine(440.0, rate, 1.0);
            let interleaved: Vec<i16> = mono
                .iter()
                .flat_map(|s| std::iter::repeat_n(*s, channels as usize))
                .collect();
            let got = ok(&wav16(channels, rate, &interleaved));
            assert_eq!(got.len(), 16_000, "{rate} Hz");
            let a = amplitude(&got, 440.0);
            assert!((a - 0.5).abs() < 0.01, "{rate} Hz: amplitudo {a}");
        }
    }

    #[test]
    fn content_above_8k_does_not_alias_into_speech_band() {
        // 12 kHz akan terlipat menjadi 4 kHz tanpa low-pass.
        let got = ok(&wav16(1, 48_000, &sine(12_000.0, 48_000, 1.0)));
        assert!(amplitude(&got, 4_000.0) < 0.005);
    }

    #[test]
    fn other_pcm_depths_decode_to_the_same_level() {
        let u8_pcm = wav_raw(1, 1, 16_000, 8, &[128, 192]);
        let i24 = wav_raw(1, 1, 16_000, 24, &[0, 0, 0, 0, 0, 0x40]);
        let mut i32_data = Vec::new();
        i32_data.extend_from_slice(&0i32.to_le_bytes());
        i32_data.extend_from_slice(&(1i32 << 30).to_le_bytes());
        let i32_pcm = wav_raw(1, 1, 16_000, 32, &i32_data);
        let mut f32_data = Vec::new();
        f32_data.extend_from_slice(&0f32.to_le_bytes());
        f32_data.extend_from_slice(&0.5f32.to_le_bytes());
        let float = wav_raw(3, 1, 16_000, 32, &f32_data);
        for bytes in [u8_pcm, i24, i32_pcm, float] {
            assert_eq!(ok(&bytes), vec![0.0, 0.5]);
        }
    }

    #[test]
    fn wave_format_extensible_pcm_is_accepted() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF\0\0\0\0WAVE");
        // chunk ganjil sebelum fmt: harus dilewati beserta padding-nya
        bytes.extend_from_slice(b"JUNK\x03\0\0\0abc\0");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&40u32.to_le_bytes());
        for v in [0xFFFEu16, 1] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&16_000u32.to_le_bytes());
        bytes.extend_from_slice(&32_000u32.to_le_bytes());
        for v in [2u16, 16, 22, 16] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&4u32.to_le_bytes()); // channel mask
        bytes.extend_from_slice(&1u16.to_le_bytes()); // sub-format PCM
        bytes.extend_from_slice(&[0; 14]);
        bytes.extend_from_slice(b"data\x02\0\0\0");
        bytes.extend_from_slice(&16384i16.to_le_bytes());
        assert_eq!(ok(&bytes), vec![0.5]);
    }

    #[test]
    fn non_wav_is_refused_as_invalid_upload() {
        for bytes in [&b"ID3\x04\0\0\0\0\0\0\0\0"[..], b"not audio at all", b"RIF"] {
            let e = read(bytes, 60.0).unwrap_err();
            assert_eq!((e.status, e.code), (422, "invalid_upload"));
            assert_eq!(
                e.details["supported_containers"],
                serde_json::json!(["wav"])
            );
        }
    }

    #[test]
    fn compressed_wav_codec_is_refused() {
        let e = read(&wav_raw(7, 1, 8_000, 8, &[0; 80]), 60.0).unwrap_err();
        assert_eq!((e.status, e.code), (422, "audio_decode_failed"));
        assert_eq!(e.details["reason"], "codec_not_supported");
    }

    #[test]
    fn broken_headers_and_empty_audio_are_decode_failures() {
        let truncated = wav16(1, 16_000, &[1, 2])[..20].to_vec();
        let empty = wav16(1, 16_000, &[]);
        let no_channels = wav_raw(1, 0, 16_000, 16, &[0; 4]);
        let silly_rate = wav_raw(1, 1, 1, 16, &[0; 4]);
        for bytes in [truncated, empty, no_channels, silly_rate] {
            let e = read(&bytes, 60.0).unwrap_err();
            assert_eq!((e.status, e.code), (422, "audio_decode_failed"));
        }
    }

    #[test]
    fn too_long_audio_is_refused_with_its_length() {
        let e = read(&wav16(1, 16_000, &vec![0; 32_000]), 1.0).unwrap_err();
        assert_eq!((e.status, e.code), (422, "audio_too_long"));
        assert_eq!(e.details["max_seconds"], 1.0);
        assert_eq!(e.details["duration_seconds"], 2.0);
        assert_eq!(e.details["measured"], "metadata");
    }

    #[test]
    fn a_file_cut_short_is_heard_up_to_where_it_ends() {
        // Header menyatakan lebih banyak data daripada yang ada (juga WAV hasil pipe: 0xFFFFFFFF).
        let mut bytes = wav16(1, 16_000, &[16384, 16384]);
        let at = bytes.len() - 8;
        bytes[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read(&bytes, 1.0).unwrap(), vec![0.5, 0.5]);
    }
}
