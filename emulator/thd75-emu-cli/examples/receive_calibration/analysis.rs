// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline comparison metrics for a simulated RX WAV and a reference WAV.
//! All times, gains and phases use the conventions printed in the report.

use super::wav::{SampleFormat, Wav};
use anyhow::{Context as _, Result, ensure};
use std::{
    f64::consts::TAU,
    fmt::Write as _,
    ops::{Add, Mul, Sub},
};

const SILENCE_LSB: f64 = 32.0;
const MIN_CORRELATION: f64 = 0.5;
const MIN_PEAK_RATIO: f64 = 1.1;
const MIN_OVERLAP: usize = 16;
const MIN_DURATION_MS: u32 = 20;
const DC_WARN: f64 = 0.01;
const OPEN_RATIO: f64 = 0.1;
const CLOSE_RATIO: f64 = 0.05;
const BAND_FLOOR_DB: f64 = -100.0;
const EPS: f64 = 1e-30;
const MAX_FFT: usize = 1 << 24;

const BANDS: [(f64, f64); 5] = [
    (0.0, 300.0),
    (300.0, 1000.0),
    (1000.0, 3000.0),
    (3000.0, 6400.0),
    (6400.0, f64::INFINITY),
];

#[derive(Debug, Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    const fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }

    fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
}

impl Add for Complex {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }
}

impl Sub for Complex {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.im - rhs.im)
    }
}

impl Mul for Complex {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re.mul_add(rhs.re, -(self.im * rhs.im)),
            self.re.mul_add(rhs.im, self.im * rhs.re),
        )
    }
}

/// Per-file level, offset and clipping summary.
#[derive(Debug, Clone)]
pub(crate) struct SignalStats {
    pub(crate) rate: u32,
    pub(crate) format: SampleFormat,
    pub(crate) samples: usize,
    pub(crate) duration_ms: f64,
    pub(crate) rms: f64,
    pub(crate) rms_dbfs: Option<f64>,
    pub(crate) dc: f64,
    pub(crate) clipped: usize,
    pub(crate) clipped_fraction: f64,
}

impl SignalStats {
    fn new(wav: &Wav, centered: &[f64]) -> Self {
        let energy = centered.iter().map(|sample| sample * sample).sum::<f64>();
        let rms = (energy / count_f64(centered.len())).sqrt();
        Self {
            rate: wav.rate,
            format: wav.format,
            samples: wav.samples.len(),
            duration_ms: count_f64(wav.samples.len()) / f64::from(wav.rate) * 1000.0,
            rms,
            rms_dbfs: (rms > 0.0).then(|| 20.0 * rms.log10()),
            dc: wav.mean(),
            clipped: wav.clipped,
            clipped_fraction: count_f64(wav.clipped) / count_f64(wav.samples.len()),
        }
    }

    fn is_silent(&self) -> bool {
        self.rms * self.format.full_scale() < SILENCE_LSB
    }
}

/// Cross-correlation result. Positive lag means the reference is delayed.
#[derive(Debug, Clone)]
pub(crate) struct LagResult {
    pub(crate) samples: i64,
    pub(crate) ms: f64,
    pub(crate) correlation: f64,
    pub(crate) peak_ratio: Option<f64>,
    pub(crate) search_min: i64,
    pub(crate) search_max: i64,
    pub(crate) min_overlap: usize,
}

/// Least-squares gain and residual error on the aligned overlap.
#[derive(Debug, Clone)]
pub(crate) struct ErrorStats {
    pub(crate) overlap_samples: usize,
    pub(crate) gain: f64,
    pub(crate) gain_db: Option<f64>,
    pub(crate) correlation: f64,
    pub(crate) rms_residual: f64,
    pub(crate) residual_dbfs: Option<f64>,
    pub(crate) nrmse: f64,
    pub(crate) error_db: Option<f64>,
}

/// One frequency band's relative energy and reference/simulated ratio.
#[derive(Debug, Clone)]
pub(crate) struct BandDiff {
    pub(crate) lo: f64,
    pub(crate) hi: f64,
    pub(crate) sim_rel_db: Option<f64>,
    pub(crate) ref_rel_db: Option<f64>,
    pub(crate) gain_db: Option<f64>,
}

