//! Penilaian keputusan wajah (port `internal/face/scoring.go` dan `format.go`).
//!
//! Hasil harus identik dengan `VerificationService` baseline Python, termasuk kata-kata peringatan
//! byte demi byte.

use serde::{Deserialize, Serialize};

/// Nilai keputusan, sama dengan enum `Decision` baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    #[serde(rename = "match")]
    Match,
    NoMatch,
    Inconclusive,
}

/// Persis setelan yang dibaca `VerificationService` untuk sebuah vonis, dengan arti yang sama.
/// Override per permintaan (`match_threshold`, `min_match_ratio`) diterapkan oleh
/// [`Scoring::with_overrides`], yang menjaga ambang bingkai mengikuti ambang kecocokan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scoring {
    pub match_threshold: f64,
    pub frame_match_threshold: f64,
    pub min_match_ratio: f64,
    pub inconclusive_band: f64,
    pub top_k_ratio: f64,
    pub top_k_min_frames: usize,
    pub min_frames_with_face: usize,
    pub image_top_k_references: usize,
    pub min_reference_matches: usize,
}

impl Scoring {
    pub fn with_overrides(
        mut self,
        match_threshold: Option<f64>,
        min_match_ratio: Option<f64>,
    ) -> Scoring {
        if let Some(t) = match_threshold {
            self.match_threshold = t;
            self.frame_match_threshold = t;
        }
        if let Some(r) = min_match_ratio {
            self.min_match_ratio = r;
        }
        self
    }

    /// Terlalu dekat untuk diputuskan: dalam pita di kedua sisi ambang. Pita 0 mematikannya.
    pub fn too_close_to_call(&self, score: f64) -> bool {
        self.inconclusive_band > 0.0
            && (score - self.match_threshold).abs() <= self.inconclusive_band
    }

    /// Rerata K kemiripan bingkai terbaik, K = max(top_k_min_frames, ceil(top_k_ratio * n)) dibatasi n.
    pub fn aggregate_frames(&self, similarities: &[f64]) -> f64 {
        let n = similarities.len();
        if n == 0 {
            return 0.0;
        }
        let k = self
            .top_k_min_frames
            .max((self.top_k_ratio * n as f64).ceil() as usize)
            .min(n);
        mean_of_best(similarities, k)
    }

    /// Rerata `image_top_k_references` kemiripan terbaik sebuah foto diam.
    pub fn aggregate_references(&self, similarities: &[f64]) -> f64 {
        let n = similarities.len();
        if n == 0 {
            return 0.0;
        }
        let k = self.image_top_k_references.min(n).max(1);
        mean_of_best(similarities, k)
    }

    /// Logistik jarak dari ambang; pada vonis inconclusive keyakinan runtuh ke 0 tepat di ambang.
    pub fn confidence(&self, score: f64, d: Decision) -> f64 {
        let p = 1.0 / (1.0 + (-12.0 * (score - self.match_threshold)).exp());
        match d {
            Decision::Match => p,
            Decision::NoMatch => 1.0 - p,
            Decision::Inconclusive => (2.0 * p - 1.0).abs(),
        }
    }

    /// `VerificationService._decide`: jumlah bingkai berwajah, terambil, dan cocok masuk; vonis keluar.
    /// `warn` dipanggil dengan kata-kata baseline bila menambah peringatan.
    pub fn decide_clip(
        &self,
        score: f64,
        frames_with_face: usize,
        frames_sampled: usize,
        frames_matched: usize,
        warn: &mut dyn FnMut(String),
    ) -> Decision {
        let ratio = if frames_with_face > 0 {
            frames_matched as f64 / frames_with_face as f64
        } else {
            0.0
        };
        if frames_with_face < self.min_frames_with_face {
            warn(format!(
                "Only {frames_with_face} of {frames_sampled} sampled frames contained a face (minimum {}). Ask the user to re-record with the face centred and well lit.",
                self.min_frames_with_face
            ));
            Decision::Inconclusive
        } else if self.too_close_to_call(score) {
            Decision::Inconclusive
        } else if score >= self.match_threshold && ratio >= self.min_match_ratio {
            Decision::Match
        } else if score >= self.match_threshold {
            warn(format!(
                "Only {} of the frames matched (minimum {}); the person may have left the frame.",
                py_percent(ratio),
                py_percent(self.min_match_ratio)
            ));
            Decision::Inconclusive
        } else {
            Decision::NoMatch
        }
    }

    /// `VerificationService._decide_image`.
    pub fn decide_image(
        &self,
        score: f64,
        matched_references: usize,
        warn: &mut dyn FnMut(String),
    ) -> Decision {
        if self.too_close_to_call(score) {
            Decision::Inconclusive
        } else if score >= self.match_threshold && matched_references >= self.min_reference_matches
        {
            Decision::Match
        } else if score >= self.match_threshold {
            warn(format!(
                "Only {matched_references} reference photo(s) matched individually (minimum {}); the capture may be at an unusual angle or badly lit.",
                self.min_reference_matches
            ));
            Decision::Inconclusive
        } else {
            Decision::NoMatch
        }
    }
}

