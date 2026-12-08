//! Version name and version code management.

#[derive(Clone, Copy, Debug)]
pub enum Part {
    Major,
    Minor,
    Patch,
}

/// `1.2.0` → `1.3.0` for [`Part::Minor`]. Missing components count as zero and
/// anything after the numbers (a pre-release tag) is dropped.
pub fn bump(version: &str, part: Part) -> String {
    let core = version.trim().trim_start_matches('v');
    let core = core.split(['-', '+', ' ']).next().unwrap_or_default();
    let mut numbers: Vec<u64> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    numbers.resize(3, 0);
    let index = match part {
        Part::Major => 0,
        Part::Minor => 1,
        Part::Patch => 2,
    };
    numbers[index] = numbers[index].saturating_add(1);
    for n in &mut numbers[index + 1..] {
        *n = 0;
    }
    format!("{}.{}.{}", numbers[0], numbers[1], numbers[2])
}

/// A warning when `code` cannot update an earlier release.
pub fn code_warning(code: u64, highest_released: Option<u64>) -> Option<String> {
    if let Err(e) = crate::bubblewrap::validation::validate_version_code(code) {
        return Some(e.to_string());
    }
    match highest_released {
        Some(previous) if code <= previous => Some(format!(
            "Version code {code} is not higher than {previous}, which was already built. Android and Google Play will not accept it as an update."
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bumps_each_part() {
        assert_eq!(bump("1.2.3", Part::Major), "2.0.0");
        assert_eq!(bump("1.2.0", Part::Minor), "1.3.0");
        assert_eq!(bump("v1.2.3-beta", Part::Patch), "1.2.4");
        assert_eq!(bump("5", Part::Minor), "5.1.0");
        assert_eq!(bump("", Part::Patch), "0.0.1");
    }

    #[test]
    fn warns_about_unsuitable_codes() {
        assert!(code_warning(6, Some(5)).is_none());
        assert!(code_warning(5, Some(5)).is_some());
        assert!(code_warning(0, None).is_some());
        assert!(code_warning(3_000_000_000, None).is_some());
    }
}