/// Spectral comparison at the simulated dominant tone and in fixed bands.
#[derive(Debug, Clone)]
pub(crate) struct SpectrumStats {
    pub(crate) fft_len: usize,
    pub(crate) dominant_hz_sim: Option<f64>,
    pub(crate) dominant_hz_ref: Option<f64>,
    pub(crate) magnitude_ratio_db: Option<f64>,
    pub(crate) phase_lag_deg: Option<f64>,
    pub(crate) residual_phase_deg: Option<f64>,
    pub(crate) bands: Vec<BandDiff>,
}

/// Gate or tone edge summary for one file.
#[derive(Debug, Clone, Default)]
pub(crate) struct Edges {
    pub(crate) first_start_ms: Option<f64>,
    pub(crate) first_end_ms: Option<f64>,
    pub(crate) start_count: usize,
    pub(crate) end_count: usize,
}

/// Gate or tone comparison. Latencies are reference minus simulated.
#[derive(Debug, Clone, Default)]
pub(crate) struct EdgeComparison {
    pub(crate) hz: Option<f64>,
    pub(crate) sim: Edges,
    pub(crate) reference: Edges,
    pub(crate) start_latency_ms: Option<f64>,
    pub(crate) end_latency_ms: Option<f64>,
}

/// False-positive guard. Failures mean no match claim; warnings limit it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Guard {
    pub(crate) warnings: Vec<String>,
    pub(crate) failures: Vec<String>,
}

impl Guard {
    pub(crate) const fn passed(&self) -> bool {
        self.warnings.is_empty() && self.failures.is_empty()
    }

    pub(crate) const fn status(&self) -> &'static str {
        if self.failures.is_empty() {
            if self.warnings.is_empty() {
                "PASS"
            } else {
                "WARN"
            }
        } else {
            "FAIL"
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.failures.push(message.into());
    }

    fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }
}

/// Complete calibration report.
#[derive(Debug, Clone)]
pub(crate) struct Analysis {
    pub(crate) simulated: SignalStats,
    pub(crate) reference: SignalStats,
    pub(crate) lag: Option<LagResult>,
    pub(crate) error: Option<ErrorStats>,
    pub(crate) spectrum: Option<SpectrumStats>,
    pub(crate) gate: EdgeComparison,
    pub(crate) tone: EdgeComparison,
    pub(crate) guard: Guard,
}

/// Compare two decoded WAVs. Rates must match; formats may be PCM16/PCM32.
pub(crate) fn analyze(simulated: &Wav, reference: &Wav) -> Result<Analysis> {
    ensure!(
        simulated.rate == reference.rate,
        "sample rate mismatch: {} Hz vs {} Hz",
        simulated.rate,
        reference.rate
    );
    let min_samples =
        usize::try_from((u64::from(simulated.rate) * u64::from(MIN_DURATION_MS)).div_ceil(1000))?;
    ensure!(
        simulated.samples.len() >= min_samples && reference.samples.len() >= min_samples,
        "signals too short: need at least {MIN_DURATION_MS} ms ({min_samples} samples at {} Hz)",
        simulated.rate
    );
    let sim_centered = simulated.dc_removed();
    let ref_centered = reference.dc_removed();
    let simulated_stats = SignalStats::new(simulated, &sim_centered);
    let reference_stats = SignalStats::new(reference, &ref_centered);
    let sim_silent = simulated_stats.is_silent();
    let ref_silent = reference_stats.is_silent();
    let lag = if sim_silent || ref_silent {
        None
    } else {
        Some(cross_correlate(
            &sim_centered,
            &ref_centered,
            simulated.rate,
        )?)
    };
    let error = lag
        .as_ref()
        .and_then(|lag| error_stats(&sim_centered, &ref_centered, lag.samples));
    let spectrum = match &lag {
        Some(lag) => spectrum_stats(&sim_centered, &ref_centered, lag.samples, simulated.rate)?,
        None => None,
    };
    let gate = gate_comparison(
        &sim_centered,
        &ref_centered,
        simulated.rate,
        simulated.format,
        reference.format,
    );
    let tone_hz = spectrum
        .as_ref()
        .and_then(|spectrum| spectrum.dominant_hz_sim.or(spectrum.dominant_hz_ref));
    let tone = tone_comparison(
        &sim_centered,
        &ref_centered,
        simulated.rate,
        tone_hz,
        simulated.format,
        reference.format,
    );

    let mut guard = Guard::default();
    if sim_silent {
        guard.fail("simulated signal is silent");
    }
    if ref_silent {
        guard.fail("reference signal is silent");
    }
    if let Some(lag) = &lag {
        if lag.correlation.abs() < MIN_CORRELATION {
            guard.fail(format!("low correlation {:+.3}", lag.correlation));
        }
        if let Some(ratio) = lag.peak_ratio
            && ratio < MIN_PEAK_RATIO
        {
            guard.fail(format!("ambiguous lag peak ratio {ratio:.2}"));
        }
    }
    if simulated.clipped > 0 || reference.clipped > 0 {
        guard.warn(format!(
            "clipping: simulated {} samples, reference {} samples",
            simulated.clipped, reference.clipped
        ));
    }
    if simulated_stats.dc.abs() > DC_WARN || reference_stats.dc.abs() > DC_WARN {
        guard.warn(format!(
            "DC offset: simulated {:+.4}, reference {:+.4}",
            simulated_stats.dc, reference_stats.dc
        ));
    }

    Ok(Analysis {
        simulated: simulated_stats,
        reference: reference_stats,
        lag,
        error,
        spectrum,
        gate,
        tone,
        guard,
    })
}

