//! The deployment environment a regatta server runs as: production or staging.

use std::fmt;
use std::str::FromStr;

/// The deployment environment a regatta server was started as, from `REGATTA_ENVIRONMENT`.
///
/// Staging is a second, complete site that holds a copy of production's races, so that a build is tried there
/// before production gets it. A staging server marks itself, because the two sites look the same: every page
/// carries a banner, and every response the `X-Robots-Tag: noindex` header. The image is the same in both
/// environments; this setting is the only thing that tells them apart at run time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Environment {
    /// The real site. A server started without `REGATTA_ENVIRONMENT` is production.
    #[default]
    Production,
    /// The copy that every build runs on before it is promoted to production.
    Staging,
}

impl Environment {
    /// Returns the value of `REGATTA_ENVIRONMENT` that selects this environment: `production` or `staging`.
    ///
    /// The same text is the `data-environment` attribute of a staging page's `<html>` element and the value of
    /// `cargo xtask --env`.
    pub const fn name(self) -> &'static str {
        match self {
            Environment::Production => "production",
            Environment::Staging => "staging",
        }
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The error of parsing an [`Environment`] from text that names neither environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownEnvironment(pub String);

impl fmt::Display for UnknownEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown environment {:?}: expected `production` or `staging`",
            self.0
        )
    }
}

impl std::error::Error for UnknownEnvironment {}

impl FromStr for Environment {
    type Err = UnknownEnvironment;

    /// Parses `production` or `staging`, exactly as [`Environment::name`] writes them.
    ///
    /// Anything else is an error, an empty string included, so that a misspelled `REGATTA_ENVIRONMENT` stops the
    /// server instead of silently running staging as production.
    fn from_str(value: &str) -> Result<Environment, UnknownEnvironment> {
        match value {
            "production" => Ok(Environment::Production),
            "staging" => Ok(Environment::Staging),
            other => Err(UnknownEnvironment(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for environment in [Environment::Production, Environment::Staging] {
            assert_eq!(environment.name().parse(), Ok(environment));
            assert_eq!(environment.to_string(), environment.name());
        }
    }

    #[test]
    fn the_default_is_production() {
        assert_eq!(Environment::default(), Environment::Production);
    }

    #[test]
    fn anything_else_is_refused() {
        for value in ["", "Staging", "prod", " staging", "dev"] {
            let error = value.parse::<Environment>().unwrap_err();
            assert_eq!(error, UnknownEnvironment(value.to_string()));
        }
    }
}
