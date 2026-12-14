//! The banner that marks every page of a staging server.

use leptos::prelude::*;
use regatta_common::Environment;

/// The text of the staging banner.
pub const STAGING_BANNER_TEXT: &str =
    "Staging: a test copy of this site. Nothing entered here is official.";

/// The strip across the top of every page of a staging server; nothing on production.
///
/// Staging holds a copy of production's races behind the same screens, so without it a race committee member
/// could enter results on the wrong site. The environment is [`crate::site_environment`], which the server and
/// the hydrating browser agree on.
#[component]
pub fn StagingBanner() -> impl IntoView {
    (crate::site_environment() == Environment::Staging).then(|| {
        view! {
            <div class="rg-staging-banner" role="note">{STAGING_BANNER_TEXT}</div>
        }
    })
}