impl Analysis {
    /// Render a compact, path-free report.
    #[expect(clippy::too_many_lines, reason = "report layout stays in one place")]
    pub(crate) fn render(&self) -> Result<String> {
        let mut out = String::new();
        writeln!(
            out,
            "Receive calibration (offline WAV comparison; no physical-success claim)"
        )?;
        render_signal(&mut out, "Simulated", &self.simulated)?;
        render_signal(&mut out, "Reference", &self.reference)?;
        writeln!(
            out,
            "Lag (reference relative to simulated; positive = reference delayed):"
        )?;
        if let Some(lag) = &self.lag {
            writeln!(
                out,
                "  {} samples ({:+.3} ms), normalized correlation {:+.4}, peak ratio {}",
                lag.samples,
                lag.ms,
                lag.correlation,
                opt(lag.peak_ratio, 2)
            )?;
            writeln!(
                out,
                "  search {}..{} samples, minimum overlap {} samples",
                lag.search_min, lag.search_max, lag.min_overlap
            )?;
        } else {
            writeln!(out, "  undefined (silent input)")?;
        }
        writeln!(out, "Gain and error (DC removed, aligned overlap):")?;
        if let Some(error) = &self.error {
            writeln!(
                out,
                "  overlap {} samples, gain {:+.6} ({} dB), correlation {:+.4}",
                error.overlap_samples,
                error.gain,
                opt(error.gain_db, 2),
                error.correlation
            )?;
            writeln!(
                out,
                "  residual RMS {:.6} ({} dBFS), error {} dB relative to reference, NRMSE {:.5}",
                error.rms_residual,
                opt(error.residual_dbfs, 2),
                opt(error.error_db, 2),
                error.nrmse
            )?;
        } else {
            writeln!(out, "  undefined (silent input)")?;
        }
        writeln!(out, "Filter comparison (Hann window, FFT bins):")?;
        if let Some(spectrum) = &self.spectrum {
            writeln!(
                out,
                "  FFT {}, dominant simulated {} Hz, reference {} Hz",
                spectrum.fft_len,
                opt(spectrum.dominant_hz_sim, 1),
                opt(spectrum.dominant_hz_ref, 1)
            )?;
            writeln!(
                out,
                "  at simulated dominant: magnitude ratio {} dB, total phase lag {} deg (positive = reference lags), residual phase {} deg after alignment",
                opt(spectrum.magnitude_ratio_db, 2),
                opt_signed(spectrum.phase_lag_deg, 2),
                opt_signed(spectrum.residual_phase_deg, 2)
            )?;
            writeln!(
                out,
                "  {:>12}  {:>10}  {:>10}  {:>10}",
                "band Hz", "sim rel dB", "ref rel dB", "ref/sim dB"
            )?;
            for band in &spectrum.bands {
                let label = format!("{:.0}-{:.0}", band.lo, band.hi);
                writeln!(
                    out,
                    "  {:>12}  {:>10}  {:>10}  {:>10}",
                    label,
                    opt(band.sim_rel_db, 2),
                    opt(band.ref_rel_db, 2),
                    opt_signed(band.gain_db, 2)
                )?;
            }
        } else {
            writeln!(out, "  undefined (silent input)")?;
        }
        render_edges(
            &mut out,
            "Gate latency (5 ms centered RMS, -20 dB open / -26 dB close):",
            &self.gate,
            "open",
            "close",
        )?;
        let tone_title = format!(
            "Tone latency (dominant {} Hz, 20 ms centered window, -20 dB on / -26 dB off):",
            opt(self.tone.hz, 1)
        );
        render_edges(&mut out, &tone_title, &self.tone, "on", "off")?;
        writeln!(out, "Guard: {}", self.guard.status())?;
        for failure in &self.guard.failures {
            writeln!(out, "  FAIL: {failure}")?;
        }
        for warning in &self.guard.warnings {
            writeln!(out, "  WARN: {warning}")?;
        }
        writeln!(
            out,
            "Note: offline WAV comparison only; does not establish hardware, RF, acoustic or physical success."
        )?;
        Ok(out)
    }
}

