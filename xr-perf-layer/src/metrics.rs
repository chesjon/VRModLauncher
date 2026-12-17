//! Accurate per-frame OpenXR timing telemetry, percentiles (Avg / P95 / P99 / P99.9),
//! GPU/CPU frametime histories, and render-thread CPU measurement.

use crate::hw_sensors::HardwareTelemetry;
use std::collections::VecDeque;
use std::time::Instant;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId};
use windows::Win32::System::WindowsProgramming::QueryThreadCycleTime;

pub const GRAPH_SAMPLES: usize = 96;
const PERCENTILE_WINDOW: usize = 360;

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub fps: f32,
    pub fps_avg: f32,
    pub fps_p95: f32,
    pub fps_p99: f32,
    pub fps_p999: f32,

    pub frame_ms: f32,
    pub gpu_ms: f32,
    pub cpu_app_ms: f32,
    pub cpu_render_ms: f32,
    pub wait_ms: f32,

    pub display_hz: f32,
    pub budget_ms: f32,
    pub headroom_pct: f32,
    pub dropped_frames: u32,
    pub total_frames: u32,

    pub gpu_history_ms: [f32; GRAPH_SAMPLES],
    pub cpu_history_ms: [f32; GRAPH_SAMPLES],
    pub history_len: usize,

    pub hw: HardwareTelemetry,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            fps: 0.0,
            fps_avg: 0.0,
            fps_p95: 0.0,
            fps_p99: 0.0,
            fps_p999: 0.0,
            frame_ms: 0.0,
            gpu_ms: 0.0,
            cpu_app_ms: 0.0,
            cpu_render_ms: 0.0,
            wait_ms: 0.0,
            display_hz: 90.0,
            budget_ms: 11.11,
            headroom_pct: 0.0,
            dropped_frames: 0,
            total_frames: 0,
            gpu_history_ms: [0.0; GRAPH_SAMPLES],
            cpu_history_ms: [0.0; GRAPH_SAMPLES],
            history_len: 0,
            hw: HardwareTelemetry::default(),
        }
    }
}

fn current_thread_cycles() -> Option<u64> {
    let mut cycles: u64 = 0;
    unsafe {
        QueryThreadCycleTime(GetCurrentThread(), &mut cycles).ok()?;
    }
    Some(cycles)
}

#[inline]
fn read_tsc() -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::x86::_rdtsc()
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        0
    }
}

pub struct FrameMetrics {
    wait_start: Option<Instant>,
    accum_wait_ms: f32,
    begin_start: Option<Instant>,
    last_end_time: Option<Instant>,
    last_thread_id: Option<u32>,
    last_thread_cycles: Option<u64>,
    tsc_cal_start_instant: Instant,
    tsc_cal_start_ticks: u64,
    tsc_cycles_per_ms: Option<f64>,
    tsc_cal_locked: bool,
    predicted_period_ns: i64,

    // Rolling 1-second timestamps for live FPS
    frame_timestamps: VecDeque<Instant>,
    // Rolling window of frame intervals (ms) for Avg, P95, P99, P99.9
    frame_window_ms: VecDeque<f32>,

    // Exponentially smoothed values for readable HUD numbers
    ema_frame_ms: f32,
    ema_gpu_ms: f32,
    ema_cpu_app_ms: f32,
    ema_cpu_render_ms: f32,
    ema_wait_ms: f32,

    // Latest hardware GPU timestamp measurement (from D3D11/D3D12 queries)
    last_hw_gpu_ms: Option<f32>,

    // Ring buffers for GPU & CPU sparkline graphs
    gpu_history: [f32; GRAPH_SAMPLES],
    cpu_history: [f32; GRAPH_SAMPLES],
    history_head: usize,
    history_len: usize,

    dropped_frames: u32,
    total_frames: u32,
}

