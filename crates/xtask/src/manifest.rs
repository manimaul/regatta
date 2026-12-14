//! Renders the Kubernetes manifests of `k8s_deploy/` for one environment, and refuses a render that could act on
//! the other.
//!
//! `server.yaml` and `secrets.yaml` are templates: each holds a `{REGATTA_...}` placeholder for everything that
//! differs between production and staging, and [`render_server`] and [`render_secrets`] fill them from an
//! [`Environment`]. Rendering is plain text replacement, so a template stays readable as the manifest it becomes.
//!
//! Both environments run in one cluster under the same object names, so a manifest that names the wrong namespace
//! is applied to the wrong environment without complaint. Every render therefore passes the isolation checks
//! before it is returned, and so before it is printed or applied:
//!
//! - every object carries a namespace, and it is the environment's;
//! - nothing in it names the other environment's namespace, host, database relay or PriorityClass;
//! - the server is started as the environment, and the database URL names the environment's role, database and
//!   relay;
//! - the image names a build, never `latest`;
//! - no placeholder is left unfilled.
//!
//! Values are compared whole, never as substrings: `staging-regatta.mxmariner.com` contains both
//! `regatta.mxmariner.com` and the namespace `mxmariner`. A value written into a template as a literal where a
//! placeholder belongs is caught here, because it survives into the other environment's render.

use crate::environment::{Environment, DB_RELAY_PORT};
use crate::image::Image;
use anyhow::{bail, Context, Result};

/// The file name of the server manifest in `k8s_deploy/`: autoscaler, service, deployment, certificate, ingress.
pub const SERVER: &str = "server.yaml";
/// The file name of the manifest in `k8s_deploy/` that holds the database URL secret.
pub const SECRETS: &str = "secrets.yaml";

/// What stands in for the database password wherever a manifest is shown rather than applied.
pub const MASK: &str = "****";

const NAMESPACE: &str = "{REGATTA_NAMESPACE}";
const HOST: &str = "{REGATTA_HOST}";
const MAX_REPLICAS: &str = "{REGATTA_MAX_REPLICAS}";
const PRIORITY_CLASS: &str = "{REGATTA_PRIORITY_CLASS}";
const IMAGE: &str = "{REGATTA_IMAGE}";
const ENVIRONMENT: &str = "{REGATTA_ENVIRONMENT}";
const DB_URL: &str = "{REGATTA_DB_URL}";

/// The database password as a manifest is to carry it.
#[derive(Debug, Clone, Copy)]
pub enum Password<'a> {
    /// [`MASK`] in its place: a manifest to print.
    Masked,
    /// The password itself: a manifest to pipe to `kubectl`, never to print.
    Plain(&'a str),
}

/// Renders the server manifest template for `environment`, running `image`.
///
/// # Errors
///
/// Returns `Err` if the render fails an isolation check (see the module doc): the template holds a literal
/// where a placeholder belongs, an object without a namespace, or a placeholder this function does not fill.
pub fn render_server(template: &str, environment: Environment, image: &Image) -> Result<String> {
    let rendered = fill(
        template,
        &[
            (NAMESPACE, Some(environment.namespace().to_string())),
            (HOST, Some(environment.host().to_string())),
            (MAX_REPLICAS, Some(environment.max_replicas().to_string())),
            (
                PRIORITY_CLASS,
                environment.priority_class().map(str::to_string),
            ),
            (IMAGE, Some(image.reference())),
            (ENVIRONMENT, Some(environment.name().to_string())),
        ],
    );
    check_server(environment, &rendered)
        .with_context(|| format!("{SERVER} rendered for {environment} is refused"))?;
    Ok(rendered)
}

/// Renders the database secret template for `environment`.
///
/// The URL is the server's `REGATTA_DB_URL`: the environment's role and database, through the relay in its
/// namespace, TLS required end to end.
///
/// # Errors
///
/// Returns `Err` if the render fails an isolation check (see the module doc).
pub fn render_secrets(
    template: &str,
    environment: Environment,
    password: Password,
) -> Result<String> {
    let render = |password| {
        fill(
            template,
            &[
                (NAMESPACE, Some(environment.namespace().to_string())),
                (DB_URL, Some(db_url(environment, password))),
            ],
        )
    };
    // The checks read the masked render: a password is arbitrary text and must not be able to fail or pass one.
    check_secrets(environment, &render(Password::Masked))
        .with_context(|| format!("{SECRETS} rendered for {environment} is refused"))?;
    Ok(render(password))
}

