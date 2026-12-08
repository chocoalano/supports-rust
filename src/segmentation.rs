//! Probabilitas VAD -> potongan ucapan. Tiap potongan ditranskripsi sendiri sehingga
//! tidak ada segmen yang melintasi jeda panjang.

/// Jumlah sampel 16 kHz yang dinilai Silero per probabilitas.
pub const WINDOW: usize = 512;

/// Rentang sampel [start, end) pada audio asli.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
}

const SAMPLES_PER_MS: usize = 16;
// Nilai bawaan `faster_whisper` yang dipakai layanan lama.
const THRESHOLD: f32 = 0.5;
const NEG_THRESHOLD: f32 = 0.35;
const MIN_SILENCE: usize = 2_000 * SAMPLES_PER_MS;
const PAD: usize = 400 * SAMPLES_PER_MS;

/// `probs[i]` menilai sampel `i * WINDOW ..`; `total` adalah jumlah sampel audio.
pub fn speech_chunks(probs: &[f32], total: usize) -> Vec<Chunk> {
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut start = None;
    let mut silence_from = None;
    for (i, &p) in probs.iter().enumerate() {
        let at = i * WINDOW;
        if p >= THRESHOLD {
            silence_from = None;
            start.get_or_insert(at);
        } else if p < NEG_THRESHOLD
            && let Some(begin) = start
        {
            let end = *silence_from.get_or_insert(at);
            if at - end >= MIN_SILENCE {
                chunks.push(Chunk { start: begin, end });
                start = None;
                silence_from = None;
            }
        }
    }
    if let Some(begin) = start
        && begin < total
    {
        chunks.push(Chunk {
            start: begin,
            end: total,
        });
    }
    // Jarak antar potongan selalu >= MIN_SILENCE > 2 * PAD, jadi bantalan tidak tumpang tindih.
    for chunk in &mut chunks {
        chunk.start = chunk.start.saturating_sub(PAD);
        chunk.end = (chunk.end + PAD).min(total);
    }
    chunks
}

impl Chunk {
    /// Detik relatif terhadap potongan ini -> (awal, akhir) detik pada audio asli.
    pub fn to_original(self, start: f64, end: f64) -> (f64, f64) {
        const RATE: f64 = 16_000.0;
        let offset = self.start as f64 / RATE;
        let length = (self.end - self.start) as f64 / RATE;
        let start = start.clamp(0.0, length);
        let end = end.clamp(start, length);
        (offset + start, offset + end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: usize = 16_000;

    /// Probabilitas dari daftar (jumlah window, nilai).
    fn probs(runs: &[(usize, f32)]) -> Vec<f32> {
        runs.iter()
            .flat_map(|&(n, p)| std::iter::repeat_n(p, n))
            .collect()
    }

    #[test]
    fn silence_has_no_speech() {
        assert!(speech_chunks(&probs(&[(100, 0.01)]), 100 * WINDOW).is_empty());
    }

    #[test]
    fn speech_is_padded_by_400ms_inside_the_audio() {
        let p = probs(&[(100, 0.0), (50, 0.9), (200, 0.0)]);
        let got = speech_chunks(&p, p.len() * WINDOW);
        assert_eq!(
            got,
            vec![Chunk {
                start: 100 * WINDOW - SR * 2 / 5,
                end: 150 * WINDOW + SR * 2 / 5
            }]
        );
    }

    #[test]
    fn pauses_shorter_than_two_seconds_stay_in_one_chunk() {
        // 30 window = 0,96 detik
        let p = probs(&[(50, 0.9), (30, 0.0), (50, 0.9)]);
        let got = speech_chunks(&p, p.len() * WINDOW);
        assert_eq!(
            got,
            vec![Chunk {
                start: 0,
                end: p.len() * WINDOW
            }]
        );
    }

    #[test]
    fn long_pauses_split_chunks() {
        // 100 window = 3,2 detik
        let p = probs(&[(50, 0.9), (100, 0.0), (50, 0.9)]);
        let got = speech_chunks(&p, p.len() * WINDOW);
        assert_eq!(
            got,
            vec![
                Chunk {
                    start: 0,
                    end: 50 * WINDOW + SR * 2 / 5
                },
                Chunk {
                    start: 150 * WINDOW - SR * 2 / 5,
                    end: p.len() * WINDOW
                },
            ]
        );
    }

    #[test]
    fn a_dip_that_stays_above_the_lower_threshold_does_not_end_speech() {
        let p = probs(&[(10, 0.9), (100, 0.4), (10, 0.9)]);
        assert_eq!(speech_chunks(&p, p.len() * WINDOW).len(), 1);
    }

    #[test]
    fn the_last_window_may_be_partial() {
        let p = probs(&[(3, 0.9)]);
        assert_eq!(
            speech_chunks(&p, 1100),
            vec![Chunk {
                start: 0,
                end: 1100
            }]
        );
    }

    #[test]
    fn times_are_offset_to_the_original_timeline() {
        let chunk = Chunk {
            start: 63 * SR,
            end: 66 * SR,
        };
        assert_eq!(chunk.to_original(0.25, 2.75), (63.25, 65.75));
    }

    #[test]
    fn times_never_leave_their_chunk() {
        // Whisper dapat memberi timestamp di bantalan 30 detik.
        let chunk = Chunk {
            start: SR,
            end: 3 * SR,
        };
        assert_eq!(chunk.to_original(1.5, 29.0), (2.5, 3.0));
        assert_eq!(chunk.to_original(10.0, 12.0), (3.0, 3.0));
        assert_eq!(chunk.to_original(1.0, 0.5), (2.0, 2.0));
    }
}
