//! Grouped relationship proposals and owner decisions.

/// A settled proposal needs new independent evidence. An exclusion always wins.
pub fn suggest(excluded: bool, settled: bool, independent_new_support: bool) -> bool {
    !excluded && (!settled || independent_new_support)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_scope() {
        assert!(!suggest(true, false, false));
        assert!(!suggest(false, true, false));
        assert!(suggest(false, true, true));
    }
}