/// Builds the database URL of `environment`'s server, with the credentials percent-encoded.
pub fn db_url(environment: Environment, password: Password) -> String {
    let password = match password {
        Password::Masked => MASK.to_string(),
        Password::Plain(value) => percent_encode(value),
    };
    format!(
        "postgres://{}:{password}@{}:{DB_RELAY_PORT}/{}?sslmode=require",
        percent_encode(environment.database_role()),
        environment.database_relay_host(),
        environment.database(),
    )
}

/// Replaces each placeholder by its value; a line that holds a placeholder with no value is dropped.
fn fill(template: &str, values: &[(&str, Option<String>)]) -> String {
    let mut out = String::with_capacity(template.len());
    'lines: for line in template.split_inclusive('\n') {
        let mut line = line.to_string();
        for (placeholder, value) in values {
            if !line.contains(placeholder) {
                continue;
            }
            match value {
                Some(value) => line = line.replace(placeholder, value),
                None => continue 'lines,
            }
        }
        out.push_str(&line);
    }
    out
}

/// Percent-encodes a URL userinfo part per RFC 3986: everything but the unreserved characters.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The isolation checks of a rendered server manifest.
fn check_server(environment: Environment, rendered: &str) -> Result<()> {
    check_common(environment, rendered)?;
    let images = scalars(rendered, "image:");
    if images.is_empty() {
        bail!("no container image");
    }
    for image in images {
        Image::parse(image)?;
    }
    let started_as = value_of_variable(rendered, "REGATTA_ENVIRONMENT")
        .context("the Deployment does not set REGATTA_ENVIRONMENT")?;
    if started_as != environment.name() {
        bail!(
            "the server would start as {started_as:?}, not as {:?}",
            environment.name()
        );
    }
    Ok(())
}

/// The isolation checks of a rendered database secret, the password masked.
fn check_secrets(environment: Environment, rendered: &str) -> Result<()> {
    check_common(environment, rendered)?;
    let urls = scalars(rendered, "REGATTA_DB_URL:");
    let [url] = urls.as_slice() else {
        bail!("expected one REGATTA_DB_URL, found {}", urls.len());
    };
    let expected = db_url(environment, Password::Masked);
    if *url != expected {
        bail!("the database URL is {url:?}, expected {expected:?}");
    }
    Ok(())
}

/// The checks every rendered manifest passes: no placeholder left, the namespace on every object, and nothing
/// that names the other environment.
fn check_common(environment: Environment, rendered: &str) -> Result<()> {
    if let Some(placeholder) = unfilled_placeholder(rendered) {
        bail!("the placeholder {placeholder} is not filled");
    }
    let mut objects = 0;
    for document in documents(rendered) {
        objects += 1;
        let kind = top_level_scalar(&document, "kind:").unwrap_or("an object without a kind");
        match metadata_namespace(&document) {
            Some(namespace) if namespace == environment.namespace() => {}
            Some(namespace) => bail!(
                "{kind} is in the namespace {namespace:?}, not in {:?}",
                environment.namespace()
            ),
            None => bail!(
                "{kind} has no metadata.namespace: kubectl would put it in the context's default namespace"
            ),
        }
    }
    if objects == 0 {
        bail!("the manifest holds no object");
    }
    let other = environment.other();
    let relay = other.database_relay_host();
    let forbidden = [
        ("namespace", Some(other.namespace())),
        ("host", Some(other.host())),
        ("database relay", Some(relay.as_str())),
        ("PriorityClass", other.priority_class()),
    ];
    for token in tokens(rendered) {
        for (what, value) in forbidden {
            if value == Some(token) {
                bail!("it names {token:?}, the {what} of {other}");
            }
        }
    }
    Ok(())
}

/// Returns the first `{UPPER_CASE}` placeholder still in the text, if any.
fn unfilled_placeholder(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let name_len = after
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(after.len());
        if name_len > 0 && after[name_len..].starts_with('}') {
            return Some(&rest[open..open + name_len + 2]);
        }
        rest = after;
    }
    None
}

