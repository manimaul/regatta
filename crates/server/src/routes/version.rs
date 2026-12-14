//! The REST build route: `GET version`.

use crate::respond::json;
use axum::response::Response;
use regatta_common::{BuildVersion, VersionInfo};

/// Answers `GET version` with the [`BuildVersion`] of the running server.
///
/// Public, and it reads nothing: a deploy asks a host which build it serves, before and after a rollout, without a
/// token and without touching the database.
pub async fn get_version() -> Response {
    json(&BuildVersion::from(VersionInfo::CURRENT))
}
