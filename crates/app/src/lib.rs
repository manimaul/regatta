#![recursion_limit = "512"]
//! The Leptos UI of the regatta site, rendered on the server and hydrated in the browser.
//!
//! The crate is compiled twice: with the `ssr` feature into `regatta-server`, which renders every page, and with
//! `hydrate` into `regatta-frontend`, the wasm bundle served from `/pkg`. Both builds must render the same markup
//! from the same state or hydration panics, so never put a block element inside `<p>`. Tailwind finds classes by
//! scanning these sources, so class names are literal strings, and components read only the `--rg-*` theme tokens
//! of `crates/app/style/app.css`. Design notes: `docs/explore_implemented/rust_port.md`.
//!
//! - [`shell`]: the HTML document around the app (theme script, stylesheets, CDN scripts).
//! - [`app`]: the page frame and the router.
//! - [`routes`]: one module per screen.
//! - [`components`]: the shared components and their `.rg-*` classes.
//! - [`state`]: UI state that holds no server data (login, alerts, route, theme).
//! - [`server_fns`]: the server functions the UI calls, over `regatta-service`.
//! - [`utils`]: pure helpers (dates, labels, report rows) and the browser shims.
//! - [`chart`]: the course chart over MapLibre GL.
//! - [`sortable`]: the SortableJS bindings for drag-and-drop lists.
//! - [`auth_hash`]: the password hashing the login form does before sending.
//! - [`cb`]: the [`cb::Cb`] callback prop type.
//! - [`app_style`]: the shared margin classes.

pub mod app;
pub mod app_style;
pub mod auth_hash;
pub mod cb;
pub mod chart;
pub mod components;
pub mod routes;
pub mod server_fns;
pub mod sortable;
pub mod state;
pub mod utils;

pub use app::App;
use leptos::prelude::*;
use leptos_meta::MetaTags;
use regatta_common::Environment;
use state::theme::Theme;

/// The inline script that applies the saved light/dark choice before first paint.
///
/// A fallback for a browser that has `localStorage["theme"]` but no `theme` cookie yet; the key name must stay
/// stable so existing users keep their saved theme.
pub const THEME_SCRIPT: &str = r#"try { if (localStorage.getItem("theme") === "dark") document.documentElement.setAttribute("data-theme", "dark"); } catch (e) {}"#;

/// A file of the pinned MapLibre GL JS release's `dist/` on jsDelivr.
macro_rules! maplibre_dist {
    ($file:literal) => {
        concat!(
            "https://cdn.jsdelivr.net/npm/maplibre-gl@6.19.0/dist/",
            $file
        )
    };
}

pub const MAPLIBRE_CSS: &str = maplibre_dist!("maplibre-gl.css");

/// MapLibre GL JS's ES module. The library has no script build and defines no global; the shell
/// loads this through [`MAPLIBRE_MODULE_SCRIPT`].
pub const MAPLIBRE_JS: &str = maplibre_dist!("maplibre-gl.mjs");

/// MapLibre GL JS's worker module on the CDN, which [`MAPLIBRE_WORKER_PATH`] imports.
pub const MAPLIBRE_WORKER_JS: &str = maplibre_dist!("maplibre-gl-worker.mjs");

/// The site's own path of the module MapLibre starts its worker from
/// (`crates/app/public/maplibre-gl-worker.mjs`), which only imports [`MAPLIBRE_WORKER_JS`].
///
/// It exists because the worker must start from this origin: for a worker module on another
/// origin MapLibre goes through a `blob:` URL that it revokes before Chromium has loaded it, and
/// the map then never draws.
pub const MAPLIBRE_WORKER_PATH: &str = "/maplibre-gl-worker.mjs";

/// The inline module script that imports [`MAPLIBRE_JS`], points it at [`MAPLIBRE_WORKER_PATH`]
/// and publishes it as `window.maplibregl`, the global the chart's wasm-bindgen externs
/// ([`chart::maplibre`]) are bound to.
///
/// The shell puts it before the hydration script. Module scripts run in document order, so the
/// global exists before any chart code can run.
pub const MAPLIBRE_MODULE_SCRIPT: &str = concat!(
    "import * as maplibregl from \"",
    maplibre_dist!("maplibre-gl.mjs"),
    "\"; maplibregl.setWorkerUrl(\"/maplibre-gl-worker.mjs\"); globalThis.maplibregl = maplibregl;"
);
pub const SORTABLE_JS: &str = "https://cdn.jsdelivr.net/npm/sortablejs@1.15.2/Sortable.min.js";

