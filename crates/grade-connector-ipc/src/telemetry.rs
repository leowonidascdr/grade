use serde::{Deserialize, Serialize};

/// One mebibyte in bytes.
pub const MIB: u64 = 1024 * 1024;

/// Official Grade orchestrator idle RAM target (Deliberação Oficial §4.1, Registro Tecnológico §3.1).
pub const ORCHESTRATOR_IDLE_TARGET_BYTES: u64 = 100 * MIB;

/// Official Grade orchestrator normal-operation RAM target (Deliberação Oficial §4.1).
pub const ORCHESTRATOR_NORMAL_TARGET_BYTES: u64 = 300 * MIB;

/// Official consolidated (orchestrator + editor worker) alert reference threshold (§4.1).
pub const CONSOLIDATED_ALERT_THRESHOLD_BYTES: u64 = 500 * MIB;

/// Per-process memory and CPU sample (fields are `None` when OS probe is unavailable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessMemorySample {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_time_ms: Option<u64>,
}

/// Separated and consolidated RAM telemetry snapshot (applicable to every editor connector, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTelemetrySnapshot {
    pub orchestrator: ProcessMemorySample,
    pub worker: ProcessMemorySample,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consolidated_rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consolidated_peak_rss_bytes: Option<u64>,
}

impl MemoryTelemetrySnapshot {
    /// Builds a snapshot preserving both layers separately AND consolidated totals so worker
    /// consumption is never hidden behind orchestrator metrics (§4.1).
    pub fn from_samples(orchestrator: ProcessMemorySample, worker: ProcessMemorySample) -> Self {
        let consolidated_rss_bytes = match (orchestrator.rss_bytes, worker.rss_bytes) {
            (Some(o), Some(w)) => Some(o.saturating_add(w)),
            _ => None,
        };
        let consolidated_peak_rss_bytes = match (orchestrator.peak_rss_bytes, worker.peak_rss_bytes)
        {
            (Some(o), Some(w)) => Some(o.saturating_add(w)),
            _ => None,
        };
        Self {
            orchestrator,
            worker,
            consolidated_rss_bytes,
            consolidated_peak_rss_bytes,
        }
    }
}

/// Advisory adaptive resource response (never imposes hard kill quotas on valid production, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveAction {
    KeepDefault,
    ThrottlePreviews,
    SerializeBatchWork,
    PauseAndReconcileAdvised,
}

/// Configurable thresholds for separated and consolidated RAM telemetry evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPolicy {
    pub orchestrator_idle_target_bytes: u64,
    pub orchestrator_normal_target_bytes: u64,
    pub consolidated_alert_threshold_bytes: u64,
}

impl MemoryPolicy {
    /// Returns the official policy ratified on 2026-12-11 (100 / 300 / 500 MiB).
    pub const fn official_default() -> Self {
        Self {
            orchestrator_idle_target_bytes: ORCHESTRATOR_IDLE_TARGET_BYTES,
            orchestrator_normal_target_bytes: ORCHESTRATOR_NORMAL_TARGET_BYTES,
            consolidated_alert_threshold_bytes: CONSOLIDATED_ALERT_THRESHOLD_BYTES,
        }
    }

    /// Evaluates separated orchestrator and consolidated usage without hiding worker peaks.
    pub fn evaluate(&self, snapshot: &MemoryTelemetrySnapshot) -> MemoryEvaluation {
        let orch_rss = snapshot.orchestrator.rss_bytes.unwrap_or(0);
        let consolidated_rss = snapshot
            .consolidated_rss_bytes
            .or(snapshot.worker.rss_bytes)
            .unwrap_or(orch_rss);

        let orchestrator_above_idle_target = orch_rss > self.orchestrator_idle_target_bytes;
        let orchestrator_above_normal_target = orch_rss > self.orchestrator_normal_target_bytes;
        let consolidated_alert_triggered =
            consolidated_rss >= self.consolidated_alert_threshold_bytes;

        let adaptive_action = if orchestrator_above_normal_target && consolidated_alert_triggered {
            AdaptiveAction::PauseAndReconcileAdvised
        } else if consolidated_alert_triggered {
            AdaptiveAction::SerializeBatchWork
        } else if orchestrator_above_normal_target || orchestrator_above_idle_target {
            AdaptiveAction::ThrottlePreviews
        } else {
            AdaptiveAction::KeepDefault
        };

        MemoryEvaluation {
            orchestrator_above_idle_target,
            orchestrator_above_normal_target,
            consolidated_alert_triggered,
            adaptive_action,
            hard_quota_kill_forbidden: true,
        }
    }
}

