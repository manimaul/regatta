//! The container image of the regatta server, and the tag that names one build of it.

use anyhow::{bail, Result};
use std::fmt;

/// The registry repository every regatta image is pushed to.
pub const REPOSITORY: &str = "ghcr.io/manimaul/regatta";

/// The only platform the image is built for.
pub const PLATFORM: &str = "linux/amd64";

/// One build of the regatta image: [`REPOSITORY`] under a tag that names the commit it was built from.
///
/// The tag is `<UTC date>-<short git hash>`, for example `2026-12-10-83cc7b2`, and a build from a working tree
/// with uncommitted changes adds `-dirty-<UTC timestamp>`. A tag is pushed once and never moved, so the image
/// staging ran is, bit for bit, the image production is given. `latest` is not a build: it names whatever was
/// pushed last, and a pod that restarts would silently pick up a different image.
///
/// The hash in the tag is the `gitHash` the running server reports at `/v1/api/version`, which is how a deploy
/// checks that a host serves the image it released.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    date: String,
    git_hash: String,
    dirty: Option<String>,
}

impl Image {
    /// Names the build of commit `git_hash` made on `date` (`YYYY-MM-DD`, UTC).
    ///
    /// `dirty` is the UTC timestamp (`YYYYMMDDTHHMMSSZ`) of a build from a working tree with uncommitted
    /// changes, which makes the tag of every such build its own.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a part does not have the shape a tag is parsed back from; the git hash is `unknown` when
    /// the build ran outside a checkout.
    pub fn new(date: &str, git_hash: &str, dirty: Option<&str>) -> Result<Image> {
        let tag = match dirty {
            Some(stamp) => format!("{date}-{git_hash}-dirty-{stamp}"),
            None => format!("{date}-{git_hash}"),
        };
        Image::from_tag(&tag)
    }

    /// Parses a tag of [`REPOSITORY`], such as `2026-12-10-83cc7b2`.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the tag does not name a build: `latest`, a version number, or anything else that is not
    /// `<date>-<hash>` with an optional `-dirty-<timestamp>`.
    pub fn from_tag(tag: &str) -> Result<Image> {
        let no_build = || {
            format!(
                "the image tag {tag:?} names no build: expected <YYYY-MM-DD>-<git hash>, optionally followed by \
                 -dirty-<YYYYMMDDTHHMMSSZ>. A tag such as `latest` can move, so it is never deployed."
            )
        };
        let (clean, dirty) = match tag.split_once("-dirty-") {
            Some((clean, stamp)) => (clean, Some(stamp)),
            None => (tag, None),
        };
        // `YYYY-MM-DD` is ten characters, then a dash, then the hash
        let Some((date, hash)) = clean
            .char_indices()
            .nth(10)
            .filter(|(_, c)| *c == '-')
            .map(|(at, _)| (&clean[..at], &clean[at + 1..]))
        else {
            bail!(no_build());
        };
        let date_ok = date.len() == 10
            && date.char_indices().all(|(i, c)| match i {
                4 | 7 => c == '-',
                _ => c.is_ascii_digit(),
            });
        let hash_ok = (7..=40).contains(&hash.len())
            && hash
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
        let dirty_ok = dirty.is_none_or(|stamp| {
            stamp.len() == 16
                && stamp.char_indices().all(|(i, c)| match i {
                    8 => c == 'T',
                    15 => c == 'Z',
                    _ => c.is_ascii_digit(),
                })
        });
        if !(date_ok && hash_ok && dirty_ok) {
            bail!(no_build());
        }
        Ok(Image {
            date: date.to_string(),
            git_hash: hash.to_string(),
            dirty: dirty.map(str::to_string),
        })
    }

    /// Parses a full image reference, such as the one a Deployment runs: `ghcr.io/manimaul/regatta:<tag>`.
    ///
    /// # Errors
    ///
    /// - Returns `Err` if the reference is not an image of [`REPOSITORY`].
    /// - Returns `Err` if its tag names no build (see [`Image::from_tag`]), `latest` and a missing tag included.
    pub fn parse(reference: &str) -> Result<Image> {
        let Some(tag) = reference
            .strip_prefix(REPOSITORY)
            .and_then(|rest| rest.strip_prefix(':'))
        else {
            bail!("{reference:?} is not an image of {REPOSITORY} with a tag");
        };
        Image::from_tag(tag)
    }