/// Reads the `theme` cookie of the current request, when leptos_axum put the request parts in context.
///
/// In the browser it reads `document.cookie`, so hydration starts from the same theme the server rendered.
/// Returns `None` in native tests.
pub fn theme_from_cookie() -> Option<Theme> {
    #[cfg(feature = "ssr")]
    {
        let parts = use_context::<http::request::Parts>()?;
        parts
            .headers
            .get_all(http::header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(state::theme::theme_from_cookie_header)
    }
    #[cfg(not(feature = "ssr"))]
    {
        state::theme::theme_from_cookie_header(&utils::browser::cookies())
    }
}

/// Returns the theme the page renders and hydrates in: the `theme` cookie, light otherwise.
///
/// Server and browser must agree on it, or hydration panics on the toggle's icon. A saved choice that differs (a
/// `localStorage` value without the cookie) is applied after hydration by [`state::theme::provide_theme`].
pub fn initial_theme() -> Theme {
    theme_from_cookie().unwrap_or_default()
}

/// The attribute of `<html>` that carries the deployment environment to the browser: `data-environment="staging"`
/// on a staging server, absent on production.
pub const ENVIRONMENT_ATTRIBUTE: &str = "data-environment";

/// Returns the deployment environment of the server that rendered the page.
///
/// On the server it is the [`Environment`] the router put in context (`REGATTA_ENVIRONMENT`); in the browser it is
/// read back from [`ENVIRONMENT_ATTRIBUTE`], which [`shell`] wrote. Both sides therefore render the same
/// [`components::StagingBanner`], which hydration requires. Production when neither is there, as in a component
/// rendered outside the server.
pub fn site_environment() -> Environment {
    #[cfg(feature = "ssr")]
    {
        use_context::<Environment>().unwrap_or_default()
    }
    #[cfg(not(feature = "ssr"))]
    {
        utils::browser::document_environment()
    }
}

/// Returns the path of the Tailwind stylesheet, `/pkg/regatta.<hash>.css` when file hashing is on.
///
/// `<HydrationScripts>` names the hashed js and wasm the same way, from the `hash.txt` cargo-leptos writes beside the
/// server binary; its `css:` line is read once per process. Without hashing (or without the file) the name is
/// `/pkg/regatta.css`.
pub fn stylesheet_href(options: &LeptosOptions) -> String {
    let mut name = options.output_name.to_string();
    if options.hash_files {
        if let Some(hash) = css_hash(&options.hash_file) {
            name.push('.');
            name.push_str(hash);
        }
    }
    format!("/{}/{name}.css", options.site_pkg_dir)
}

/// The `css:` entry of the hash file beside the running executable, read once.
fn css_hash(hash_file: &str) -> Option<&'static str> {
    static HASH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        let path = std::env::current_exe().ok()?.parent()?.join(hash_file);
        let hashes = std::fs::read_to_string(path).ok()?;
        hashes.lines().find_map(|line| {
            let (file, hash) = line.trim().split_once(':')?;
            (file.trim() == "css").then(|| hash.trim().to_string())
        })
    })
    .as_deref()
}

/// Renders the HTML document around the app.
///
/// `data-theme` comes from the `theme` cookie so the server renders the chosen theme without a flash, and a staging
/// server adds [`ENVIRONMENT_ATTRIBUTE`], which the browser reads the environment back from; the CDN tags
/// load MapLibre and SortableJS, which are not bundled. MapLibre's module script comes before the hydration
/// script, so `window.maplibregl` is set before the app runs.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    let theme = initial_theme();
    // absent on production, so its markup is what it was before there was a staging environment
    let environment = match site_environment() {
        Environment::Production => None,
        staging @ Environment::Staging => Some(staging.name()),
    };
    view! {
        <!DOCTYPE html>
        <html lang="en" data-theme=theme.attr() data-environment=environment>
            <head>
                <meta charset="UTF-8"/>
                <meta name="author" content="William Kamp - https://github.com/manimaul"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <script inner_html=THEME_SCRIPT></script>
                <link rel="stylesheet" href=MAPLIBRE_CSS/>
                // a plain link: `<Stylesheet>` needs the meta context, which `App` provides inside <body>
                <link rel="stylesheet" href=stylesheet_href(&options)/>
                <script type="module" inner_html=MAPLIBRE_MODULE_SCRIPT></script>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
                <script src=SORTABLE_JS></script>
            </body>
        </html>
    }
}
