//! Server configuration from the environment or flags.
//!
//! | Variable | Flag | |
//! |---|---|---|
//! | `REGATTA_DB_URL=postgres://u:p@host:5432/regatta` | `--db-url` | the database |
//! | `REGATTA_BIND=0.0.0.0:8888` | `--bind` | listen address (`LEPTOS_SITE_ADDR` wins when set) |
//! | `REGATTA_ENVIRONMENT=production` | `--environment` | `production` or `staging`: staging marks its pages and is not indexed |
//! | `REGATTA_FIXED_NOW=<instant>` | `--fixed-now` | test only: a fixed "now" |
//! | `RUST_LOG` | | tracing filter |

use clap::Parser;
use jiff::Timestamp;
use regatta_common::Environment;

/// The database URL used without `REGATTA_DB_URL`: the database of `database/docker-compose.yaml`.
pub const DEFAULT_DB_URL: &str = "postgres://regatta_admin:mysecretpassword@localhost:5432/regatta";
/// The listen address used without `REGATTA_BIND` or `LEPTOS_SITE_ADDR`.
pub const DEFAULT_BIND: &str = "0.0.0.0:8888";

/// The server configuration, parsed by clap from the flags or their environment variables (see the module doc).
#[derive(Parser, Debug, Clone)]
#[command(name = "regatta", about = "The regatta scoring server", version)]
pub struct Config {
    /// PostgreSQL connection URL.
    #[arg(long, env = "REGATTA_DB_URL", default_value = DEFAULT_DB_URL)]
    pub db_url: String,
    /// Address to listen on.
    #[arg(long, env = "REGATTA_BIND", default_value = DEFAULT_BIND)]
    pub bind: String,
    /// The deployment environment, `production` or `staging`. A staging server shows a banner on every page and
    /// answers every request with `X-Robots-Tag: noindex`.
    #[arg(long, env = "REGATTA_ENVIRONMENT", default_value = "production", value_parser = parse_environment)]
    pub environment: Environment,
    /// Test only: a fixed ISO-8601 instant used as "now" for series standings and
    /// `LoginResponse.expires`. Absent or blank, the wall clock is used.
    #[arg(long, env = "REGATTA_FIXED_NOW", value_parser = parse_fixed_now)]
    pub fixed_now: Option<Timestamp>,
}

fn parse_environment(value: &str) -> Result<Environment, String> {
    value
        .parse::<Environment>()
        .map_err(|e| format!("REGATTA_ENVIRONMENT: {e}"))
}

fn parse_fixed_now(value: &str) -> Result<Timestamp, String> {
    value
        .trim()
        .parse::<Timestamp>()
        .map_err(|e| format!("REGATTA_FIXED_NOW is not an ISO-8601 instant: {e}"))
}

impl Config {
    /// Returns the configured `REGATTA_FIXED_NOW` instant, or the wall clock when none is set.
    pub fn now(&self) -> Timestamp {
        now(self.fixed_now)
    }
}

/// Returns `fixed_now`, a parsed `REGATTA_FIXED_NOW`, or the wall clock when it is `None`.
pub fn now(fixed_now: Option<Timestamp>) -> Timestamp {
    fixed_now.unwrap_or_else(Timestamp::now)
}

/// Parses a `REGATTA_FIXED_NOW` value into its instant, or `None` when absent or blank.
///
/// # Errors
///
/// Returns `Err` if the value is not an ISO-8601 instant.
pub fn parse_fixed_now_value(value: Option<&str>) -> Result<Option<Timestamp>, jiff::Error> {
    match value.map(str::trim) {
        None | Some("") => Ok(None),
        Some(v) => v.parse::<Timestamp>().map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_now_parses_or_is_absent() {
        assert_eq!(parse_fixed_now_value(None).unwrap(), None);
        assert_eq!(parse_fixed_now_value(Some("  ")).unwrap(), None);
        let ts = parse_fixed_now_value(Some(" 2026-10-14T02:10:11Z "))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_string(), "2026-10-14T02:10:11Z");
        assert!(parse_fixed_now_value(Some("yesterday")).is_err());
    }

    #[test]
    fn environment_is_production_or_staging_and_nothing_else() {
        assert_eq!(parse_environment("production"), Ok(Environment::Production));
        assert_eq!(parse_environment("staging"), Ok(Environment::Staging));
        let error = parse_environment("stagin").unwrap_err();
        assert!(error.starts_with("REGATTA_ENVIRONMENT: "), "{error}");
        assert!(
            parse_environment("").is_err(),
            "a blank value is not production"
        );
        let config = Config::try_parse_from(["regatta", "--environment", "staging"]).unwrap();
        assert_eq!(config.environment, Environment::Staging);
        assert!(Config::try_parse_from(["regatta", "--environment", "test"]).is_err());
    }
}
