//! Session invariants shared by all control clients.

pub fn valid_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub fn deadline(now: i64, ttl: u64) -> Option<i64> {
    if !(1..=86400).contains(&ttl) {
        return None;
    }
    now.checked_add(ttl as i64 * 1000)
}

/// M3 accepts only local endpoints with a concrete listening port.
pub fn valid_endpoint(address: std::net::SocketAddr) -> bool {
    address.ip().is_loopback() && address.port() != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_boundaries() {
        assert!(valid_name("branch_1-test"));
        for name in ["", "../other", "a b", &"x".repeat(64)] {
            assert!(!valid_name(name));
        }
        assert_eq!(deadline(100, 1), Some(1100));
        assert_eq!(deadline(0, 86400), Some(86400000));
        assert_eq!(deadline(0, 0), None);
        assert_eq!(deadline(0, 86401), None);
    }
}