    /// Returns the short git hash of the commit the image was built from, which its server reports as `gitHash`.
    pub fn git_hash(&self) -> &str {
        &self.git_hash
    }

    /// Reports whether the image was built from a working tree with uncommitted changes.
    ///
    /// Such an image can run on staging and is never promoted: no commit describes what is in it.
    pub fn is_dirty(&self) -> bool {
        self.dirty.is_some()
    }

    /// Returns the tag alone, without the repository.
    pub fn tag(&self) -> String {
        match &self.dirty {
            Some(stamp) => format!("{}-{}-dirty-{stamp}", self.date, self.git_hash),
            None => format!("{}-{}", self.date, self.git_hash),
        }
    }

    /// Returns the full reference, `ghcr.io/manimaul/regatta:<tag>`.
    pub fn reference(&self) -> String {
        format!("{REPOSITORY}:{}", self.tag())
    }
}

impl fmt::Display for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reference())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_the_date_and_the_hash() {
        let image = Image::new("2026-12-10", "83cc7b2", None).unwrap();
        assert_eq!(image.tag(), "2026-12-10-83cc7b2");
        assert_eq!(
            image.reference(),
            "ghcr.io/manimaul/regatta:2026-12-10-83cc7b2"
        );
        assert_eq!(image.git_hash(), "83cc7b2");
        assert!(!image.is_dirty());
        assert_eq!(Image::parse(&image.reference()).unwrap(), image);
        assert_eq!(image.to_string(), image.reference());
    }

    #[test]
    fn a_dirty_build_carries_its_own_timestamp() {
        let image = Image::new("2026-12-10", "83cc7b2", Some("20261210T181502Z")).unwrap();
        assert_eq!(image.tag(), "2026-12-10-83cc7b2-dirty-20261210T181502Z");
        assert!(image.is_dirty());
        assert_eq!(image.git_hash(), "83cc7b2");
        assert_eq!(Image::from_tag(&image.tag()).unwrap(), image);
    }

    #[test]
    fn a_long_hash_is_a_hash() {
        let hash = "83cc7b2e9a4f1c0d5b6a7e8f9a0b1c2d3e4f5a6b";
        assert_eq!(
            Image::new("2026-12-10", hash, None).unwrap().git_hash(),
            hash
        );
    }

    #[test]
    fn tags_that_name_no_build_are_refused() {
        for tag in [
            "latest",
            "",
            "1.0",
            "1.0.0-83cc7b2",
            "2026-12-10",
            "2026-12-10-",
            "2026-12-10-unknown",
            "2026-12-10-83CC7B2",
            "2026-12-10-83cc7",
            "20261210-83cc7b2",
            "2026-12-10-83cc7b2-dirty",
            "2026-12-10-83cc7b2-dirty-",
            "2026-12-10-83cc7b2-dirty-2026",
            "2026-12-10-83cc7b2-wip",
        ] {
            let error = Image::from_tag(tag).unwrap_err().to_string();
            assert!(error.contains("names no build"), "{tag}: {error}");
        }
    }

    #[test]
    fn a_build_without_git_cannot_be_tagged() {
        assert!(Image::new("2026-12-10", "unknown", None).is_err());
    }

    #[test]
    fn a_reference_must_be_this_repository_with_a_tag() {
        for reference in [
            "ghcr.io/manimaul/regatta",
            "ghcr.io/manimaul/regatta:latest",
            "ghcr.io/manimaul/njord:2026-12-10-83cc7b2",
            "ghcr.io/manimaul/regatta-staging:2026-12-10-83cc7b2",
            "docker.io/library/postgres:16",
        ] {
            assert!(Image::parse(reference).is_err(), "{reference}");
        }
    }
}
