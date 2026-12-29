//! Session invariants shared by all control clients.

const MAX_NAME: usize = 63;

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

pub fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len()) && name.chars().all(name_char)
}

pub fn default_name(root: &std::path::Path) -> String {
    root.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project")
        .chars()
        .take(MAX_NAME)
        .map(|c| if name_char(c) { c } else { '-' })
        .collect()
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
        for (dir, name) in [
            ("/src/branch_1-test", "branch_1-test"),
            ("/src/repo.v2", "repo-v2"),
            ("/src/hello wörld", "hello-w-rld"),
            ("/", "project"),
        ] {
            assert_eq!(default_name(dir.as_ref()), name);
        }
        let long = default_name("é".repeat(80).as_ref());
        assert!(long.len() == 63 && valid_name(&long));
        assert_eq!(deadline(100, 1), Some(1100));
        assert_eq!(deadline(0, 86400), Some(86400000));
        assert_eq!(deadline(0, 0), None);
        assert_eq!(deadline(0, 86401), None);
    }
}
