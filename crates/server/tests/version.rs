//! Tests of `GET /v1/api/version` and of the staging `X-Robots-Tag` header, on a router with no database behind it.
//!
//! Neither reads the database, so the pool is lazy and never connects, and the tests need no container.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use regatta_common::{api_paths, versioned_api, BuildVersion, Environment, VersionInfo};
use regatta_server::{build_router, App, AppState, X_ROBOTS_TAG};
use regatta_service::Db;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

/// A router whose pool points at nothing and is never used.
fn app(environment: Environment) -> App {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .expect("a lazy pool");
    build_router(AppState::new(Db::new(pool), None).with_environment(environment))
}

async fn version(app: &App, path: &str) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_string())
    };
    let (status, content_type, robots) = (
        response.status(),
        header("content-type"),
        header(X_ROBOTS_TAG.as_str()),
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, content_type, robots, body.to_vec())
}

#[tokio::test]
async fn version_reports_the_running_build_without_a_token() {
    let app = app(Environment::Production);
    let (status, content_type, robots, body) = version(&app, "/v1/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("application/json"));
    assert_eq!(robots, None, "production sets no X-Robots-Tag");
    let build: BuildVersion = serde_json::from_slice(&body).unwrap();
    assert_eq!(build, BuildVersion::from(VersionInfo::CURRENT));
    assert_eq!(build.git_hash, VersionInfo::CURRENT.git_hash);
    assert_eq!(
        String::from_utf8(body).unwrap().find("\"version\""),
        Some(1),
        "`version` is the first key"
    );
}

#[tokio::test]
async fn version_answers_at_the_path_the_clients_build() {
    // `versioned_api` yields `/v1/api//version`; the router collapses the double slash.
    let app = app(Environment::Production);
    let (status, _, _, body) = version(&app, &versioned_api(api_paths::VERSION, &[])).await;
    assert_eq!(status, StatusCode::OK);
    assert!(serde_json::from_slice::<BuildVersion>(&body).is_ok());
}

#[tokio::test]
async fn staging_answers_noindex_on_the_api_too() {
    let app = app(Environment::Staging);
    let (status, _, robots, _) = version(&app, "/v1/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(robots.as_deref(), Some("noindex"));
}