impl FrameMetrics {
    pub fn new() -> Self {
        Self {
            wait_start: None,
            accum_wait_ms: 0.0,
            begin_start: None,
            last_end_time: None,
            last_thread_id: Some(unsafe { GetCurrentThreadId() }),
            last_thread_cycles: current_thread_cycles(),
            tsc_cal_start_instant: Instant::now(),
            tsc_cal_start_ticks: read_tsc(),
            tsc_cycles_per_ms: None,
            tsc_cal_locked: false,
            predicted_period_ns: 11_111_111, // ~90 Hz default until xrWaitFrame updates
            frame_timestamps: VecDeque::with_capacity(256),
            frame_window_ms: VecDeque::with_capacity(PERCENTILE_WINDOW + 1),
            ema_frame_ms: 11.11,
            ema_gpu_ms: 0.0,
            ema_cpu_app_ms: 0.0,
            ema_cpu_render_ms: 0.0,
            ema_wait_ms: 0.0,
            last_hw_gpu_ms: None,
            gpu_history: [0.0; GRAPH_SAMPLES],
            cpu_history: [0.0; GRAPH_SAMPLES],
            history_head: 0,
            history_len: 0,
            dropped_frames: 0,
            total_frames: 0,
        }
    }

    pub fn on_wait_frame_start(&mut self) {
        self.wait_start = Some(Instant::now());
    }

    pub fn on_wait_frame_end(&mut self, predicted_display_period_ns: i64) {
        if let Some(start) = self.wait_start.take() {
            self.accum_wait_ms = start.elapsed().as_secs_f32() * 1000.0;
        }
        if predicted_display_period_ns > 1_000_000 && predicted_display_period_ns < 100_000_000 {
            self.predicted_period_ns = predicted_display_period_ns;
        }
    }

    pub fn on_begin_frame(&mut self) {
        self.begin_start = Some(Instant::now());
    }