/// Splits a manifest into its YAML documents, each without comment and blank lines; empty documents are skipped.
fn documents(rendered: &str) -> Vec<Vec<&str>> {
    let mut documents = vec![Vec::new()];
    for line in rendered.lines() {
        if line.trim_end() == "---" {
            documents.push(Vec::new());
        } else if !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            documents
                .last_mut()
                .expect("starts with one document")
                .push(line);
        }
    }
    documents.retain(|d| !d.is_empty());
    documents
}

/// Returns the value of a top-level `key:` of a document (`key` with its colon), unquoted.
fn top_level_scalar<'a>(document: &[&'a str], key: &str) -> Option<&'a str> {
    document
        .iter()
        .find_map(|line| line.strip_prefix(key))
        .map(unquote)
}

/// Returns the `namespace` under a document's top-level `metadata`, if it has one.
fn metadata_namespace<'a>(document: &[&'a str]) -> Option<&'a str> {
    let start = document.iter().position(|line| *line == "metadata:")?;
    document[start + 1..]
        .iter()
        .take_while(|line| line.starts_with(' '))
        .find_map(|line| line.strip_prefix("  namespace:"))
        .map(unquote)
}

/// Returns the value of every `key: value` line in the text (`key` with its colon), at any depth, unquoted.
///
/// A list item's first key (`- image: ...`) counts.
fn scalars<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            line.trim_start()
                .trim_start_matches("- ")
                .strip_prefix(key)
                .map(unquote)
        })
        .collect()
}

/// Returns the `value` of the container environment variable `name`, unquoted: the `value:` line that follows
/// its `- name:` line.
fn value_of_variable<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = text.lines().map(str::trim);
    lines.find(|line| line.strip_prefix("- name:").map(unquote) == Some(name))?;
    lines.next()?.strip_prefix("value:").map(unquote)
}

