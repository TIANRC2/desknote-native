#[derive(Debug, PartialEq, Eq)]
struct Version {
    nums: Vec<u64>,
    pre: Option<String>,
}

fn parse_version(value: &str) -> Option<Version> {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    let (core, suffix) = match value.find(['-', '+']) {
        Some(index) => (&value[..index], &value[index..]),
        None => (value, ""),
    };
    if core.is_empty() {
        return None;
    }
    let nums = core
        .split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let pre = suffix
        .strip_prefix('-')
        .map(|pre| pre.split('+').next().unwrap_or(pre).to_string());
    Some(Version { nums, pre })
}

fn compare_core(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for index in 0..len {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    let (Some(remote), Some(current)) = (parse_version(remote), parse_version(current)) else {
        return false;
    };
    match compare_core(&remote.nums, &current.nums) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (&remote.pre, &current.pre) {
            (None, Some(_)) => true,
            (Some(_), None) | (None, None) => false,
            (Some(left), Some(right)) => left > right,
        },
    }
}

pub fn versions_equal(left: &str, right: &str) -> bool {
    let (Some(left), Some(right)) = (parse_version(left), parse_version(right)) else {
        return left == right;
    };
    compare_core(&left.nums, &right.nums) == std::cmp::Ordering::Equal && left.pre == right.pre
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_comparison_handles_numeric_segments() {
        assert!(is_newer("0.6.1", "0.6.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.99.99"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("0.6.0", "0.6.0"));
        assert!(!is_newer("0.5.9", "0.6.0"));
        assert!(!is_newer("0.6.0-rc.1", "0.6.0"));
        assert!(!is_newer("garbage", "0.6.0"));
    }
}