fn render_signal(out: &mut String, label: &str, stats: &SignalStats) -> Result<()> {
    writeln!(
        out,
        "{label}: {} mono {} Hz, {} samples ({:.1} ms), AC RMS {} dBFS, DC {:+.6}, clipped {} ({:.2}%)",
        stats.format.name(),
        stats.rate,
        stats.samples,
        stats.duration_ms,
        opt(stats.rms_dbfs, 2),
        stats.dc,
        stats.clipped,
        stats.clipped_fraction * 100.0
    )?;
    Ok(())
}

fn render_edges(
    out: &mut String,
    title: &str,
    comparison: &EdgeComparison,
    start: &str,
    end: &str,
) -> Result<()> {
    writeln!(out, "{title}")?;
    for (label, edges) in [
        ("simulated", &comparison.sim),
        ("reference", &comparison.reference),
    ] {
        writeln!(
            out,
            "  {label}: {start} {} ms, {end} {} ms ({} {start}, {} {end} edges)",
            opt(edges.first_start_ms, 1),
            opt(edges.first_end_ms, 1),
            edges.start_count,
            edges.end_count
        )?;
    }
    writeln!(
        out,
        "  latency ref-sim: {start} {} ms, {end} {} ms",
        opt_signed(comparison.start_latency_ms, 1),
        opt_signed(comparison.end_latency_ms, 1)
    )?;
    Ok(())
}

fn opt(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.digits$}"))
}

fn opt_signed(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:+.digits$}"))
}

fn cross_correlate(a: &[f64], b: &[f64], rate: u32) -> Result<LagResult> {
    let na = a.len();
    let nb = b.len();
    ensure!(na > 0 && nb > 0, "empty signal");
    let min_overlap = na.min(nb).div_ceil(4).max(MIN_OVERLAP);
    let min_lag = -i64::try_from(na - 1)?;
    let max_lag = i64::try_from(nb - 1)?;
    let needed = na
        .checked_add(nb)
        .and_then(|value| value.checked_sub(1))
        .context("signal too long")?;
    let n = needed
        .checked_next_power_of_two()
        .context("signal too long")?;
    ensure!(n <= MAX_FFT, "signal too long for correlation");
    let mut fa = vec![Complex::default(); n];
    let mut fb = vec![Complex::default(); n];
    for (target, &sample) in fa.iter_mut().zip(a) {
        target.re = sample;
    }
    for (target, &sample) in fb.iter_mut().zip(b) {
        target.re = sample;
    }
    fft(&mut fa, false)?;
    fft(&mut fb, false)?;
    for (left, right) in fa.iter_mut().zip(&fb) {
        *left = left.conj() * *right;
    }
    fft(&mut fa, true)?;
    let pa = prefix_squares(a);
    let pb = prefix_squares(b);
    let corr_at = |lag: i64| -> Option<(f64, usize)> {
        let (start, end, b_start) = overlap_range(na, nb, lag)?;
        let overlap = end - start;
        if overlap < min_overlap {
            return None;
        }
        let index = if lag >= 0 {
            usize::try_from(lag).ok()?
        } else {
            n.checked_sub(usize::try_from(lag.unsigned_abs()).ok()?)?
        };
        let raw = fa.get(index)?.re;
        let ea = *pa.get(end)? - *pa.get(start)?;
        let eb = *pb.get(b_start.checked_add(overlap)?)? - *pb.get(b_start)?;
        if ea <= EPS || eb <= EPS {
            return None;
        }
        Some(((raw / (ea * eb).sqrt()).clamp(-1.0, 1.0), overlap))
    };
    let mut best: Option<(i64, f64, usize)> = None;
    for lag in min_lag..=max_lag {
        let Some((correlation, overlap)) = corr_at(lag) else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((_, current, current_overlap)) => {
                let value = correlation.abs();
                let current_value = current.abs();
                value > current_value + 1e-9
                    || ((value - current_value).abs() <= 1e-9 && overlap > current_overlap)
            }
        };
        if replace {
            best = Some((lag, correlation, overlap));
        }
    }
    let (best_lag, best_correlation, _) = best.context("no overlapping samples")?;
    let mut second = 0.0_f64;
    let mut prev = 0.0_f64;
    let mut curr = corr_at(min_lag).map_or(0.0, |(correlation, _)| correlation.abs());
    for lag in min_lag..=max_lag {
        let next = if lag < max_lag {
            corr_at(lag + 1).map_or(0.0, |(correlation, _)| correlation.abs())
        } else {
            0.0
        };
        if lag.abs_diff(best_lag) > 1
            && curr >= prev
            && curr >= next
            && (curr > prev || curr > next)
        {
            second = second.max(curr);
        }
        prev = curr;
        curr = next;
    }
    let peak_ratio = (second > 0.0).then(|| best_correlation.abs() / second);
    Ok(LagResult {
        samples: best_lag,
        ms: i64_f64(best_lag) / f64::from(rate) * 1000.0,
        correlation: best_correlation,
        peak_ratio,
        search_min: min_lag,
        search_max: max_lag,
        min_overlap,
    })
}