/// Trims a YAML scalar and removes one pair of double quotes around it.
fn unquote(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// Splits text into the runs of characters a name is made of: letters, digits, `.`, `-` and `_`.
///
/// A host, a namespace, a database or an object name is one token, so comparing tokens compares names whole.
fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
        .filter(|token| !token.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_root;

    fn template(name: &str) -> String {
        let path = repo_root().join("k8s_deploy").join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn image() -> Image {
        Image::from_tag("2026-12-10-83cc7b2").unwrap()
    }

    fn server(environment: Environment) -> String {
        render_server(&template(SERVER), environment, &image()).unwrap()
    }

    fn secrets(environment: Environment) -> String {
        render_secrets(&template(SECRETS), environment, Password::Masked).unwrap()
    }

    /// The message of the whole error chain.
    fn refusal(result: Result<()>) -> String {
        format!("{:#}", result.expect_err("the manifest must be refused"))
    }

    #[test]
    fn both_environments_render_and_pass_their_own_checks() {
        for environment in Environment::ALL {
            let server = server(environment);
            assert_eq!(unfilled_placeholder(&server), None);
            assert_eq!(
                scalars(&server, "namespace:"),
                vec![environment.namespace(); 5],
                "the five objects of {environment}"
            );
            let secrets = secrets(environment);
            assert_eq!(
                scalars(&secrets, "namespace:"),
                vec![environment.namespace()]
            );
        }
    }

    #[test]
    fn a_render_is_refused_as_the_other_environment() {
        for environment in Environment::ALL {
            let other = environment.other();
            let error = refusal(check_server(other, &server(environment)));
            assert!(error.contains("namespace"), "{environment}: {error}");
            let error = refusal(check_secrets(other, &secrets(environment)));
            assert!(error.contains("namespace"), "{environment}: {error}");
        }
    }

    #[test]
    fn production_is_what_it_runs_today() {
        let server = server(Environment::Production);
        assert!(server.contains("  namespace: mxmariner\n"));
        assert!(server.contains("  maxReplicas: 3\n"));
        assert!(server.contains("    - host: regatta.mxmariner.com\n"));
        assert!(server.contains("  commonName: regatta.mxmariner.com\n"));
        assert!(server.contains("        - regatta.mxmariner.com\n"));
        assert!(
            !server.contains("priorityClassName"),
            "production names no PriorityClass: the line is dropped"
        );
        assert!(server.contains("        - image: ghcr.io/manimaul/regatta:2026-12-10-83cc7b2\n"));
        assert!(server.contains("          imagePullPolicy: IfNotPresent\n"));
        assert_eq!(
            value_of_variable(&server, "REGATTA_ENVIRONMENT"),
            Some("production")
        );
        assert_eq!(
            scalars(&secrets(Environment::Production), "REGATTA_DB_URL:"),
            vec!["postgres://regatta_admin:****@njord-db-relay.mxmariner.svc.cluster.local:6432/regatta?sslmode=require"]
        );
    }

    #[test]
    fn staging_differs_in_the_documented_values_and_in_nothing_else() {
        let staging = server(Environment::Staging);
        assert!(staging.contains("  namespace: mxstaging\n"));
        assert!(staging.contains("  maxReplicas: 1\n"));
        assert!(staging.contains("    - host: staging-regatta.mxmariner.com\n"));
        assert!(staging.contains("      priorityClassName: njord-staging\n"));
        assert_eq!(
            value_of_variable(&staging, "REGATTA_ENVIRONMENT"),
            Some("staging")
        );
        assert_eq!(
            scalars(&secrets(Environment::Staging), "REGATTA_DB_URL:"),
            vec!["postgres://regatta_staging:****@njord-db-relay.mxstaging.svc.cluster.local:6432/regatta_staging?sslmode=require"]
        );

        // Everything else is the same line in both: the object names, the pod label, the secret, the memory.
        let production = server(Environment::Production);
        let differing: Vec<&str> = staging
            .lines()
            .filter(|line| !production.lines().any(|p| p == *line))
            .map(str::trim)
            .collect();
        assert_eq!(
            differing,
            vec![
                "namespace: mxstaging",
                "maxReplicas: 1",
                "namespace: mxstaging",
                "namespace: mxstaging",
                "priorityClassName: njord-staging",
                "value: \"staging\"",
                "namespace: mxstaging",
                "commonName: staging-regatta.mxmariner.com",
                "- staging-regatta.mxmariner.com",
                "namespace: mxstaging",
                "- host: staging-regatta.mxmariner.com",
                "- staging-regatta.mxmariner.com",
            ]
        );
    }

    #[test]
    fn a_literal_of_the_other_environment_is_refused() {
        // Each of the other environment's values, written into the template as a literal, survives the render.
        for environment in Environment::ALL {
            let other = environment.other();
            let relay = other.database_relay_host();
            let mut literals = vec![
                ("namespace", other.namespace()),
                ("host", other.host()),
                ("database relay", relay.as_str()),
            ];
            if let Some(class) = other.priority_class() {
                literals.push(("PriorityClass", class));
            }
            for (what, literal) in literals {
                let tampered = format!(
                    "{}---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: extra\n  namespace: {{REGATTA_NAMESPACE}}\ndata:\n  note: \"{literal}\"\n",
                    template(SERVER)
                );
                let error = format!(
                    "{:#}",
                    render_server(&tampered, environment, &image()).unwrap_err()
                );
                assert!(
                    error.contains(what) && error.contains(literal),
                    "{environment}, {what}: {error}"
                );
            }
        }
    }

    #[test]
    fn names_are_compared_whole() {
        // Staging's host contains production's host and production's namespace; neither is a match.
        assert!(Environment::Staging
            .host()
            .contains(Environment::Production.host()));
        assert!(Environment::Staging
            .host()
            .contains(Environment::Production.namespace()));
        assert!(Environment::Staging
            .database()
            .contains(Environment::Production.database()));
        check_server(Environment::Staging, &server(Environment::Staging)).unwrap();
        check_secrets(Environment::Staging, &secrets(Environment::Staging)).unwrap();
        assert_eq!(
            tokens("host: staging-regatta.mxmariner.com/x").collect::<Vec<_>>(),
            vec!["host", "staging-regatta.mxmariner.com", "x"]
        );
    }

    #[test]
    fn an_object_without_a_namespace_is_refused() {
        let template = template(SERVER).replacen("  namespace: {REGATTA_NAMESPACE}\n", "", 1);
        let error = format!(
            "{:#}",
            render_server(&template, Environment::Staging, &image()).unwrap_err()
        );
        assert!(
            error.contains("HorizontalPodAutoscaler has no metadata.namespace"),
            "{error}"
        );
    }

    #[test]
    fn a_namespace_written_as_a_literal_is_refused_where_it_is_wrong() {
        let template = template(SERVER).replacen(
            "  namespace: {REGATTA_NAMESPACE}\n",
            "  namespace: mxmariner\n",
            1,
        );
        assert!(render_server(&template, Environment::Production, &image()).is_ok());
        let error = format!(
            "{:#}",
            render_server(&template, Environment::Staging, &image()).unwrap_err()
        );
        assert!(
            error.contains("is in the namespace \"mxmariner\""),
            "{error}"
        );
    }

    #[test]
    fn an_unfilled_placeholder_is_refused() {
        let template = template(SERVER).replace("\"info\"", "\"{REGATTA_LOG_LEVEL}\"");
        let error = format!(
            "{:#}",
            render_server(&template, Environment::Staging, &image()).unwrap_err()
        );
        assert!(
            error.contains("{REGATTA_LOG_LEVEL} is not filled"),
            "{error}"
        );
        assert_eq!(unfilled_placeholder("a {b} {} {A_1} c"), Some("{A_1}"));
        assert_eq!(unfilled_placeholder("jsonpath={.spec} ${x} {lower}"), None);
    }

    #[test]
    fn an_image_that_names_no_build_is_refused() {
        for literal in [
            "ghcr.io/manimaul/regatta:latest",
            "ghcr.io/manimaul/regatta",
            "docker.io/library/nginx:1.27",
        ] {
            let template = template(SERVER).replace("{REGATTA_IMAGE}", literal);
            let error = format!(
                "{:#}",
                render_server(&template, Environment::Production, &image()).unwrap_err()
            );
            assert!(
                error.contains("names no build") || error.contains("is not an image of"),
                "{literal}: {error}"
            );
        }
    }

    #[test]
    fn the_server_must_start_as_its_environment() {
        let template = template(SERVER).replace("\"{REGATTA_ENVIRONMENT}\"", "\"production\"");
        assert!(render_server(&template, Environment::Production, &image()).is_ok());
        let error = format!(
            "{:#}",
            render_server(&template, Environment::Staging, &image()).unwrap_err()
        );
        assert!(error.contains("would start as \"production\""), "{error}");
    }

    #[test]
    fn the_database_url_must_be_the_environments() {
        for literal in [
            // production's database under staging's role and relay, and the reverse
            "postgres://regatta_staging:****@njord-db-relay.mxstaging.svc.cluster.local:6432/regatta?sslmode=require",
            "postgres://regatta_admin:****@njord-db-relay.mxstaging.svc.cluster.local:6432/regatta_staging?sslmode=require",
            // without TLS
            "postgres://regatta_staging:****@njord-db-relay.mxstaging.svc.cluster.local:6432/regatta_staging",
        ] {
            let template = template(SECRETS).replace("{REGATTA_DB_URL}", literal);
            let error = format!(
                "{:#}",
                render_secrets(&template, Environment::Staging, Password::Masked).unwrap_err()
            );
            assert!(error.contains("the database URL is"), "{literal}: {error}");
        }
    }

    #[test]
    fn the_password_is_encoded_when_applied_and_masked_when_shown() {
        // not a real password
        let password = "p@ss:w/rd é";
        let applied = render_secrets(
            &template(SECRETS),
            Environment::Staging,
            Password::Plain(password),
        )
        .unwrap();
        assert!(applied.contains("postgres://regatta_staging:p%40ss%3Aw%2Frd%20%C3%A9@njord-db-relay.mxstaging.svc.cluster.local:6432/regatta_staging?sslmode=require"));
        let shown = secrets(Environment::Staging);
        assert!(shown.contains("regatta_staging:****@"));
        assert!(!shown.contains("p%40ss"));
    }

    #[test]
    fn a_password_cannot_fail_or_pass_a_check() {
        // A password that is the other environment's namespace is still only a password.
        render_secrets(
            &template(SECRETS),
            Environment::Staging,
            Password::Plain("mxmariner"),
        )
        .unwrap();
    }

    #[test]
    fn a_placeholder_without_a_value_takes_its_line() {
        let filled = fill(
            "a: {A}\nb: {B}\nc: 1\n",
            &[("{A}", Some("x".to_string())), ("{B}", None)],
        );
        assert_eq!(filled, "a: x\nc: 1\n");
    }
}
