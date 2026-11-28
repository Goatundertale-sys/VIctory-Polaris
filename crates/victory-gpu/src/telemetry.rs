//! Polaris real-time performance telemetry (`VICTORY_TELEMETRY_CSV=<path>`).
//!
//! Strictly separates:
//! - `engine_fps`: title simulation/engine frame tokens per second (`crate::frame::current()`).
//! - `rendered_fps`: real D3D12 frames rendered by the title and submitted to `present_planes`.
//! - `generated_fps`: interpolated sub-frames produced by Frame Generation (Streamline/FSR or Native Polaris FG).
//! - `presented_fps`: total frames presented to the swap chain (`rendered_fps + generated_fps`).

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Total generated (interpolated) frames presented by Polaris Native FG since start.
pub static POLARIS_GENERATED_FRAMES: AtomicU64 = AtomicU64::new(0);
/// Cumulative GPU/CPU microseconds spent inside Polaris Native FG in the current meter window.
pub static POLARIS_FG_US: AtomicU64 = AtomicU64::new(0);
/// Active Polaris Native FG multiplier (1 = OFF, 2 = 2x, 3 = 3x, 4 = 4x).
pub static POLARIS_FG_MULTIPLIER: AtomicU32 = AtomicU32::new(1);

/// Latest 1% low rendered FPS * 10 for the on-screen HUD (`panel.rs`).
pub static LOW_1PCT_TENTHS: AtomicU32 = AtomicU32::new(0);
/// Latest P99 rendered frame time * 10 (in tenths of ms) for the on-screen HUD.
pub static P99_MS_TENTHS: AtomicU32 = AtomicU32::new(0);

struct State {
    started: Instant,
    last_frame_at: Option<Instant>,
    window_dts_ms: Vec<f64>,
    last_engine_token: u64,
    last_polaris_gen: u64,
    last_page_faults: u32,
    csv: Option<BufWriter<File>>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| {
        let csv = std::env::var_os("VICTORY_TELEMETRY_CSV").and_then(|path| {
            let need_header = std::fs::metadata(&path).map_or(true, |m| m.len() == 0);
            let file = OpenOptions::new().create(true).append(true).open(&path).ok()?;
            let mut writer = BufWriter::new(file);
            if need_header {
                let _ = writeln!(
                    writer,
                    "elapsed_s,engine_fps,rendered_fps,generated_fps,presented_fps,frame_ms_avg,p50_ms,p95_ms,p99_ms,low_1pct_fps,low_0_1pct_fps,cpu_submit_ms,gpu_wait_ms,gpu_busy_ms,copy_up_ms,copy_up_mb,tex_up_ms,tex_up_mb,copy_back_ms,copy_back_mb,draws_frame,dropped_frame,vram_used_mb,vram_budget_mb,ram_working_mb,ram_private_mb,page_faults_s,fg_cost_ms,est_latency_ms"
                );
                let _ = writer.flush();
            }
            Some(writer)
        });
        let (_, _, faults) = process_memory_and_faults();
        Mutex::new(State {
            started: Instant::now(),
            last_frame_at: None,
            window_dts_ms: Vec::with_capacity(256),
            last_engine_token: crate::frame::current(),
            last_polaris_gen: POLARIS_GENERATED_FRAMES.load(Ordering::Relaxed),
            last_page_faults: faults,
            csv,
        })
    })
}

/// Total shown frames per rendered frame across both Streamline/FSR and Polaris Native FG.
pub fn total_shown_per_frame() -> u32 {
    let sl = crate::streamline::shown_per_frame().max(1);
    let pol = POLARIS_FG_MULTIPLIER.load(Ordering::Relaxed).max(1);
    sl.max(pol)
}

/// Called once per real rendered frame in `Host::present_planes`.
pub fn record_rendered_frame() {
    let now = Instant::now();
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev) = s.last_frame_at.replace(now) {
        let dt_ms = now.duration_since(prev).as_secs_f64() * 1000.0;
        if dt_ms > 0.0 && dt_ms < 60_000.0 {
            s.window_dts_ms.push(dt_ms);
        }
    }
}

pub(crate) struct Snapshot<'a> {
    pub elapsed_window_s: f64,
    pub rendered_frames: f64,
    pub cpu_submit_ms: f64,
    pub gpu_wait_ms: f64,
    pub gpu_busy_ms: f64,
    pub copy_up_ms: f64,
    pub copy_up_mb: f64,
    pub tex_up_ms: f64,
    pub tex_up_mb: f64,
    pub copy_back_ms: f64,
    pub copy_back_mb: f64,
    pub draws_per_frame: f64,
    pub dropped_per_frame: f64,
    pub host: Option<&'a crate::host::Host>,
}

#[allow(dead_code)]
pub(crate) struct Rates {
    pub engine_fps: f64,
    pub rendered_fps: f64,
    pub generated_fps: f64,
    pub presented_fps: f64,
    pub low_1pct_fps: f64,
    pub p99_ms: f64,
}

