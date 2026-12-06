//! Graphic Equalizer Engine with Linear and Monotone Spline Interpolation
//! Supports arbitrary frequency-gain pairs and standard ISO 15/31 band layouts.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphicEqPoint {
    pub freq_hz: f64,
    pub gain_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphicEQ {
    pub points: Vec<GraphicEqPoint>,
    pub is_enabled: bool,
    #[serde(skip)]
    log10_freqs: Vec<f64>,
}

impl GraphicEQ {
    pub fn new(mut points: Vec<GraphicEqPoint>) -> Self {
        points.sort_by(|a, b| a.freq_hz.partial_cmp(&b.freq_hz).unwrap());
        let log10_freqs = points.iter().map(|p| p.freq_hz.log10()).collect();
        Self {
            points,
            is_enabled: true,
            log10_freqs,
        }
    }

    /// Evaluates gain in dB at an arbitrary frequency using monotonic cubic Hermite interpolation
    pub fn evaluate_gain_at(&self, freq_hz: f64) -> f64 {
        if !self.is_enabled || self.points.is_empty() {
            return 0.0;
        }

        if self.points.len() == 1 {
            return self.points[0].gain_db;
        }

        // Clamp to endpoints
        if freq_hz <= self.points[0].freq_hz {
            return self.points[0].gain_db;
        }
        let last_idx = self.points.len() - 1;
        if freq_hz >= self.points[last_idx].freq_hz {
            return self.points[last_idx].gain_db;
        }

        // Work in log10 frequency space for smooth acoustic octave scaling
        let log_f = freq_hz.log10();

        // Binary search surrounding interval [idx, idx+1]
        let pos = self.points.partition_point(|p| p.freq_hz <= freq_hz);
        let idx = pos.saturating_sub(1).min(last_idx - 1);

        let p0 = &self.points[idx];
        let p1 = &self.points[idx + 1];

        let (x0, x1) = if self.log10_freqs.len() == self.points.len() {
            (self.log10_freqs[idx], self.log10_freqs[idx + 1])
        } else {
            (p0.freq_hz.log10(), p1.freq_hz.log10())
        };
        let y0 = p0.gain_db;
        let y1 = p1.gain_db;

        let dx = x1 - x0;
        if dx.abs() < 1e-9 {
            return y0;
        }

        let t = (log_f - x0) / dx;
        // Smooth Hermite blend (smoothstep s-curve)
        let h00 = (1.0 + 2.0 * t) * (1.0 - t) * (1.0 - t);
        let h01 = t * t * (3.0 - 2.0 * t);

        h00 * y0 + h01 * y1
    }
}
