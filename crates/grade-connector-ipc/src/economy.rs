//! Decisions are applied between validated units, never during an editor command.
use crate::MIB;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Boundary {
    Continue,
    Trim,
    Recycle,
    Pause,
}

#[derive(Debug, Default)]
pub struct Economy {
    initial: Option<u64>,
    since_trim: usize,
    trimmed: bool,
    last_trim: Option<u64>,
}

impl Economy {
    pub fn after_confirmation(
        &mut self,
        rss: Option<u64>,
        available_pct: Option<f64>,
        alert: bool,
    ) -> Boundary {
        self.initial = self.initial.or(rss);
        self.since_trim += 1;
        if Self::critical(available_pct) {
            return Boundary::Pause;
        }
        // D08 calibration values for the experimental low-memory profile.
        let attention = available_pct.is_some_and(|p| p <= 25.);
        let window = Self::window(available_pct);
        let budget = if attention { 4 * MIB } else { 8 * MIB };
        let growth = |base: Option<u64>| rss.zip(base).map_or(0, |(now, b)| now.saturating_sub(b));
        // The second raster can allocate another full-size buffer. A high
        // plateau alone is no reason to restart a freshly initialized worker.
        let growing = growth(self.last_trim.or(self.initial)) >= budget;
        if self.trimmed && growing && (alert || growth(self.initial) >= 2 * budget) {
            return Boundary::Recycle;
        }
        if (alert && !self.trimmed) || self.since_trim >= window || growing {
            self.last_trim = rss;
            self.trimmed = true;
            self.since_trim = 0;
            return Boundary::Trim;
        }
        Boundary::Continue
    }

    pub fn window(pct: Option<f64>) -> usize {
        if pct.is_some_and(|p| p <= 25.) {
            40
        } else {
            80
        }
    }

    pub fn critical(available_pct: Option<f64>) -> bool {
        available_pct.is_some_and(|p| p < 15.)
    }

    pub fn available_pct() -> Option<f64> {
        #[cfg(target_os = "linux")]
        {
            let info = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kb = |key: &str| {
                info.lines()
                    .find_map(|line| line.strip_prefix(key))?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            };
            let total = kb("MemTotal:")?;
            let available = kb("MemAvailable:")?;
            (total > 0 && available <= total).then(|| 100. * available as f64 / total as f64)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_raster_warmup_does_not_trigger_a_restart_loop() {
        let mut p = Economy::default();
        for mb in [79, 118, 119, 119, 120, 120] {
            assert_ne!(
                p.after_confirmation(Some(mb * MIB), Some(60.), false),
                Boundary::Recycle
            );
        }
    }

    #[test]
    fn economy_pauses_at_critical_pressure_before_recycling() {
        let mut p = Economy::default();
        assert_eq!(
            p.after_confirmation(Some(32 * MIB), Some(14.9), true),
            Boundary::Pause
        );
    }
    #[test]
    fn economy_reclaims_before_recycling_only_if_growth_continues() {
        let mut p = Economy::default();
        assert_eq!(
            p.after_confirmation(Some(32 * MIB), None, false),
            Boundary::Continue
        );
        assert_eq!(
            p.after_confirmation(Some(41 * MIB), None, false),
            Boundary::Trim
        );
        assert_eq!(
            p.after_confirmation(Some(41 * MIB), None, false),
            Boundary::Continue
        );
        assert_eq!(
            p.after_confirmation(Some(50 * MIB), None, false),
            Boundary::Recycle
        );
    }
    #[test]
    fn economy_shortens_intervals_under_pressure_and_handles_missing_samples() {
        for (available, count) in [(Some(25.), 40), (Some(15.), 40), (None, 80)] {
            let mut p = Economy::default();
            for _ in 1..count {
                assert_eq!(
                    p.after_confirmation(None, available, false),
                    Boundary::Continue
                );
            }
            assert_eq!(p.after_confirmation(None, available, false), Boundary::Trim);
        }
    }
}
