//! PCM ke MP3, format keluaran yang diharapkan pemanggil layanan lama.

use mp3lame_encoder::{Bitrate, Builder, FlushNoGap, MonoPcm, Quality, max_required_buffer_size};

use super::Pcm;

/// `gain` 1.0 berarti apa adanya; hasilnya dipotong di batas 16-bit.
pub fn encode(pcm: &Pcm, gain: f32) -> Result<Vec<u8>, String> {
    if pcm.samples.is_empty() {
        return Err("MP3: tidak ada audio".into());
    }
    let failed = |e: &dyn std::fmt::Debug| format!("MP3: {e:?}");
    let mut builder = Builder::new().ok_or("MP3: encoder tidak bisa dibuat")?;
    builder.set_num_channels(1).map_err(|e| failed(&e))?;
    builder.set_sample_rate(pcm.rate).map_err(|e| failed(&e))?;
    builder.set_brate(Bitrate::Kbps64).map_err(|e| failed(&e))?;
    builder.set_quality(Quality::Good).map_err(|e| failed(&e))?;
    let mut encoder = builder.build().map_err(|e| failed(&e))?;

    let samples: Vec<i16> = pcm
        .samples
        .iter()
        .map(|s| (s * gain * 32_767.0).clamp(-32_768.0, 32_767.0) as i16)
        .collect();
    let mut out = Vec::with_capacity(max_required_buffer_size(samples.len()));
    encoder
        .encode_to_vec(MonoPcm(&samples), &mut out)
        .map_err(|e| failed(&e))?;
    // Sisa frame butuh sampai 7200 byte.
    out.reserve(7_200);
    encoder
        .flush_to_vec::<FlushNoGap>(&mut out)
        .map_err(|e| failed(&e))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: usize) -> Pcm {
        let rate = 44_100;
        Pcm {
            samples: (0..rate * seconds)
                .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5)
                .collect(),
            rate: rate as u32,
        }
    }

    #[test]
    fn audio_becomes_an_mp3_stream() {
        let mp3 = encode(&tone(1), 1.0).unwrap();
        // Sinkronisasi frame MPEG, atau tag ID3 di depannya.
        assert!(
            mp3.starts_with(b"ID3") || (mp3[0] == 0xFF && mp3[1] & 0xE0 == 0xE0),
            "awal: {:?}",
            &mp3[..4]
        );
        // 1 detik pada 64 kbps sekitar 8 KB.
        assert!((6_000..12_000).contains(&mp3.len()), "{}", mp3.len());
    }

    #[test]
    fn empty_audio_is_refused() {
        let pcm = Pcm {
            samples: Vec::new(),
            rate: 44_100,
        };
        assert!(encode(&pcm, 1.0).is_err());
    }
}
