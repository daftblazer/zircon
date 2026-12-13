//! Dotted version numbers (`3.0.20261021.266025`).

/// True for dotted numbers like `3.0.20261021.266025`.
pub fn is_dotted(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|p| !p.is_empty() && p.len() <= 18 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Compares dotted numbers numerically, part by part (`3.0.9` < `3.0.10`; missing parts are 0).
pub fn dotted_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| {
        s.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let (a, b) = (parse(a), parse(b));
    for i in 0..a.len().max(b.len()) {
        match a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted() {
        use std::cmp::Ordering::*;
        assert_eq!(dotted_cmp("3.0.20261021.266025", "3.0.20261021"), Greater);
        assert_eq!(dotted_cmp("3.0.9", "3.0.10"), Less);
        assert_eq!(dotted_cmp("3.0", "3.0.0"), Equal);
        assert!(is_dotted("3.0.20261021.266025"));
        assert!(!is_dotted("3.0.x") && !is_dotted("") && !is_dotted("3..0"));
    }
}
