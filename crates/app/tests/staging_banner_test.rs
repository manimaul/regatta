//! SSR markup tests of the staging banner: on a staging server's pages, and never on production's.
#![cfg(all(not(target_arch = "wasm32"), feature = "ssr"))]

mod common;

use common::*;
use leptos::prelude::*;
use regatta_app::components::{StagingBanner, STAGING_BANNER_TEXT};
use regatta_common::Environment;

#[test]
fn staging_renders_the_banner() {
    let html = render(|| {
        provide_context(Environment::Staging);
        view! { <StagingBanner/> }
    });
    let banners = tags_with_class(&html, "rg-staging-banner");
    assert_eq!(banners.len(), 1, "{html}");
    assert_eq!(attr(banners[0], "role"), Some("note"));
    assert_eq!(text(&html), STAGING_BANNER_TEXT);
}

#[test]
fn production_renders_nothing() {
    let html = render(|| {
        provide_context(Environment::Production);
        view! { <StagingBanner/> }
    });
    assert!(tags(&html).is_empty(), "{html}");
    assert_eq!(text(&html), "");
}

#[test]
fn a_render_without_an_environment_is_production() {
    let html = render(|| view! { <StagingBanner/> });
    assert!(
        tags_with_class(&html, "rg-staging-banner").is_empty(),
        "{html}"
    );
}
