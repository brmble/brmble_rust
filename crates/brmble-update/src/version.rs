//! `0.1.0`, or `0.1.0-test.15` for a test version. Other forms are none of our releases.

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    /// Major, minor and patch.
    numbers: [u32; 3],
    test: Option<u32>,
}

impl Version {
    /// Reads `v0.1.0-test.15`.
    pub fn from_tag(tag: &str) -> Option<Self> {
        Self::read(tag.strip_prefix('v')?)
    }

    /// Reads `0.1.0-test.15`.
    pub fn read(text: &str) -> Option<Self> {
        let (numbers, test) = match text.split_once("-test.") {
            Some((numbers, test)) => (numbers, Some(test.parse().ok()?)),
            None => (text, None),
        };
        let mut parts = numbers.split('.');
        let mut number = || parts.next()?.parse().ok();
        let version = Self {
            numbers: [number()?, number()?, number()?],
            test,
        };
        // So that there is one way to write a version: no `+1`, no `01`, and nothing behind it.
        (version.to_string() == text).then_some(version)
    }

    pub fn is_test(self) -> bool {
        self.test.is_some()
    }

    pub fn tag(self) -> String {
        format!("v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(f, "{major}.{minor}.{patch}")?;
        match self.test {
            Some(test) => write!(f, "-test.{test}"),
            None => Ok(()),
        }
    }
}

impl Ord for Version {
    /// The tests of a version come before that version.
    fn cmp(&self, other: &Self) -> Ordering {
        let order = |version: &Self| (version.numbers, version.test.is_none(), version.test);
        order(self).cmp(&order(other))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_higher_number_is_a_higher_version() {
        let order = [
            "0.0.9",
            "0.1.0-test.9",
            "0.1.0-test.15",
            "0.1.0-test.100",
            "0.1.0",
            "0.1.1-test.1",
            "0.1.9",
            "0.1.10",
            "0.2.0-test.1",
            "0.2.0",
            "0.10.0",
            "1.0.0-test.2",
            "1.0.0",
            "4294967295.0.0",
        ];
        let versions = order.map(|text| Version::read(text).expect(text));
        for (n, low) in versions.iter().enumerate() {
            assert_eq!(low.cmp(low), Ordering::Equal);
            for high in &versions[n + 1..] {
                assert!(low < high && high > low, "{low} and {high}");
            }
        }
    }

    #[test]
    fn a_version_is_written_as_it_was_read() {
        for text in ["0.1.0", "0.1.0-test.0", "10.20.30-test.40"] {
            let version = Version::read(text).unwrap();
            assert_eq!(version.to_string(), text);
            assert_eq!(version.tag(), format!("v{text}"));
            assert_eq!(Version::from_tag(&version.tag()), Some(version));
            assert_eq!(version.is_test(), text.contains("test"));
        }
    }

    #[test]
    fn other_forms_are_no_version_of_ours() {
        for text in [
            "",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.3.",
            ".1.2.3",
            "1..3",
            "01.2.3",
            "1.2.03",
            "+1.2.3",
            "-1.2.3",
            "1.2.3 ",
            " 1.2.3",
            "1.2.3\n",
            "1.2.3-pr.5",
            "1.2.3-rc.1",
            "1.2.3-test",
            "1.2.3-test.",
            "1.2.3-test.01",
            "1.2.3-test.+1",
            "1.2.3-test.1.2",
            "1.2.3-test.1-test.2",
            "1.2.3-Test.1",
            "1.2.3+4",
            "1.2.3-test.1+4",
            "4294967296.0.0",
            "1.2.3-test.4294967296",
            "vv1.2.3",
            "\u{661}.2.3",
        ] {
            assert_eq!(Version::read(text), None, "{text:?}");
            assert_eq!(Version::from_tag(&format!("v{text}")), None, "{text:?}");
        }
        assert_eq!(Version::from_tag("1.2.3"), None);
        assert_eq!(Version::from_tag("V1.2.3"), None);
        assert_eq!(Version::read("v1.2.3"), None);
    }
}
