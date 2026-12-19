//! One verdict per result row, computed from the engine's flag names (`bench.rs` `FLAG_*`) and a few extra facts.
//! Pure: no I/O, no dependencies. flags were saved but never shown; the UI and exports use this.
#![allow(dead_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Valid,
    ValidWithNotes,
    NoiseBound,
    TooFewIos,
    NotSteady,
    HostLimited,
    EngineFallback,
    Throttled,
    Contaminated,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Valid => "valid",
            Verdict::ValidWithNotes => "valid-with-notes",
            Verdict::NoiseBound => "noise-bound",
            Verdict::TooFewIos => "too-few-ios",
            Verdict::NotSteady => "not-steady",
            Verdict::HostLimited => "host-limited",
            Verdict::EngineFallback => "engine-fallback",
            Verdict::Throttled => "throttled",
            Verdict::Contaminated => "contaminated",
        }
    }
    /// A contaminated or throttled row is never ranked or used as "best".
    pub fn rankable(self) -> bool {
        !matches!(self, Verdict::Contaminated | Verdict::Throttled)
    }
}

/// Facts beyond the flag list that change the verdict.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extra {
    /// `TestResult::steady`: Some(false) = a steady test that did not settle.
    pub steady: Option<bool>,
    /// A comparison difference inside the measured A/A noise floor.
    pub inside_noise: bool,
}

const CONTAMINATED: [&str; 4] = ["cached_open_suspected", "quiet_gate_failed", "reads_may_be_synthetic", "passthrough_not_overlapped"];
const THROTTLED: [&str; 2] = ["throttled", "link_downtrained"];
const HOST: [&str; 3] = ["host_limited", "worker_host_limited", "worker_cpu_over_90"];

fn has(flags: &[String], set: &[&str]) -> bool {
    flags.iter().any(|f| set.contains(&f.as_str()))
}

/// The one verdict function. Precedence (worst first): contaminated, throttled, engine-fallback, host-limited, not-steady,
/// too-few-ios, noise-bound, valid-with-notes, valid. Unknown flags count as notes, never as clean.
pub fn verdict(flags: &[String], extra: Extra) -> Verdict {
    if has(flags, &CONTAMINATED) {
        Verdict::Contaminated
    } else if has(flags, &THROTTLED) {
        Verdict::Throttled
    } else if flags.iter().any(|f| f == "engine_fallback" || f == "ds_cpu_fallback") {
        Verdict::EngineFallback
    } else if has(flags, &HOST) {
        Verdict::HostLimited
    } else if extra.steady == Some(false) {
        Verdict::NotSteady
    } else if flags.iter().any(|f| f == "too_few_ios") {
        Verdict::TooFewIos
    } else if extra.inside_noise {
        Verdict::NoiseBound
    } else if !flags.is_empty() {
        Verdict::ValidWithNotes
    } else {
        Verdict::Valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn f(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn flag_to_verdict_table() {
        let none = Extra::default();
        let cases: [(&[&str], Extra, Verdict); 14] = [
            (&["engine_fallback"], none, Verdict::EngineFallback),
            (&[], none, Verdict::Valid),
            (&["passes_over_5pct_apart"], none, Verdict::ValidWithNotes),
            (&["some_new_flag"], none, Verdict::ValidWithNotes),
            (&["too_few_ios"], none, Verdict::TooFewIos),
            (&["host_limited"], none, Verdict::HostLimited),
            (&["worker_cpu_over_90"], none, Verdict::HostLimited),
            (&["cached_open_suspected"], none, Verdict::Contaminated),
            (&["passthrough_not_overlapped"], none, Verdict::Contaminated),
            (&["throttled"], none, Verdict::Throttled),
            (&[], Extra { steady: Some(false), inside_noise: false }, Verdict::NotSteady),
            (&[], Extra { steady: Some(true), inside_noise: false }, Verdict::Valid),
            (&[], Extra { steady: None, inside_noise: true }, Verdict::NoiseBound),
            (&["too_few_ios", "host_limited", "cached_open_suspected"], none, Verdict::Contaminated),
        ];
        for (flags, extra, want) in cases {
            assert_eq!(verdict(&f(flags), extra), want, "{flags:?}");
        }
    }
    #[test]
    fn precedence_and_ranking() {
        assert_eq!(verdict(&f(&["host_limited", "too_few_ios"]), Extra::default()), Verdict::HostLimited);
        assert_eq!(verdict(&f(&["too_few_ios"]), Extra { steady: Some(false), inside_noise: true }), Verdict::NotSteady);
        assert!(Verdict::Valid.rankable() && Verdict::HostLimited.rankable());
        assert!(!Verdict::Contaminated.rankable() && !Verdict::Throttled.rankable());
        assert_eq!(Verdict::ValidWithNotes.name(), "valid-with-notes");
    }
}
