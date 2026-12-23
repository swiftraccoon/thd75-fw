# Receive calibration

`receive_calibration` is an offline Rust example that compares a simulated
RX WAV with a local reference WAV. It reports lag, gain, residual error,
filter band differences, gate and tone latency and a false-positive guard.

## Workflow

Run from `emulator/`. To compare physical audio, pair one known source or
stimulus with fixed receiver settings and audio path. Feed the exact same
input and level into the emulator as a mono 48 kHz WAV, and capture the
output in the same format. Both files must be mono PCM16 or PCM32 at the
same rate.

The simulated WAV can come from the CLI's PCM32 exports described in
[DSP.md](DSP.md), for example a synthetic impulse plan or a synthetic mono
48 kHz PCM16 input WAV.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"

# Simulated RX from a synthetic single-burst plan (no input WAV needed).
# Raw output is quiet native PCM32. Normalized output has peak 2^30 (half full scale).
"$emu" "$sections" --dsp-wav off=60,on=58,hit=32 simulated-rx-raw.wav
"$emu" "$sections" --dsp-wav-normalized off=60,on=58,hit=32 simulated-rx.wav

# Or from a synthetic mono 48 kHz PCM16 input WAV.
"$emu" "$sections" --firmware-dsp signal-hz:144000000:128 \
  --dsp-audio A synthetic-input.wav simulated-rx-audio.wav

# Compare against a local reference WAV.
cargo run --locked --release -p thd75-emu-cli \
  --example receive_calibration -- simulated-rx.wav reference.wav
```

The integration test runs with workspace `cargo test` and covers the analysis
cases, CLI help, arguments, errors and exit status, malformed containers,
unsupported formats, regular-file and FIFO reads, the 16 MiB limit,
full-scale PCM16 clipping and the 8 kHz band table.

```sh
cargo test --offline --locked --release -p thd75-emu-cli \
  --test receive_calibration
```

Supported input is a regular file containing complete RIFF/WAVE integer
PCM, mono, PCM16 or PCM32, 8–48 kHz, at least 20 ms, at most 16 MiB,
nonempty, with matching sample rates. Extra chunks are skipped. Pass
`--help` or `-h` as the only argument to print usage. The tool leaves the
sample rate unchanged, so convert a physical reference to the emulator rate
first. The CLI creates each simulated WAV before running the guest and
removes it if the export fails. Earlier exports remain if a later action
fails. A process kill can leave a partial file.

## Conventions

Metrics use the aligned overlap. Positive lag means the reference is
delayed relative to the simulated WAV. Ties prefer the larger overlap.

- **Lag** uses normalized cross-correlation over the full valid overlap,
  requiring at least one quarter of the shorter signal, rounded up.
- **Gain** is the least-squares scale `reference ≈ gain * simulated` after
  removing each file's DC offset. The sign is reported and dB is the
  magnitude. Normalized outputs scale the simulated clip to half full
  scale (2^30), so gain is relative unless raw `--dsp-wav` is used.
- **Error** is residual RMS after applying the gain, error in dB relative
  to the reference RMS, and normalized RMSE.
- **Phase** at the simulated dominant frequency is total phase lag,
  `residual phase after alignment + 360 * f * lag / sample_rate`, wrapped
  to `(-180, 180]`. Positive means the reference lags. Residual phase
  after alignment is also reported.
- **Filter comparison** uses a Hann-windowed FFT of the aligned overlap.
  It reports each file's dominant frequency, magnitude ratio at the
  simulated dominant frequency, and fixed-band energy ratios
  (`reference / simulated`) for 0–300, 300–1000, 1000–3000, 3000–6400
  and 6400 Hz–Nyquist. Bands are clipped to Nyquist and bands with a lower
  edge at or above Nyquist are omitted. The `ref/sim dB` ratio shows `-`
  when either band's relative energy is at or below −100 dB.
- **Gate latency** uses a 5 ms centered RMS envelope with open and close
  thresholds of −20 dB and −26 dB relative to the peak envelope. Event
  times are window-center times and latency is `reference - simulated`.
  Common window smoothing cancels in the latency difference and remains in
  absolute edge times.
- **Tone latency** uses the dominant frequency and a centered complex
  demodulation window of 20 ms (or two cycles if longer), with on and off
  thresholds of −20 dB and −26 dB relative to the peak. Latency is
  `reference - simulated`.
- **False-positive guard** fails on silence (AC RMS below 32 LSB, about
  −60 dBFS for PCM16 and −156 dBFS for PCM32, while raw native PCM32
  output has thousands of LSB), low correlation (`|r| < 0.5`) or an
  ambiguous lag peak ratio (`< 1.1`). It warns on clipping samples and
  `|DC| > 0.01`. Exit status is 0 for PASS, 2 for WARN or FAIL, and 1 for
  input or format errors.

## Validation cases

These synthetic cases are reproducible with the local CLI and the example.

- `--dsp-wav off=60,on=58,hit=32` compared with itself gives AC RMS
  about −121 dBFS (quiet native PCM32), lag 0 samples, normalized
  correlation +1.0000, peak ratio about 2.4 and guard PASS.
- `--dsp-wav-normalized off=60,on=58,hit=32` compared with itself
  gives AC RMS about −28.5 dBFS, lag 0 samples, normalized correlation
  +1.0000, peak ratio about 2.4 and guard PASS.
- Raw `--dsp-wav` compared with normalized `--dsp-wav-normalized` of the
  same plan gives lag 0 samples, normalized correlation +1.0000, gain
  about +92 dB and guard PASS. The gain is relative because the raw file
  has a lower peak.
- `--dsp-wav off=60,off-hit=30,on=58,hit=32` compared with itself has two
  identical bursts about 2112 samples apart, peak ratio about 1.01 and
  guard FAIL from ambiguous lag.
- Swapping the two inputs reverses the reported lag sign and inverts the
  gain (`0.5` becomes `2.0`), and the guard still passes.
- A 3-sample clip is rejected as too short, a 20 ms chirp is accepted, a
  quiet PCM16 sine at −83 dBFS (about 2 LSB RMS) is flagged silent, a
  1 kHz periodic tone is flagged ambiguous and a clipped PCM16 signal
  warns on clipping.

## DSP expectations and limits

The emulator's receive path is documented in [DSP.md](DSP.md). It uses
48 kHz PCM32 serial output, a 33-tap receive FIR whose three loads assume
containing aligned word and doubleword reads, an 80-tap audio FIR, band A
input inversion and a 32-block silent tail after `--dsp-audio`.
Calibration can quantify lag, phase, gain and filter differences against a
reference. It cannot prove the FIR alignment assumption, speaker routing,
RF behavior or physical fidelity. It cannot resolve a genuinely ambiguous
repeated or periodic signal, and normalized outputs have relative gain. A
physical reference is only as good as its own capture and conversion. The
tool prints a path-free report without raw samples.