/// Emits one interval row (every ~1 s from `Meter::frame`) and returns exact separated FPS metrics.
pub(crate) fn emit_interval(snap: Snapshot<'_>) -> Rates {
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    let secs = snap.elapsed_window_s.max(1e-6);
    let rendered_fps = snap.rendered_frames / secs;

    let cur_token = crate::frame::current();
    let engine_delta = cur_token.saturating_sub(s.last_engine_token);
    s.last_engine_token = cur_token;
    let engine_fps = if engine_delta > 0 {
        engine_delta as f64 / secs
    } else {
        rendered_fps
    };

    let cur_pol_gen = POLARIS_GENERATED_FRAMES.load(Ordering::Relaxed);
    let pol_gen_delta = cur_pol_gen.saturating_sub(s.last_polaris_gen);
    s.last_polaris_gen = cur_pol_gen;

    let sl_per = crate::streamline::shown_per_frame().max(1);
    let generated_fps = if pol_gen_delta > 0 {
        pol_gen_delta as f64 / secs
    } else if sl_per > 1 {
        rendered_fps * f64::from(sl_per - 1)
    } else {
        0.0
    };
    let presented_fps = rendered_fps + generated_fps;

    let frame_ms_avg = secs * 1000.0 / snap.rendered_frames.max(1.0);
    let (p50_ms, p95_ms, p99_ms, low_1pct_fps, low_0_1pct_fps) =
        percentiles(&mut s.window_dts_ms, frame_ms_avg);
    s.window_dts_ms.clear();

    LOW_1PCT_TENTHS.store((low_1pct_fps * 10.0).round() as u32, Ordering::Relaxed);
    P99_MS_TENTHS.store((p99_ms * 10.0).round() as u32, Ordering::Relaxed);

    let fg_cost_ms = POLARIS_FG_US.swap(0, Ordering::Relaxed) as f64 / 1000.0 / snap.rendered_frames.max(1.0);
    let hold_ms = if generated_fps > 0.5 { frame_ms_avg * 0.5 } else { 0.0 };
    let est_latency_ms = frame_ms_avg + snap.cpu_submit_ms + hold_ms + fg_cost_ms;

    let [vram_budget, vram_used, _, _] = snap
        .host
        .and_then(|h| h.video_memory())
        .unwrap_or_default();
    let (working_bytes, private_bytes, faults) = process_memory_and_faults();
    let fault_delta = faults.wrapping_sub(s.last_page_faults);
    s.last_page_faults = faults;
    let page_faults_s = f64::from(fault_delta) / secs;

    let elapsed_s = s.started.elapsed().as_secs_f64();
    if let Some(csv) = s.csv.as_mut() {
        let _ = writeln!(
            csv,
            "{elapsed_s:.3},{engine_fps:.2},{rendered_fps:.2},{generated_fps:.2},{presented_fps:.2},{frame_ms_avg:.2},{p50_ms:.2},{p95_ms:.2},{p99_ms:.2},{low_1pct_fps:.2},{low_0_1pct_fps:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.1},{:.1},{},{},{:.1},{:.1},{page_faults_s:.1},{fg_cost_ms:.3},{est_latency_ms:.2}",
            snap.cpu_submit_ms,
            snap.gpu_wait_ms,
            snap.gpu_busy_ms,
            snap.copy_up_ms,
            snap.copy_up_mb,
            snap.tex_up_ms,
            snap.tex_up_mb,
            snap.copy_back_ms,
            snap.copy_back_mb,
            snap.draws_per_frame,
            snap.dropped_per_frame,
            vram_used >> 20,
            vram_budget >> 20,
            working_bytes as f64 / (1024.0 * 1024.0),
            private_bytes as f64 / (1024.0 * 1024.0),
        );
        let _ = csv.flush();
    }

    Rates {
        engine_fps,
        rendered_fps,
        generated_fps,
        presented_fps,
        low_1pct_fps,
        p99_ms,
    }
}

fn percentiles(dts: &mut [f64], fallback_ms: f64) -> (f64, f64, f64, f64, f64) {
    if dts.is_empty() {
        let fps = 1000.0 / fallback_ms.max(0.001);
        return (fallback_ms, fallback_ms, fallback_ms, fps, fps);
    }
    dts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = dts.len();
    let pick = |q: f64| -> f64 {
        let idx = ((n as f64 - 1.0) * q).round() as usize;
        dts[idx.min(n - 1)]
    };
    let p50 = pick(0.50);
    let p95 = pick(0.95);
    let p99 = pick(0.99);

    let worst_1pct_count = ((n as f64 * 0.01).ceil() as usize).clamp(1, n);
    let worst_1pct_avg = dts[n - worst_1pct_count..].iter().sum::<f64>() / worst_1pct_count as f64;
    let low_1pct_fps = 1000.0 / worst_1pct_avg.max(0.001);

    let worst_0_1pct_count = ((n as f64 * 0.001).ceil() as usize).clamp(1, n);
    let worst_0_1pct_avg =
        dts[n - worst_0_1pct_count..].iter().sum::<f64>() / worst_0_1pct_count as f64;
    let low_0_1pct_fps = 1000.0 / worst_0_1pct_avg.max(0.001);

    (p50, p95, p99, low_1pct_fps, low_0_1pct_fps)
}

#[cfg(windows)]
fn process_memory_and_faults() -> (u64, u64, u32) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: current process handle and properly sized struct.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (
        c.WorkingSetSize as u64,
        c.PagefileUsage as u64,
        c.PageFaultCount,
    )
}

#[cfg(not(windows))]
fn process_memory_and_faults() -> (u64, u64, u32) {
    (0, 0, 0)
}