fn error_stats(a: &[f64], b: &[f64], lag: i64) -> Option<ErrorStats> {
    let (start, end, b_start) = overlap_range(a.len(), b.len(), lag)?;
    let length = end - start;
    let a_slice = a.get(start..end)?;
    let b_slice = b.get(b_start..b_start.checked_add(length)?)?;
    let mut dot = 0.0;
    let mut ea = 0.0;
    let mut eb = 0.0;
    for (&x, &y) in a_slice.iter().zip(b_slice) {
        dot = f64::mul_add(x, y, dot);
        ea = f64::mul_add(x, x, ea);
        eb = f64::mul_add(y, y, eb);
    }
    if ea <= EPS || eb <= EPS {
        return None;
    }
    let gain = dot / ea;
    let correlation = (dot / (ea * eb).sqrt()).clamp(-1.0, 1.0);
    let mut residual_energy = 0.0;
    for (&x, &y) in a_slice.iter().zip(b_slice) {
        let residual = f64::mul_add(gain, -x, y);
        residual_energy = f64::mul_add(residual, residual, residual_energy);
    }
    let count = count_f64(length);
    let rms_ref = (eb / count).sqrt();
    let rms_residual = (residual_energy / count).sqrt();
    let nrmse = if rms_ref > 0.0 {
        rms_residual / rms_ref
    } else {
        0.0
    };
    let error_db = if rms_ref > 0.0 && rms_residual > 0.0 {
        Some(20.0 * nrmse.log10())
    } else if rms_ref > 0.0 {
        Some(f64::NEG_INFINITY)
    } else {
        None
    };
    let residual_dbfs = (rms_residual > 0.0).then(|| 20.0 * rms_residual.log10());
    let gain_db = (gain != 0.0).then(|| 20.0 * gain.abs().log10());
    Some(ErrorStats {
        overlap_samples: length,
        gain,
        gain_db,
        correlation,
        rms_residual,
        residual_dbfs,
        nrmse,
        error_db,
    })
}