/// Evaluation outcome of a [`MemoryTelemetrySnapshot`] under a [`MemoryPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvaluation {
    pub orchestrator_above_idle_target: bool,
    pub orchestrator_above_normal_target: bool,
    pub consolidated_alert_triggered: bool,
    pub adaptive_action: AdaptiveAction,
    /// Policy invariant (§4.1): rigid memory/CPU hard quotas interrupting valid production are forbidden.
    pub hard_quota_kill_forbidden: bool,
}

/// Summary latency statistics in microseconds for controlled benchmarks (Diretrizes §11 / Fase 3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyStats {
    pub count: usize,
    pub min_us: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
    pub mean_us: f64,
}

impl LatencyStats {
    /// Computes exact min, median (`p50`), 95th percentile (`p95`), max, and mean from microsecond samples.
    pub fn from_micros(samples: &[u64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let n = sorted.len();
        let min_us = sorted[0];
        let max_us = sorted[n - 1];
        let sum: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
        let mean_us = (sum as f64) / (n as f64);

        let p50_us = if n % 2 == 1 {
            sorted[n / 2]
        } else {
            let a = u128::from(sorted[n / 2 - 1]);
            let b = u128::from(sorted[n / 2]);
            ((a + b) / 2) as u64
        };

        // Nearest-rank 95th percentile: ceil(0.95 * n) - 1, clamped to valid bounds.
        let p95_rank = ((95 * n).div_ceil(100)).saturating_sub(1).min(n - 1);
        let p95_us = sorted[p95_rank];

        Some(Self {
            count: n,
            min_us,
            p50_us,
            p95_us,
            max_us,
            mean_us,
        })
    }
}

/// Samples current RSS, peak RSS, and cumulative CPU time for `pid` without `unsafe`.
///
/// On Linux this reads `/proc/<pid>/status` and `/proc/<pid>/stat`; on platforms without a
/// zero-unsafe procfs probe, fields return `None` rather than fabricated numbers.
pub fn sample_process_memory(pid: u32) -> ProcessMemorySample {
    #[cfg(target_os = "linux")]
    {
        sample_linux_proc(pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        ProcessMemorySample {
            pid,
            rss_bytes: None,
            peak_rss_bytes: None,
            cpu_time_ms: None,
        }
    }
}

#[cfg(target_os = "linux")]
fn sample_linux_proc(pid: u32) -> ProcessMemorySample {
    use std::fs;

    let mut rss_bytes = None;
    let mut peak_rss_bytes = None;
    if let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss_bytes = parse_proc_kb_to_bytes(rest);
            } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                peak_rss_bytes = parse_proc_kb_to_bytes(rest);
            }
        }
    }

    let cpu_time_ms = fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| parse_linux_stat_cpu_ms(&stat));

    ProcessMemorySample {
        pid,
        rss_bytes,
        peak_rss_bytes,
        cpu_time_ms,
    }
}

#[cfg(target_os = "linux")]
fn parse_proc_kb_to_bytes(value: &str) -> Option<u64> {
    let kb: u64 = value.split_whitespace().next()?.parse().ok()?;
    kb.checked_mul(1024)
}

#[cfg(target_os = "linux")]
fn parse_linux_stat_cpu_ms(stat: &str) -> Option<u64> {
    // Field 2 (comm) may contain spaces/parentheses, so anchor after the last ')'.
    let after_comm = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    // After field 2: index 0 is state (field 3), so utime (field 14) is index 11 and stime (field 15) is index 12.
    let utime_ticks: u64 = fields.get(11)?.parse().ok()?;
    let stime_ticks: u64 = fields.get(12)?.parse().ok()?;
    // Standard Linux USER_HZ is 100 ticks/sec => 10 ms per tick.
    utime_ticks.saturating_add(stime_ticks).checked_mul(10)
}
