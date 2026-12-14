//! The git and build metadata of this build, captured at compile time by `crates/common/build.rs`.

use serde::{Deserialize, Serialize};

/// Git hash, branch, dirty flag and build date of this build.
///
/// Values are `unknown` (and `dirty` false) when the build ran without git or outside a checkout, unless the
/// `REGATTA_GIT_*` build arguments supplied them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionInfo {
    /// `git rev-parse --verify --short HEAD`.
    pub git_hash: &'static str,
    /// `git symbolic-ref --short -q HEAD`.
    pub branch: &'static str,
    /// `git diff-index --quiet HEAD --` failed: the working tree had uncommitted changes.
    pub dirty: bool,
    /// UTC, ISO-8601 (`2026-10-26T12:00:00Z`).
    pub build_date: &'static str,
    /// `CARGO_PKG_VERSION`.
    pub version: &'static str,
}

impl VersionInfo {
    /// The values of the running binary.
    pub const CURRENT: VersionInfo = VersionInfo {
        git_hash: env!("REGATTA_GIT_HASH"),
        branch: env!("REGATTA_GIT_BRANCH"),
        dirty: matches!(env!("REGATTA_GIT_DIRTY").as_bytes(), b"true"),
        build_date: env!("REGATTA_BUILD_DATE"),
        version: env!("CARGO_PKG_VERSION"),
    };
}

/// The body of `GET /v1/api/version`: the build a host is serving.
///
/// `cargo xtask` reads it after a deploy to wait until the public host serves the image it released, and before a
/// promote to check that staging serves the image about to go to production. The footer of every page shows the
/// same build to a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildVersion {
    /// The workspace's package version.
    pub version: String,
    /// The short git hash of the commit the image was built from, the hash in the image's tag; `unknown` for a
    /// build made without git.
    pub git_hash: String,
    /// The branch that commit was on; `unknown` for a detached head.
    pub git_branch: String,
    /// Whether the working tree had uncommitted changes when the image was built.
    pub dirty: bool,
    /// When the build ran: UTC, ISO-8601 (`2026-10-26T12:00:00Z`).
    pub build_date: String,
}

impl From<VersionInfo> for BuildVersion {
    fn from(info: VersionInfo) -> BuildVersion {
        BuildVersion {
            version: info.version.to_string(),
            git_hash: info.git_hash.to_string(),
            git_branch: info.branch.to_string(),
            dirty: info.dirty,
            build_date: info.build_date.to_string(),
        }
    }
}

pub const GIT_HASH: &str = VersionInfo::CURRENT.git_hash;
pub const GIT_BRANCH: &str = VersionInfo::CURRENT.branch;
pub const DIRTY: bool = VersionInfo::CURRENT.dirty;
pub const BUILD_DATE: &str = VersionInfo::CURRENT.build_date;
pub const VERSION: &str = VersionInfo::CURRENT.version;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_captured() {
        assert!(!GIT_HASH.is_empty());
        assert!(!GIT_BRANCH.is_empty());
        assert!(BUILD_DATE == "unknown" || BUILD_DATE.ends_with('Z'));
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn build_version_is_camel_case_in_the_documented_order() {
        let body = BuildVersion {
            version: "1.0.0".into(),
            git_hash: "83cc7b2".into(),
            git_branch: "main".into(),
            dirty: false,
            build_date: "2026-12-10T00:00:00Z".into(),
        };
        let json = serde_json::to_string(&body).unwrap();
        assert_eq!(
            json,
            r#"{"version":"1.0.0","gitHash":"83cc7b2","gitBranch":"main","dirty":false,"buildDate":"2026-12-10T00:00:00Z"}"#
        );
        assert_eq!(serde_json::from_str::<BuildVersion>(&json).unwrap(), body);
        assert_eq!(BuildVersion::from(VersionInfo::CURRENT).git_hash, GIT_HASH);
    }
}