fn spectrum_stats(a: &[f64], b: &[f64], lag: i64, rate: u32) -> Result<Option<SpectrumStats>> {
    let Some((start, end, b_start)) = overlap_range(a.len(), b.len(), lag) else {
        return Ok(None);
    };
    let length = end - start;
    if length < 16 {
        return Ok(None);
    }
    let a_slice = a.get(start..end).context("missing simulated overlap")?;
    let b_slice = b
        .get(b_start..b_start.checked_add(length).context("overlap overflow")?)
        .context("missing reference overlap")?;
    let n = length
        .checked_next_power_of_two()
        .context("signal too long")?;
    ensure!(n <= MAX_FFT, "signal too long for spectrum");
    let mut fa = vec![Complex::default(); n];
    let mut fb = vec![Complex::default(); n];
    let denominator = if length > 1 {
        count_f64(length - 1)
    } else {
        1.0
    };
    for (index, (&x, &y)) in a_slice.iter().zip(b_slice).enumerate() {
        let window = 0.5_f64.mul_add(-(TAU * count_f64(index) / denominator).cos(), 0.5);
        if let Some(target) = fa.get_mut(index) {
            target.re = x * window;
        }
        if let Some(target) = fb.get_mut(index) {
            target.re = y * window;
        }
    }
    fft(&mut fa, false)?;
    fft(&mut fb, false)?;
    let sim_peak = dominant_bin(&fa, n);
    let ref_peak = dominant_bin(&fb, n);
    let frequency = |bin: usize, delta: f64| -> f64 {
        (count_f64(bin) + delta) * f64::from(rate) / count_f64(n)
    };
    let dominant_hz_sim = sim_peak.map(|(bin, delta)| frequency(bin, delta));
    let dominant_hz_ref = ref_peak.map(|(bin, delta)| frequency(bin, delta));
    let (magnitude_ratio_db, phase_lag_deg, residual_phase_deg) = match sim_peak {
        Some((bin, _)) => {
            let sim_bin = *fa.get(bin).context("missing simulated peak")?;
            let ref_bin = *fb.get(bin).context("missing reference peak")?;
            if sim_bin.abs() > EPS {
                let product = ref_bin * sim_bin.conj();
                let sim_mag = sim_bin.abs();
                let magnitude = product.abs() / (sim_mag * sim_mag);
                let residual = wrap_degrees(-product.arg().to_degrees());
                let bin_hz = count_f64(bin) * f64::from(rate) / count_f64(n);
                let tone_hz = dominant_hz_sim.unwrap_or(bin_hz);
                let total =
                    wrap_degrees(residual + 360.0 * tone_hz * i64_f64(lag) / f64::from(rate));
                (
                    (magnitude > 0.0).then(|| 20.0 * magnitude.log10()),
                    Some(total),
                    Some(residual),
                )
            } else {
                (None, None, None)
            }
        }
        None => (None, None, None),
    };
    let bands = band_diffs(&fa, &fb, n, rate)?;
    Ok(Some(SpectrumStats {
        fft_len: n,
        dominant_hz_sim,
        dominant_hz_ref,
        magnitude_ratio_db,
        phase_lag_deg,
        residual_phase_deg,
        bands,
    }))
}

fn band_diffs(
    sim: &[Complex],
    reference: &[Complex],
    n: usize,
    rate: u32,
) -> Result<Vec<BandDiff>> {
    let half = n / 2;
    let nyquist = f64::from(rate) / 2.0;
    let mut sim_total = 0.0;
    let mut ref_total = 0.0;
    let mut sim_bands = vec![0.0; BANDS.len()];
    let mut ref_bands = vec![0.0; BANDS.len()];
    for bin in 1..=half {
        let hz = count_f64(bin) * f64::from(rate) / count_f64(n);
        let sim_mag = sim.get(bin).context("missing simulated bin")?.abs();
        let ref_mag = reference.get(bin).context("missing reference bin")?.abs();
        let sim_energy = sim_mag * sim_mag;
        let ref_energy = ref_mag * ref_mag;
        sim_total += sim_energy;
        ref_total += ref_energy;
        for (index, &(lo, hi)) in BANDS.iter().enumerate() {
            if hz >= lo && hz < hi {
                if let Some(value) = sim_bands.get_mut(index) {
                    *value += sim_energy;
                }
                if let Some(value) = ref_bands.get_mut(index) {
                    *value += ref_energy;
                }
            }
        }
    }
    let mut bands = Vec::new();
    for (index, &(lo, hi)) in BANDS.iter().enumerate() {
        if lo >= nyquist {
            continue;
        }
        let upper = if hi.is_infinite() {
            nyquist
        } else {
            hi.min(nyquist)
        };
        let sim_energy = *sim_bands.get(index).context("missing simulated band")?;
        let ref_energy = *ref_bands.get(index).context("missing reference band")?;
        let sim_rel_db =
            (sim_total > 0.0 && sim_energy > 0.0).then(|| 10.0 * (sim_energy / sim_total).log10());
        let ref_rel_db =
            (ref_total > 0.0 && ref_energy > 0.0).then(|| 10.0 * (ref_energy / ref_total).log10());
        let gain_db = (sim_rel_db.is_some_and(|value| value > BAND_FLOOR_DB)
            && ref_rel_db.is_some_and(|value| value > BAND_FLOOR_DB))
        .then(|| 10.0 * (ref_energy / sim_energy).log10());
        bands.push(BandDiff {
            lo,
            hi: upper,
            sim_rel_db,
            ref_rel_db,
            gain_db,
        });
    }
    Ok(bands)
}