    /// `hw_gpu_ms` is the xrBeginFrame..xrEndFrame timestamp span; `gpu_busy_ms` is the GPU time
    /// this process used since the previous frame.
    pub fn on_end_frame(
        &mut self,
        hw: HardwareTelemetry,
        hw_gpu_ms: Option<f32>,
        gpu_busy_ms: Option<f32>,
    ) {
        let now = Instant::now();
        self.total_frames = self.total_frames.wrapping_add(1);

        let budget_ms = (self.predicted_period_ns as f32) / 1_000_000.0;

        // 1. Wall-clock frame-to-frame interval
        let frame_ms = if let Some(prev) = self.last_end_time {
            (now.saturating_duration_since(prev).as_secs_f32() * 1000.0).clamp(0.5, 250.0)
        } else {
            budget_ms
        };
        self.last_end_time = Some(now);

        // 2. Compositor vsync wait time in xrWaitFrame
        let wait_ms = self.accum_wait_ms.clamp(0.0, frame_ms);
        self.accum_wait_ms = 0.0;

        // 3. Submit time (xrBeginFrame -> xrEndFrame)
        let submit_ms = if let Some(begin) = self.begin_start.take() {
            (now.saturating_duration_since(begin).as_secs_f32() * 1000.0).clamp(0.0, frame_ms)
        } else {
            0.0
        };

        // 4. Actual CPU cycles consumed by the render thread (excludes sleeps & vsync waits)
        // Uses QueryThreadCycleTime (RDTSC-backed, sub-microsecond resolution) instead of
        // GetThreadTimes (which quantizes to ~15.6 ms Windows clock ticks).
        if !self.tsc_cal_locked {
            let cal_elapsed_ms = now
                .saturating_duration_since(self.tsc_cal_start_instant)
                .as_secs_f64()
                * 1000.0;
            if cal_elapsed_ms >= 50.0 {
                let tsc_delta = read_tsc().saturating_sub(self.tsc_cal_start_ticks);
                if tsc_delta > 0 {
                    let cpm = tsc_delta as f64 / cal_elapsed_ms;
                    // Sanity-check: 0.1 GHz .. 20 GHz (100_000 .. 20_000_000 cycles/ms)
                    if (100_000.0..=20_000_000.0).contains(&cpm) {
                        self.tsc_cycles_per_ms = Some(cpm);
                        if cal_elapsed_ms >= 500.0 {
                            self.tsc_cal_locked = true;
                        }
                    }
                }
            }
        }

        let cur_tid = unsafe { GetCurrentThreadId() };
        let thread_cpu_ms = if let Some(cur_cycles) = current_thread_cycles() {
            let prev_cycles = if self.last_thread_id == Some(cur_tid) {
                self.last_thread_cycles
            } else {
                None
            };
            self.last_thread_id = Some(cur_tid);
            self.last_thread_cycles = Some(cur_cycles);

            match (prev_cycles, self.tsc_cycles_per_ms) {
                (Some(prev), Some(cycles_per_ms)) if cycles_per_ms > 0.0 => {
                    let delta = cur_cycles.saturating_sub(prev);
                    ((delta as f64 / cycles_per_ms) as f32).clamp(0.0, frame_ms)
                }
                _ => submit_ms,
            }
        } else {
            submit_ms
        };

        // App CPU frametime = total frame interval minus vsync wait (at least render-thread CPU time)
        let cpu_app_ms = (frame_ms - wait_ms).max(thread_cpu_ms).clamp(0.1, frame_ms);
        let cpu_render_ms = thread_cpu_ms.max(submit_ms).clamp(0.0, cpu_app_ms);

        // 5. GPU frametime: prefer true per-frame D3D11/D3D12 hardware GPU timestamp queries
        //    when they bracket the actual 3D scene render. In UEVR (especially DX12), the engine
        //    renders the scene *before* xrBeginFrame and xrBeginFrame..xrEndFrame only wraps the
        //    ~0.2 ms swapchain copy; detect that case and use this process's GPU busy time, or
        //    whole-GPU NVML utilization * frame_ms where the busy counter is unavailable.
        if let Some(measured) = hw_gpu_ms {
            self.last_hw_gpu_ms = Some(measured);
        }
        let nvml_gpu_ms = hw
            .gpu_load_pct
            .map(|load_pct| (frame_ms * (load_pct as f32 / 100.0)).clamp(0.1, frame_ms));
        let whole_frame_gpu_ms = gpu_busy_ms
            .map(|ms| ms.clamp(0.05, 250.0))
            .or(nvml_gpu_ms);

        let gpu_ms = match hw_gpu_ms.or(self.last_hw_gpu_ms) {
            Some(measured) => {
                let is_blit_only = match whole_frame_gpu_ms {
                    Some(whole) => whole >= frame_ms * 0.15 && measured < (whole * 0.35).min(1.5),
                    None => measured < 0.6 && cpu_app_ms > 2.5,
                };
                if is_blit_only {
                    whole_frame_gpu_ms.unwrap_or(cpu_app_ms)
                } else {
                    measured.clamp(0.05, 250.0)
                }
            }
            None => whole_frame_gpu_ms.unwrap_or(cpu_app_ms),
        };

        // 6. Missed / reprojected frame detection (> 1.25x display period)
        if self.total_frames > 15 && frame_ms > budget_ms * 1.25 {
            self.dropped_frames = self.dropped_frames.wrapping_add(1);
        }

        // Frame-rate-independent exponential moving averages for readable, responsive HUD numbers
        // (tau = 65 ms -> ~0.157 alpha at 90 Hz, ~0.289 at 45 Hz reprojection).
        const EMA_TAU_MS: f32 = 65.0;
        let alpha = (1.0 - (-frame_ms / EMA_TAU_MS).exp()).clamp(0.05, 0.65);
        if self.total_frames <= 3 {
            self.ema_frame_ms = frame_ms;
            self.ema_gpu_ms = gpu_ms;
            self.ema_cpu_app_ms = cpu_app_ms;
            self.ema_cpu_render_ms = cpu_render_ms;
            self.ema_wait_ms = wait_ms;
        } else {
            self.ema_frame_ms = self.ema_frame_ms * (1.0 - alpha) + frame_ms * alpha;
            self.ema_gpu_ms = self.ema_gpu_ms * (1.0 - alpha) + gpu_ms * alpha;
            self.ema_cpu_app_ms = self.ema_cpu_app_ms * (1.0 - alpha) + cpu_app_ms * alpha;
            self.ema_cpu_render_ms = self.ema_cpu_render_ms * (1.0 - alpha) + cpu_render_ms * alpha;
            self.ema_wait_ms = self.ema_wait_ms * (1.0 - alpha) + wait_ms * alpha;
        }

        // Push to GPU & CPU sparkline ring buffers
        self.gpu_history[self.history_head] = gpu_ms;
        self.cpu_history[self.history_head] = cpu_app_ms;
        self.history_head = (self.history_head + 1) % GRAPH_SAMPLES;
        if self.history_len < GRAPH_SAMPLES {
            self.history_len += 1;
        }

        // Rolling frame-time window for Avg / P95 / P99 / P99.9
        self.frame_window_ms.push_back(frame_ms);
        if self.frame_window_ms.len() > PERCENTILE_WINDOW {
            self.frame_window_ms.pop_front();
        }

        // 0.5-second rolling window for responsive live FPS
        self.frame_timestamps.push_back(now);
        while let Some(&front) = self.frame_timestamps.front() {
            if now.saturating_duration_since(front).as_secs_f32() > 0.5 {
                self.frame_timestamps.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn snapshot(&self, hw: HardwareTelemetry) -> TelemetrySnapshot {
        let budget_ms = (self.predicted_period_ns as f32) / 1_000_000.0;
        let display_hz = if budget_ms > 0.1 {
            1000.0 / budget_ms
        } else {
            90.0
        };

        let fps = if self.frame_timestamps.len() >= 2 {
            let first = *self.frame_timestamps.front().unwrap();
            let last = *self.frame_timestamps.back().unwrap();
            let span = last.saturating_duration_since(first).as_secs_f32();
            if span > 0.05 {
                (self.frame_timestamps.len() - 1) as f32 / span
            } else if self.ema_frame_ms > 0.1 {
                1000.0 / self.ema_frame_ms
            } else {
                0.0
            }
        } else if self.ema_frame_ms > 0.1 {
            1000.0 / self.ema_frame_ms
        } else {
            0.0
        };

        // Compute FPS Avg, P95, P99, P99.9 from rolling frame-time window
        let (fps_avg, fps_p95, fps_p99, fps_p999) = if !self.frame_window_ms.is_empty() {
            let mut sorted: Vec<f32> = self.frame_window_ms.iter().copied().collect();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let n = sorted.len();
            let sum: f32 = sorted.iter().sum();
            let mean_ms = (sum / n as f32).max(0.1);
            let pct_ms = |p: f32| -> f32 {
                let idx = ((n - 1) as f32 * p).round() as usize;
                sorted[idx.min(n - 1)].max(0.1)
            };
            (
                1000.0 / mean_ms,
                1000.0 / pct_ms(0.95),
                1000.0 / pct_ms(0.99),
                1000.0 / pct_ms(0.999),
            )
        } else {
            (fps, fps, fps, fps)
        };

        // Accurate Headroom %: based on the heavier of GPU or CPU App frametime vs display budget
        let bottleneck_ms = self.ema_gpu_ms.max(self.ema_cpu_app_ms);
        let headroom_pct = if budget_ms > 0.1 {
            ((budget_ms - bottleneck_ms) / budget_ms * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        // Unwrap GPU & CPU sparkline histories chronologically
        let mut gpu_ordered = [0.0f32; GRAPH_SAMPLES];
        let mut cpu_ordered = [0.0f32; GRAPH_SAMPLES];
        if self.history_len == GRAPH_SAMPLES {
            for i in 0..GRAPH_SAMPLES {
                let src = (self.history_head + i) % GRAPH_SAMPLES;
                gpu_ordered[i] = self.gpu_history[src];
                cpu_ordered[i] = self.cpu_history[src];
            }
        } else {
            for i in 0..self.history_len {
                gpu_ordered[i] = self.gpu_history[i];
                cpu_ordered[i] = self.cpu_history[i];
            }
        }

        TelemetrySnapshot {
            fps,
            fps_avg,
            fps_p95,
            fps_p99,
            fps_p999,
            frame_ms: self.ema_frame_ms,
            gpu_ms: self.ema_gpu_ms,
            cpu_app_ms: self.ema_cpu_app_ms,
            cpu_render_ms: self.ema_cpu_render_ms,
            wait_ms: self.ema_wait_ms,
            display_hz,
            budget_ms,
            headroom_pct,
            dropped_frames: self.dropped_frames,
            total_frames: self.total_frames,
            gpu_history_ms: gpu_ordered,
            cpu_history_ms: cpu_ordered,
            history_len: self.history_len,
            hw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn thread_cycle_time_has_no_clock_tick_spikes() {
        let mut metrics = FrameMetrics::new();
        // Wait past the 50ms minimum TSC calibration window.
        std::thread::sleep(Duration::from_millis(60));

        let hw = HardwareTelemetry::default();
        // Simulate 45 frames at ~90 Hz: ~8.5 ms vsync wait + ~2.5 ms real CPU work.
        for _ in 0..45 {
            metrics.on_wait_frame_start();
            std::thread::sleep(Duration::from_millis(8));
            metrics.on_wait_frame_end(11_111_111);

            metrics.on_begin_frame();
            let busy_start = Instant::now();
            let mut acc: u64 = 0;
            while busy_start.elapsed() < Duration::from_micros(2500) {
                acc = acc.wrapping_add(1);
                std::hint::black_box(acc);
            }
            metrics.on_end_frame(hw.clone(), None, None);
        }

        let snap = metrics.snapshot(hw);
        assert!(
            metrics.tsc_cycles_per_ms.is_some(),
            "TSC frequency should be calibrated"
        );
        // Inspect the last 30 calibrated frames (skip initial warmup).
        let samples = &snap.cpu_history_ms[snap.history_len.saturating_sub(30)..snap.history_len];
        let max_ms = samples.iter().copied().fold(0.0f32, f32::max);
        let min_ms = samples.iter().copied().fold(f32::MAX, f32::min);
        let avg_ms = samples.iter().sum::<f32>() / samples.len() as f32;

        // With GetThreadTimes, ~16% of frames spiked to frame_ms (~11 ms).
        // With QueryThreadCycleTime, every frame should stay near ~2.5 ms.
        assert!(
            avg_ms >= 1.5 && avg_ms <= 5.0,
            "unexpected avg cpu_app_ms={avg_ms:.2} (min={min_ms:.2}, max={max_ms:.2})"
        );
        assert!(
            max_ms < 8.0,
            "detected quantization spike: max cpu_app_ms={max_ms:.2} (avg={avg_ms:.2})"
        );
    }

    #[test]
    fn hw_gpu_timestamps_spike_and_drop_immediately_on_graph() {
        let mut metrics = FrameMetrics::new();
        let hw = HardwareTelemetry {
            gpu_load_pct: Some(99), // stale high NVML load should be ignored once HW timestamps arrive
            ..Default::default()
        };

        for i in 0..10 {
            let gpu_sample = if i == 5 { 14.5 } else { 6.2 };
            metrics.on_end_frame(hw.clone(), Some(gpu_sample), None);
        }

        let snap = metrics.snapshot(hw);
        assert_eq!(snap.history_len, 10);
        assert!((snap.gpu_history_ms[4] - 6.2).abs() < 0.01);
        assert!((snap.gpu_history_ms[5] - 14.5).abs() < 0.01);
        assert!((snap.gpu_history_ms[6] - 6.2).abs() < 0.01);
        assert!((snap.gpu_history_ms[9] - 6.2).abs() < 0.01);
        // Smoothed readout should be much closer to 6.2 than 14.5 after 4 normal frames.
        assert!(snap.gpu_ms < 10.0, "expected EMA gpu_ms to decay, got {}", snap.gpu_ms);
    }

    #[test]
    fn blit_only_timestamps_use_process_gpu_busy_time() {
        let hw = HardwareTelemetry {
            gpu_load_pct: Some(95),
            ..Default::default()
        };
        let last_gpu_ms = |span: Option<f32>, busy: Option<f32>| {
            let mut metrics = FrameMetrics::new();
            metrics.on_end_frame(hw, span, busy); // first frame_ms is the 11.11 ms budget
            metrics.snapshot(hw).gpu_history_ms[0]
        };

        // UEVR DX12: the span only covers the swapchain copy.
        assert!((last_gpu_ms(Some(0.16), Some(6.3)) - 6.3).abs() < 0.01);
        // Native OpenXR: the span covers the scene and stays authoritative.
        assert!((last_gpu_ms(Some(6.2), Some(6.3)) - 6.2).abs() < 0.01);
        // Busy counter unavailable: unchanged NVML fallback.
        assert!((last_gpu_ms(Some(0.16), None) - 11.11 * 0.95).abs() < 0.01);
    }
}
