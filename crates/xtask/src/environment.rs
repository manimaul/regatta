//! The two deployments of the regatta server, production and staging, and everything that differs between them.

use std::fmt;

/// The port every environment's database relay listens on.
pub const DB_RELAY_PORT: u16 = 6432;

/// A deployment of the regatta server: production, or the staging copy that every image runs on first.
///
/// Both run in one Kubernetes cluster and keep their data on one managed PostgreSQL server. They are told apart
/// by a namespace, a host and a database, and by nothing else: every Kubernetes object has the same name in
/// both. The methods of this type are the only place those differences are written down, and
/// [`crate::manifest`] fills `k8s_deploy/*.yaml` from them.
///
/// The environment of a task comes from `cargo xtask --env` and defaults to staging, so production is reached
/// only by naming it. No environment variable selects it: a value left in a shell must not redirect a deploy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Environment {
    /// `staging-regatta.mxmariner.com`, in the `mxstaging` namespace, which is njord's and also holds
    /// mxmariner.com's staging.
    Staging,
    /// `regatta.mxmariner.com`, in the `mxmariner` namespace.
    Production,
}

impl Environment {
    /// Both environments, staging first.
    #[cfg(test)]
    pub const ALL: [Environment; 2] = [Environment::Staging, Environment::Production];

    /// Returns the environment's name: the `--env` value, and the `REGATTA_ENVIRONMENT` its server is started
    /// with.
    pub const fn name(self) -> &'static str {
        match self {
            Environment::Staging => "staging",
            Environment::Production => "production",
        }
    }

    /// Returns the environment this one must never be mistaken for.
    pub const fn other(self) -> Environment {
        match self {
            Environment::Staging => Environment::Production,
            Environment::Production => Environment::Staging,
        }
    }

    /// Returns the Kubernetes namespace that holds every object of the environment.
    ///
    /// It is the one value that keeps a `kubectl` command off the other environment, because the object names
    /// are shared.
    pub const fn namespace(self) -> &'static str {
        match self {
            Environment::Staging => "mxstaging",
            Environment::Production => "mxmariner",
        }
    }

    /// Returns the public host name the environment's Ingress and certificate are for.
    pub const fn host(self) -> &'static str {
        match self {
            Environment::Staging => "staging-regatta.mxmariner.com",
            Environment::Production => "regatta.mxmariner.com",
        }
    }

    /// Returns the most pods the environment's autoscaler may run. The least is one in both.
    ///
    /// Staging is fixed at one pod, so that it never takes memory production needs.
    pub const fn max_replicas(self) -> u32 {
        match self {
            Environment::Staging => 1,
            Environment::Production => 3,
        }
    }

    /// Returns the PriorityClass the environment's pods name, if any.
    ///
    /// Staging's is `njord-staging`, the class of every pod in its namespace: below every other workload on the
    /// cluster and never preempting, so staging is what is evicted or left pending when a node runs short. It is
    /// njord's object (`deploy/k8s/staging.yaml` in that repository); nothing here creates it.
    pub const fn priority_class(self) -> Option<&'static str> {
        match self {
            Environment::Staging => Some("njord-staging"),
            Environment::Production => None,
        }
    }

    /// Returns the name of the environment's PostgreSQL database.
    pub const fn database(self) -> &'static str {
        match self {
            Environment::Staging => "regatta_staging",
            Environment::Production => "regatta",
        }
    }

    /// Returns the PostgreSQL role the environment's server connects as, the owner of [`Environment::database`].
    pub const fn database_role(self) -> &'static str {
        match self {
            Environment::Staging => "regatta_staging",
            Environment::Production => "regatta_admin",
        }
    }

    /// Returns the host a pod of the environment dials to reach the database: the relay in its own namespace.
    ///
    /// The relay is njord's `njord-db-relay` DaemonSet, which forwards TCP to the managed PostgreSQL server from
    /// the node's IPv6 address; a pod's own connection would go over billed IPv4. The name resolves only inside
    /// the cluster, so `database/db_actions.py` reaches the server by its public endpoint instead.
    pub fn database_relay_host(self) -> String {
        format!("njord-db-relay.{}.svc.cluster.local", self.namespace())
    }

    /// Returns the name of the variable that holds the password of [`Environment::database_role`].
    ///
    /// Each environment has its own, and there is no fallback to an unprefixed name, so a staging run cannot write
    /// production's password into a secret.
    pub const fn password_variable(self) -> &'static str {
        match self {
            Environment::Staging => "REGATTA_STAGING_PG_PASS",
            Environment::Production => "REGATTA_PRODUCTION_PG_PASS",
        }
    }

    /// Returns the public URL of a path of the environment's site, `path` starting with `/`.
    pub fn url(self, path: &str) -> String {
        format!("https://{}{path}", self.host())
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_accepts_each_name() {
        // `REGATTA_ENVIRONMENT` is filled from `name()`: a name the server does not know stops it at startup.
        assert_eq!(
            Environment::Staging.name().parse(),
            Ok(regatta_common::Environment::Staging)
        );
        assert_eq!(
            Environment::Production.name().parse(),
            Ok(regatta_common::Environment::Production)
        );
    }

    #[test]
    fn nothing_that_tells_the_environments_apart_is_shared() {
        let (staging, production) = (Environment::Staging, Environment::Production);
        assert_ne!(staging.namespace(), production.namespace());
        assert_ne!(staging.host(), production.host());
        assert_ne!(staging.database(), production.database());
        assert_ne!(staging.database_role(), production.database_role());
        assert_ne!(
            staging.database_relay_host(),
            production.database_relay_host()
        );
        assert_ne!(staging.password_variable(), production.password_variable());
        assert_eq!(staging.other(), production);
        assert_eq!(production.other(), staging);
    }

    #[test]
    fn production_is_what_it_runs_today() {
        let production = Environment::Production;
        assert_eq!(production.namespace(), "mxmariner");
        assert_eq!(production.host(), "regatta.mxmariner.com");
        assert_eq!(production.max_replicas(), 3);
        assert_eq!(production.priority_class(), None);
        assert_eq!(production.database(), "regatta");
        assert_eq!(production.database_role(), "regatta_admin");
        assert_eq!(
            production.database_relay_host(),
            "njord-db-relay.mxmariner.svc.cluster.local"
        );
    }

    #[test]
    fn staging_runs_one_pod_at_the_lowest_priority() {
        let staging = Environment::Staging;
        assert_eq!(staging.namespace(), "mxstaging");
        assert_eq!(staging.max_replicas(), 1);
        assert_eq!(staging.priority_class(), Some("njord-staging"));
        assert_eq!(
            staging.url("/v1/api/version"),
            "https://staging-regatta.mxmariner.com/v1/api/version"
        );
    }
}