fn dominant_bin(spectrum: &[Complex], n: usize) -> Option<(usize, f64)> {
    let half = n / 2;
    if half < 2 {
        return None;
    }
    let mut best_bin = 0usize;
    let mut best_mag = 0.0_f64;
    for bin in 1..=half {
        let magnitude = spectrum.get(bin)?.abs();
        if magnitude > best_mag {
            best_mag = magnitude;
            best_bin = bin;
        }
    }
    if best_mag <= 0.0 {
        return None;
    }
    let mut delta = 0.0;
    if best_bin > 1 && best_bin < half {
        let prev = spectrum.get(best_bin - 1)?.abs().max(1e-300).ln();
        let curr = best_mag.max(1e-300).ln();
        let next = spectrum.get(best_bin + 1)?.abs().max(1e-300).ln();
        let denominator = 2.0_f64.mul_add(-curr, prev) + next;
        if denominator.abs() > 1e-12 {
            delta = (0.5 * (prev - next) / denominator).clamp(-0.5, 0.5);
        }
    }
    Some((best_bin, delta))
}

fn wrap_degrees(degrees: f64) -> f64 {
    let wrapped = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped < -179.999_999_999 {
        180.0
    } else {
        wrapped
    }
}

fn gate_comparison(
    simulated: &[f64],
    reference: &[f64],
    rate: u32,
    sim_format: SampleFormat,
    ref_format: SampleFormat,
) -> EdgeComparison {
    let sim = gate_events(simulated, rate, sim_format);
    let reference = gate_events(reference, rate, ref_format);
    EdgeComparison {
        hz: None,
        start_latency_ms: latency(sim.first_start_ms, reference.first_start_ms),
        end_latency_ms: latency(sim.first_end_ms, reference.first_end_ms),
        sim,
        reference,
    }
}

fn gate_events(samples: &[f64], rate: u32, format: SampleFormat) -> Edges {
    let n = samples.len();
    let rate_usize = usize::try_from(rate).unwrap_or(0);
    if n == 0 || rate_usize == 0 {
        return Edges::default();
    }
    let width = (rate_usize / 200).max(1);
    let prefix = prefix_squares(samples);
    let mut envelope = Vec::with_capacity(n);
    let mut peak = 0.0_f64;
    for center in 0..n {
        let (start, end) = window_bounds(n, center, width);
        let count = end - start;
        let energy =
            prefix.get(end).copied().unwrap_or(0.0) - prefix.get(start).copied().unwrap_or(0.0);
        let rms = if count > 0 {
            (energy / count_f64(count)).sqrt()
        } else {
            0.0
        };
        peak = peak.max(rms);
        envelope.push(rms);
    }
    if peak * format.full_scale() < SILENCE_LSB {
        return Edges::default();
    }
    edge_events(&envelope, rate, peak)
}

fn tone_comparison(
    simulated: &[f64],
    reference: &[f64],
    rate: u32,
    hz: Option<f64>,
    sim_format: SampleFormat,
    ref_format: SampleFormat,
) -> EdgeComparison {
    let Some(hz) = hz else {
        return EdgeComparison::default();
    };
    let sim = tone_events(simulated, rate, hz, sim_format);
    let reference = tone_events(reference, rate, hz, ref_format);
    EdgeComparison {
        hz: Some(hz),
        start_latency_ms: latency(sim.first_start_ms, reference.first_start_ms),
        end_latency_ms: latency(sim.first_end_ms, reference.first_end_ms),
        sim,
        reference,
    }
}

fn tone_events(samples: &[f64], rate: u32, hz: f64, format: SampleFormat) -> Edges {
    let n = samples.len();
    let rate_usize = usize::try_from(rate).unwrap_or(0);
    if n == 0 || rate_usize == 0 || !hz.is_finite() || hz <= 0.0 || hz >= f64::from(rate) / 2.0 {
        return Edges::default();
    }
    let min_width = (rate_usize / 50).max(1);
    let cycle_width = ceil_usize(2.0 * f64::from(rate) / hz);
    let width = min_width.max(cycle_width);
    let omega = TAU * hz / f64::from(rate);
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(Complex::default());
    let mut accumulator = Complex::default();
    for (index, &sample) in samples.iter().enumerate() {
        let angle = omega * count_f64(index);
        accumulator = accumulator + Complex::new(sample * angle.cos(), -sample * angle.sin());
        prefix.push(accumulator);
    }
    let mut envelope = Vec::with_capacity(n);
    let mut peak = 0.0_f64;
    for center in 0..n {
        let (start, end) = window_bounds(n, center, width);
        let count = end - start;
        let sum = prefix.get(end).copied().unwrap_or_default()
            - prefix.get(start).copied().unwrap_or_default();
        let magnitude = if count > 0 {
            sum.abs() / count_f64(count)
        } else {
            0.0
        };
        peak = peak.max(magnitude);
        envelope.push(magnitude);
    }
    if peak * format.full_scale() < SILENCE_LSB {
        return Edges::default();
    }
    edge_events(&envelope, rate, peak)
}

