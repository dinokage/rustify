//! 180-day refresh-token lifetime tracking.

use sp_core::AuthState;

/// Spotify refresh tokens expire this many days after the user authorized.
pub const REFRESH_TOKEN_LIFETIME_DAYS: u32 = 180;
/// Start warning when this many days (or fewer) remain.
pub const REFRESH_WARNING_DAYS: u32 = 14;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Where a refresh token is in its 180-day lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshExpiry {
    /// More than [`REFRESH_WARNING_DAYS`] days remain.
    Valid { days_remaining: u32 },
    /// Inside the warning window.
    ExpiringSoon { days_remaining: u32 },
    /// 180 days have passed since authorization.
    Expired,
}

impl RefreshExpiry {
    /// Classifies a token authorized at `authorized_at_ms` as of `now_ms`
    /// (both Unix epoch milliseconds). Remaining days are rounded up, so a
    /// token with a few hours left reports 1 day. A clock that reads earlier
    /// than the authorization time counts as the full lifetime.
    pub fn from_authorized_at(authorized_at_ms: u64, now_ms: u64) -> Self {
        let lifetime_ms = u64::from(REFRESH_TOKEN_LIFETIME_DAYS) * DAY_MS;
        let elapsed_ms = now_ms.saturating_sub(authorized_at_ms);
        let remaining_ms = lifetime_ms.saturating_sub(elapsed_ms);
        if remaining_ms == 0 {
            return Self::Expired;
        }
        let days_remaining = u32::try_from(remaining_ms.div_ceil(DAY_MS)).unwrap_or(u32::MAX);
        if days_remaining <= REFRESH_WARNING_DAYS {
            Self::ExpiringSoon { days_remaining }
        } else {
            Self::Valid { days_remaining }
        }
    }

    /// Days left (0 once expired).
    pub fn days_remaining(&self) -> u32 {
        match *self {
            Self::Valid { days_remaining } | Self::ExpiringSoon { days_remaining } => {
                days_remaining
            }
            Self::Expired => 0,
        }
    }

    /// Human-readable warning inside the warning window or after expiry.
    pub fn warning(&self) -> Option<String> {
        match *self {
            Self::Valid { .. } => None,
            Self::ExpiringSoon { days_remaining } => Some(format!(
                "Spotify login expires in {days_remaining} day{}; log in again to renew it",
                if days_remaining == 1 { "" } else { "s" }
            )),
            Self::Expired => Some("Spotify login has expired; log in again".to_string()),
        }
    }

    /// Maps to the frontend-facing state: the day count is only surfaced
    /// inside the warning window.
    pub fn to_auth_state(&self) -> AuthState {
        match *self {
            Self::Valid { .. } => AuthState::LoggedIn {
                refresh_expires_in_days: None,
            },
            Self::ExpiringSoon { days_remaining } => AuthState::LoggedIn {
                refresh_expires_in_days: Some(days_remaining),
            },
            Self::Expired => AuthState::NeedsReauth,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    #[test]
    fn fresh_token_has_full_lifetime() {
        let e = RefreshExpiry::from_authorized_at(T0, T0);
        assert_eq!(
            e,
            RefreshExpiry::Valid {
                days_remaining: 180
            }
        );
        assert_eq!(e.warning(), None);
        assert_eq!(
            e.to_auth_state(),
            AuthState::LoggedIn {
                refresh_expires_in_days: None
            }
        );
    }

    #[test]
    fn warning_window_boundaries() {
        // 14 days + 1 ms left: rounds up to 15, no warning yet.
        let e = RefreshExpiry::from_authorized_at(T0, T0 + 166 * DAY_MS - 1);
        assert_eq!(e, RefreshExpiry::Valid { days_remaining: 15 });
        // Exactly 14 days left: warning starts.
        let e = RefreshExpiry::from_authorized_at(T0, T0 + 166 * DAY_MS);
        assert_eq!(e, RefreshExpiry::ExpiringSoon { days_remaining: 14 });
        assert_eq!(
            e.to_auth_state(),
            AuthState::LoggedIn {
                refresh_expires_in_days: Some(14)
            }
        );
        assert!(e.warning().unwrap().contains("14 days"));
        // A few hours left: 1 day, singular.
        let e = RefreshExpiry::from_authorized_at(T0, T0 + 180 * DAY_MS - 3_600_000);
        assert_eq!(e, RefreshExpiry::ExpiringSoon { days_remaining: 1 });
        assert!(e.warning().unwrap().contains("1 day;"));
    }

    #[test]
    fn expiry() {
        for now in [T0 + 180 * DAY_MS, T0 + 400 * DAY_MS, u64::MAX] {
            let e = RefreshExpiry::from_authorized_at(T0, now);
            assert_eq!(e, RefreshExpiry::Expired);
            assert_eq!(e.days_remaining(), 0);
            assert_eq!(e.to_auth_state(), AuthState::NeedsReauth);
            assert!(e.warning().is_some());
        }
    }

    #[test]
    fn clock_skew_does_not_underflow() {
        let e = RefreshExpiry::from_authorized_at(T0, T0 - 5 * DAY_MS);
        assert_eq!(e.days_remaining(), 180);
    }
}