/// Rerata `k` nilai terbesar; urutan menurun yang stabil, dijumlah dari terbesar.
fn mean_of_best(v: &[f64], k: usize) -> f64 {
    let mut c = v.to_vec();
    c.sort_by(|a, b| b.total_cmp(a));
    c.iter().take(k).sum::<f64>() / k as f64
}

/// Seperti `round(x, n)` Python: desimal terwakili yang dibulatkan benar (setengah-ke-genap pada
/// ekspansi desimal eksak), lewat pemformatan Rust yang dibulatkan benar lalu diurai kembali.
pub fn round_decimal(x: f64, places: u32) -> f64 {
    format!("{x:.*}", places as usize).parse().unwrap_or(x)
}

/// `f"{x:.0%}"` Python: kali 100, bulatkan setengah-ke-genap, tanpa desimal.
pub fn py_percent(x: f64) -> String {
    format!("{:.0}%", (x * 100.0).round_ties_even())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCORING_CASES: &str = include_str!("../../tests/fixtures/face/scoring_cases.json");

    #[derive(serde::Deserialize)]
    struct Settings {
        match_threshold: f64,
        frame_match_threshold: f64,
        min_match_ratio: f64,
        inconclusive_band: f64,
        top_k_ratio: f64,
        top_k_min_frames: usize,
        min_frames_with_face: usize,
        image_top_k_references: usize,
        min_reference_matches: usize,
    }

    #[derive(serde::Deserialize)]
    struct Clip {
        score: f64,
        decision: Decision,
        confidence: f64,
        warnings: Vec<String>,
    }

    #[derive(serde::Deserialize)]
    struct Image {
        score: f64,
        matched: usize,
        decision: Decision,
        confidence: f64,
        warnings: Vec<String>,
    }

    #[derive(serde::Deserialize)]
    struct Case {
        settings: Settings,
        sims: Vec<f64>,
        refs: Vec<f64>,
        clip: Clip,
        image: Image,
    }

    /// Uji diferensial: fixture dihasilkan oleh VerificationService baseline Python. Keputusan dan
    /// peringatan harus identik; jumlah titik-mengambang menoleransi 1e-12.
    #[test]
    fn scoring_cases_match_python_baseline() {
        let cases: Vec<Case> = serde_json::from_str(SCORING_CASES).expect("scoring_cases.json");
        assert_eq!(cases.len(), 400);
        const EPS: f64 = 1e-12;
        for (i, c) in cases.iter().enumerate() {
            let st = &c.settings;
            let s = Scoring {
                match_threshold: st.match_threshold,
                frame_match_threshold: st.frame_match_threshold,
                min_match_ratio: st.min_match_ratio,
                inconclusive_band: st.inconclusive_band,
                top_k_ratio: st.top_k_ratio,
                top_k_min_frames: st.top_k_min_frames,
                min_frames_with_face: st.min_frames_with_face,
                image_top_k_references: st.image_top_k_references,
                min_reference_matches: st.min_reference_matches,
            };

            let score = s.aggregate_frames(&c.sims);
            let matched = c
                .sims
                .iter()
                .filter(|&&x| x >= s.frame_match_threshold)
                .count();
            let mut warns = Vec::new();
            let d = s.decide_clip(score, c.sims.len(), c.sims.len(), matched, &mut |w| {
                warns.push(w)
            });
            assert!(
                (score - c.clip.score).abs() <= EPS
                    && d == c.clip.decision
                    && (s.confidence(score, d) - c.clip.confidence).abs() <= EPS
                    && warns == c.clip.warnings,
                "clip case {i}: rust score={score} {d:?} {warns:?} | python score={} {:?} {:?}",
                c.clip.score,
                c.clip.decision,
                c.clip.warnings
            );

            let iscore = s.aggregate_references(&c.refs);
            let im = c
                .refs
                .iter()
                .filter(|&&x| x >= s.frame_match_threshold)
                .count();
            let mut iw = Vec::new();
            let id = s.decide_image(iscore, im, &mut |w| iw.push(w));
            assert!(
                im == c.image.matched
                    && (iscore - c.image.score).abs() <= EPS
                    && id == c.image.decision
                    && (s.confidence(iscore, id) - c.image.confidence).abs() <= EPS
                    && iw == c.image.warnings,
                "image case {i}: rust {iscore} {id:?} {iw:?} | python {} {:?} {:?}",
                c.image.score,
                c.image.decision,
                c.image.warnings
            );
        }
    }

    fn base() -> Scoring {
        Scoring {
            match_threshold: 0.35,
            frame_match_threshold: 0.35,
            min_match_ratio: 0.6,
            inconclusive_band: 0.02,
            top_k_ratio: 0.3,
            top_k_min_frames: 3,
            min_frames_with_face: 3,
            image_top_k_references: 1,
            min_reference_matches: 1,
        }
    }

    /// Batas dinyatakan eksplisit: skor tepat di ambang masuk pita bila pita aktif, dan cocok bila mati (>=).
    #[test]
    fn threshold_boundary() {
        let mut s = base();
        let mut nop = |_: String| {};
        assert_eq!(
            s.decide_clip(0.35, 10, 10, 10, &mut nop),
            Decision::Inconclusive
        );
        s.inconclusive_band = 0.0;
        assert_eq!(s.decide_clip(0.35, 10, 10, 10, &mut nop), Decision::Match);
        assert_eq!(
            s.decide_clip(0.3499999, 10, 10, 10, &mut nop),
            Decision::NoMatch
        );
    }

    #[test]
    fn too_few_frames_warning_text() {
        let s = base();
        let mut w = Vec::new();
        let d = s.decide_clip(0.9, 2, 7, 2, &mut |m| w.push(m));
        assert_eq!(d, Decision::Inconclusive);
        assert_eq!(
            w,
            [
                "Only 2 of 7 sampled frames contained a face (minimum 3). Ask the user to re-record with the face centred and well lit."
            ]
        );
    }

    #[test]
    fn reference_warning_text() {
        let mut s = base();
        s.min_reference_matches = 2;
        let mut w = Vec::new();
        assert_eq!(
            s.decide_image(0.9, 1, &mut |m| w.push(m)),
            Decision::Inconclusive
        );
        assert_eq!(
            w,
            [
                "Only 1 reference photo(s) matched individually (minimum 2); the capture may be at an unusual angle or badly lit."
            ]
        );
    }

    #[test]
    fn overrides_move_the_frame_threshold_with_the_match_threshold() {
        let s = base().with_overrides(Some(0.5), None);
        assert_eq!(
            (
                s.match_threshold,
                s.frame_match_threshold,
                s.min_match_ratio
            ),
            (0.5, 0.5, 0.6)
        );
        let s = base().with_overrides(None, Some(0.9));
        assert_eq!(
            (
                s.match_threshold,
                s.frame_match_threshold,
                s.min_match_ratio
            ),
            (0.35, 0.35, 0.9)
        );
        assert_eq!(base().with_overrides(None, None), base());
    }

    #[test]
    fn empty_aggregates_are_zero() {
        let s = base();
        assert_eq!(s.aggregate_frames(&[]), 0.0);
        assert_eq!(s.aggregate_references(&[]), 0.0);
        assert_eq!(
            s.aggregate_frames(&[0.1, 0.9, 0.5, 0.7]),
            (0.9 + 0.7 + 0.5) / 3.0
        );
    }

    #[test]
    fn decision_serialises_snake_case() {
        assert_eq!(
            serde_json::to_string(&Decision::Match).unwrap(),
            "\"match\""
        );
        assert_eq!(
            serde_json::to_string(&Decision::NoMatch).unwrap(),
            "\"no_match\""
        );
        assert_eq!(
            serde_json::to_string(&Decision::Inconclusive).unwrap(),
            "\"inconclusive\""
        );
        assert_eq!(
            serde_json::from_str::<Decision>("\"no_match\"").unwrap(),
            Decision::NoMatch
        );
    }

    #[test]
    fn round_decimal_half_cases() {
        // Sama dengan Python round(): 2.675 di double sedikit di bawah 2.675 sehingga menjadi 2.67.
        assert_eq!(round_decimal(2.675, 2), 2.67);
        assert_eq!(round_decimal(0.12345, 4), 0.1235);
        assert_eq!(round_decimal(0.5, 0), 0.0);
        assert_eq!(round_decimal(1.5, 0), 2.0);
        assert_eq!(round_decimal(2.5, 0), 2.0);
        assert_eq!(round_decimal(0.1 + 0.2, 10), 0.3);
        assert_eq!(round_decimal(-1.005, 2), -1.0);
    }

    #[test]
    fn py_percent_rounds_half_to_even() {
        assert_eq!(py_percent(0.5), "50%");
        assert_eq!(py_percent(0.0), "0%");
        assert_eq!(py_percent(1.0), "100%");
        assert_eq!(py_percent(0.685), "68%"); // 68.5 tepat -> genap
        assert_eq!(py_percent(0.005), "0%"); // 0.005*100 = 0.5 -> 0
        assert_eq!(py_percent(0.015), "2%"); // 0.015*100 = 1.5 -> 2
        assert_eq!(py_percent(0.025), "2%"); // 0.025*100 = 2.5 -> 2
        assert_eq!(py_percent(0.115), "12%");
        assert_eq!(py_percent(0.145), "14%"); // 14.499999999999998
        assert_eq!(py_percent(0.69230769), "69%");
    }
}