fn edge_events(envelope: &[f64], rate: u32, peak: f64) -> Edges {
    if peak <= 0.0 {
        return Edges::default();
    }
    let start_threshold = peak * OPEN_RATIO;
    let end_threshold = peak * CLOSE_RATIO;
    let mut open = false;
    let mut first_start = None;
    let mut first_end = None;
    let mut start_count = 0;
    let mut end_count = 0;
    for (index, &value) in envelope.iter().enumerate() {
        if !open && value >= start_threshold {
            open = true;
            start_count += 1;
            if first_start.is_none() {
                first_start = Some(index);
            }
        } else if open && value <= end_threshold {
            open = false;
            end_count += 1;
            if first_end.is_none() {
                first_end = Some(index);
            }
        }
    }
    Edges {
        first_start_ms: first_start.map(|index| sample_ms(index, rate)),
        first_end_ms: first_end.map(|index| sample_ms(index, rate)),
        start_count,
        end_count,
    }
}

fn latency(simulated: Option<f64>, reference: Option<f64>) -> Option<f64> {
    simulated
        .zip(reference)
        .map(|(sim, reference)| reference - sim)
}

fn overlap_range(na: usize, nb: usize, lag: i64) -> Option<(usize, usize, usize)> {
    let shift = usize::try_from(lag.unsigned_abs()).ok()?;
    if lag >= 0 {
        let end = na.min(nb.checked_sub(shift)?);
        (end > 0).then_some((0, end, shift))
    } else {
        let end = na.min(nb.checked_add(shift)?);
        (end > shift).then_some((shift, end, 0))
    }
}

fn prefix_squares(samples: &[f64]) -> Vec<f64> {
    let mut prefix = Vec::with_capacity(samples.len() + 1);
    prefix.push(0.0);
    let mut sum = 0.0;
    for &sample in samples {
        sum = f64::mul_add(sample, sample, sum);
        prefix.push(sum);
    }
    prefix
}

fn window_bounds(n: usize, center: usize, width: usize) -> (usize, usize) {
    if n <= width {
        return (0, n);
    }
    let half = width / 2;
    let mut start = center.saturating_sub(half);
    let end = start.saturating_add(width).min(n);
    if end - start < width {
        start = end.saturating_sub(width);
    }
    (start, end)
}

fn sample_ms(index: usize, rate: u32) -> f64 {
    count_f64(index) / f64::from(rate) * 1000.0
}

fn fft(values: &mut [Complex], inverse: bool) -> Result<()> {
    let n = values.len();
    if n <= 1 {
        return Ok(());
    }
    ensure!(n.is_power_of_two(), "FFT length must be a power of two");
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            values.swap(i, j);
        }
    }
    let mut length = 2usize;
    while length <= n {
        let angle = if inverse { TAU } else { -TAU } / count_f64(length);
        let step = Complex::new(angle.cos(), angle.sin());
        let half = length / 2;
        for start in (0..n).step_by(length) {
            let mut factor = Complex::new(1.0, 0.0);
            for offset in 0..half {
                let left = start + offset;
                let right = left + half;
                let even = *values.get(left).context("FFT index")?;
                let odd = *values.get(right).context("FFT index")? * factor;
                *values.get_mut(left).context("FFT index")? = even + odd;
                *values.get_mut(right).context("FFT index")? = even - odd;
                factor = factor * step;
            }
        }
        length <<= 1;
    }
    if inverse {
        let scale = 1.0 / count_f64(n);
        for value in values.iter_mut() {
            value.re *= scale;
            value.im *= scale;
        }
    }
    Ok(())
}

#[expect(
    clippy::cast_precision_loss,
    reason = "WAV sample counts are bounded by the 16 MiB input limit"
)]
const fn count_f64(count: usize) -> f64 {
    count as f64
}

#[expect(
    clippy::cast_precision_loss,
    reason = "lags are bounded by the 16 MiB input limit"
)]
const fn i64_f64(value: i64) -> f64 {
    value as f64
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "window lengths are positive and bounded by the sample rate"
)]
const fn ceil_usize(value: f64) -> usize {
    value.ceil() as usize
}
