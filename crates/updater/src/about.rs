//! Version text for Settings > About. Available in every build, including the Store build.

use semver::Version;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutInfo {
    pub version: Version,
    /// Unix seconds of the last completed update, if this install was ever updated.
    pub updated_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a valid semantic version: {0}")]
pub struct BadVersion(pub String);

/// `version` is the app version text (for example `1.2.3`). Build metadata is dropped.
pub fn about(version: &str, updated_unix: Option<u64>) -> Result<AboutInfo, BadVersion> {
    let mut v = Version::parse(version.trim()).map_err(|_| BadVersion(version.chars().take(40).collect()))?;
    v.build = semver::BuildMetadata::EMPTY;
    Ok(AboutInfo { version: v, updated_unix })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_drops_build_metadata() {
        let a = about("1.2.3+abc", Some(5)).unwrap();
        assert_eq!(a.version.to_string(), "1.2.3");
        assert_eq!(a.updated_unix, Some(5));
    }

    #[test]
    fn rejects_garbage_without_panic() {
        assert!(about("one.two", None).is_err());
        assert!(about("", None).is_err());
    }
}
