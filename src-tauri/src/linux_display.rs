//! Settings for an opt-in view-only display session (shared between Linux and Windows).

pub fn display_settings(enabled: Option<&str>, seconds: Option<&str>) -> (bool, u64) {
    if enabled != Some("1") { return (false, 30); }
    let rotation = seconds.and_then(|s| s.parse::<u64>().ok()).filter(|s| (5..=3600).contains(s)).unwrap_or(30);
    (true, rotation)
}

#[cfg(any(windows, test))]
pub fn start_view_from_env(value: Option<&str>) -> Option<String> {
    value
        .filter(|v| !v.is_empty() && v.len() < 16 && v.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_mode_is_explicit_and_rotation_is_bounded() {
        assert_eq!(display_settings(None, None), (false, 30));
        assert_eq!(display_settings(Some("1"), None), (true, 30));
        assert_eq!(display_settings(Some("true"), Some("3")), (false, 30));
        assert_eq!(display_settings(Some("1"), Some("5")), (true, 5));
        assert_eq!(display_settings(Some("1"), Some("3601")), (true, 30));
        assert_eq!(display_settings(Some("1"), Some("bad")), (true, 30));
        assert_eq!(start_view_from_env(Some("disk")), Some("disk".into()));
        assert_eq!(start_view_from_env(Some("")), None);
        assert_eq!(start_view_from_env(Some("bad/view")), None);
        assert_eq!(start_view_from_env(Some("toolongviewname123")), None);
    }
}
