//! Low-overhead runtime metrics for a deployed server.
//!
//! These are observations, not a control surface: the sampler runs only when
//! `LITESPEAK_METRICS` points at a file, reads process data at most once per
//! interval, and appends one JSON line. No network listener is opened.
//!
//! Linux is the deployment target for the full process sample (RSS, file
//! descriptors, threads). Other platforms report the world/state numbers and
//! leave the process fields `null`; the release binaries still build there.

use std::path::Path;

/// One process sample. `None` means the platform has no cheap source for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessSample {
    pub rss_kb: Option<u64>,
    pub fd: Option<u64>,
    pub threads: Option<u64>,
}

/// Reads the process RSS, descriptor count and thread count where the platform
/// exposes them cheaply. Linux uses `/proc/self`; elsewhere this returns empty
/// values so the sampler stays dependency-free.
pub fn process_sample() -> ProcessSample {
    #[cfg(target_os = "linux")]
    {
        let mut sample = ProcessSample::default();
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(value) = line.strip_prefix("VmRSS:") {
                    sample.rss_kb = value.split_whitespace().next().and_then(|v| v.parse().ok());
                } else if let Some(value) = line.strip_prefix("Threads:") {
                    sample.threads = value.split_whitespace().next().and_then(|v| v.parse().ok());
                }
            }
        }
        sample.fd = std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|entries| entries.count() as u64);
        sample
    }
    #[cfg(not(target_os = "linux"))]
    {
        ProcessSample::default()
    }
}

/// Size of an existing file, or `None` when it is absent/unreadable.
pub fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_has_no_size() {
        assert_eq!(file_size(Path::new("/this/does/not/exist")), None);
    }

    #[test]
    fn a_process_sample_is_consistent() {
        let sample = process_sample();
        // At least the fields not available on this platform stay None rather
        // than becoming a fake zero.
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(sample, ProcessSample::default());
        }
        #[cfg(target_os = "linux")]
        {
            assert!(sample.rss_kb.is_some_and(|value| value > 0));
            assert!(sample.fd.is_some_and(|value| value > 0));
        }
    }
}
