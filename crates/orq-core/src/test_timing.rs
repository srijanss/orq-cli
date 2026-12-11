//! The seam a test uses to shorten one of orq's built-in waits, so that it does not sit out the real
//! one. A variable can only make a wait shorter, so setting it never lets anything run longer than orq
//! allows by itself.

use std::time::Duration;

/// `default`, or the shorter wait the variable `name` gives in milliseconds.
pub fn shortened(name: &str, default: Duration) -> Duration {
    shorter_of(default, std::env::var(name).ok().as_deref())
}

fn shorter_of(default: Duration, millis: Option<&str>) -> Duration {
    millis
        .and_then(|millis| millis.parse().ok())
        // Zero is no limit at all to some of what these waits are given to, curl's `--max-time` among them.
        .filter(|millis| *millis > 0)
        .map_or(default, |millis| default.min(Duration::from_millis(millis)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_only_ever_made_shorter() {
        let default = Duration::from_secs(10);

        assert_eq!(shorter_of(default, None), default);
        assert_eq!(shorter_of(default, Some("250")), Duration::from_millis(250));
        assert_eq!(shorter_of(default, Some("60000")), default);
        assert_eq!(shorter_of(default, Some("soon")), default);
        assert_eq!(shorter_of(default, Some("-1")), default);
    }

    #[test]
    fn a_zero_is_not_a_wait() {
        let default = Duration::from_secs(10);

        assert_eq!(shorter_of(default, Some("0")), default);
    }
}
