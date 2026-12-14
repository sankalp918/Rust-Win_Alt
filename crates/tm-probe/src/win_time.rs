//! FILETIME to Unix-seconds conversion, kept platform-neutral so it is tested everywhere.

/// Convert a Windows FILETIME (100 ns ticks since 1601-01-01, split into its
/// two 32-bit halves) to whole seconds since the Unix epoch, exactly the way
/// `sysinfo` does, so values compare equal to [`tm_core::model::ProcessKey::start_time`].
pub fn filetime_to_unix_secs(high: u32, low: u32) -> u64 {
    const SECS_1601_TO_1970: u64 = 11_644_473_600;
    let ticks = ((high as u64) << 32) | low as u64;
    (ticks / 10_000_000).saturating_sub(SECS_1601_TO_1970)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_epoch_maps_to_zero_and_unix_epoch_is_offset() {
        assert_eq!(
            filetime_to_unix_secs(0, 0),
            0,
            "before 1970 saturates to zero"
        );
        // 1970-01-01 in 100 ns ticks since 1601-01-01.
        let unix_epoch_ticks: u64 = 11_644_473_600 * 10_000_000;
        let (hi, lo) = ((unix_epoch_ticks >> 32) as u32, unix_epoch_ticks as u32);
        assert_eq!(filetime_to_unix_secs(hi, lo), 0);
        let later = unix_epoch_ticks + 1_700_000_000 * 10_000_000 + 9_999_999;
        assert_eq!(
            filetime_to_unix_secs((later >> 32) as u32, later as u32),
            1_700_000_000,
            "sub-second ticks truncate like sysinfo"
        );
    }
}
