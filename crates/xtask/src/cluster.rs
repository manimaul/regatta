//! What a deploy reads from and does to one environment: its Kubernetes objects and its public site.

use crate::environment::Environment;
use crate::image::Image;
use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use regatta_common::{api_paths, BuildVersion};
use std::time::Duration;
use xshell::{cmd, Shell};

/// The Deployment of the regatta server, the same name in both environments.
pub const DEPLOYMENT: &str = "deployment/regatta-deployment";

/// The optional variable that names the `kubectl` context a task may use.
pub const KUBE_CONTEXT_VARIABLE: &str = "REGATTA_KUBE_CONTEXT";

/// How long [`Cluster::wait_for_build`] waits for the public site to serve a build.
const VERSION_WAIT: Duration = Duration::from_secs(300);
/// The pause between two reads of the public version while waiting.
const VERSION_POLL: Duration = Duration::from_secs(5);

/// The JSON of the bearer token [`expired_token`] encodes: a login that ended in the year 2000, signed by nobody.
const EXPIRED_LOGIN: &str =
    r#"{"id":0,"hashOfHash":"","salt":"","expires":"2000-01-01T00:00:00Z"}"#;

/// Returns a well-formed bearer token that no server with an admin accepts: it expired in the year 2000.
///
/// It has every field of a real token, because the server answers a bearer value it cannot parse (the web
/// client's logged-out `Bearer none` among them) with a 500 rather than a 401, and a 500 says nothing about the
/// `auth` table. A request with no `Authorization` header says nothing either: it is refused in bootstrap mode
/// too.
pub fn expired_token() -> String {
    STANDARD.encode(EXPIRED_LOGIN)
}

/// One environment of the cluster, and whether a task may change it.
///
/// Every `kubectl` call it makes carries `-n` with the environment's namespace. The object names are the same in
/// both environments, so a call that fell back to the context's default namespace could act on the other one.
///
/// Reading is always done. A change is made only when the task was run with `--execute`; without it the change
/// is printed instead, so a dry run shows exactly what the real one will do.
pub struct Cluster<'a> {
    sh: &'a Shell,
    environment: Environment,
    execute: bool,
}

impl<'a> Cluster<'a> {
    /// Opens `environment`, after checking the `kubectl` context.
    ///
    /// # Errors
    ///
    /// Returns `Err` if [`KUBE_CONTEXT_VARIABLE`] is set and `kubectl config current-context` is another context:
    /// the task would act on a cluster the operator did not mean.
    pub fn open(sh: &'a Shell, environment: Environment, execute: bool) -> Result<Cluster<'a>> {
        if let Some(expected) = std::env::var(KUBE_CONTEXT_VARIABLE)
            .ok()
            .filter(|v| !v.is_empty())
        {
            let current = cmd!(sh, "kubectl config current-context")
                .quiet()
                .read()
                .context("reading the kubectl context")?;
            if current.trim() != expected {
                bail!(
                    "the kubectl context is {:?}, but {KUBE_CONTEXT_VARIABLE} is {expected:?}",
                    current.trim()
                );
            }
        }
        Ok(Cluster {
            sh,
            environment,
            execute,
        })
    }

    /// Returns the environment this cluster handle acts on.
    pub fn environment(&self) -> Environment {
        self.environment
    }

    /// Returns the shell the handle runs its commands in, whose directory is the repository root.
    pub fn shell(&self) -> &'a Shell {
        self.sh
    }

    /// Returns the image reference the environment's Deployment runs, or `None` when it has no Deployment yet.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `kubectl` fails.
    pub fn running_reference(&self) -> Result<Option<String>> {
        let namespace = self.environment.namespace();
        let jsonpath = "jsonpath={.spec.template.spec.containers[0].image}";
        let reference = cmd!(
            self.sh,
            "kubectl -n {namespace} get {DEPLOYMENT} --ignore-not-found -o {jsonpath}"
        )
        .quiet()
        .read()
        .with_context(|| format!("reading the image {DEPLOYMENT} runs in {namespace}"))?;
        let reference = reference.trim();
        Ok((!reference.is_empty()).then(|| reference.to_string()))
    }

    /// Returns the build the environment's Deployment runs.
    ///
    /// # Errors
    ///
    /// - Returns `Err` if the environment has no Deployment.
    /// - Returns `Err` if the image it runs names no build, as `latest` does: nothing can be said about which
    ///   build that is, and each node keeps whichever copy of such a tag it pulled last.
    pub fn running_image(&self) -> Result<Image> {
        let environment = self.environment;
        let Some(reference) = self.running_reference()? else {
            bail!(
                "{environment} has no {DEPLOYMENT} in {}",
                environment.namespace()
            );
        };
        Image::parse(&reference).with_context(|| format!("{environment} runs {reference}"))
    }

    /// Applies a rendered manifest to the environment, or in a dry run prints `shown` and what would change.
    ///
    /// `shown` is the manifest as it may be printed: the same text, or the secret with its password masked.
    /// `diff` asks `kubectl diff` what applying would change; it is left off for a secret, whose diff would print
    /// the password.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `kubectl` fails. It refuses a manifest whose namespace is not the environment's.
    pub fn apply(&self, manifest: &str, shown: &str, diff: bool) -> Result<()> {
        let namespace = self.environment.namespace();
        if self.execute {
            cmd!(self.sh, "kubectl -n {namespace} apply -f -")
                .stdin(manifest)
                .run()?;
            return Ok(());
        }
        println!("would run: kubectl -n {namespace} apply -f - with:\n{shown}");
        if diff {
            println!("what that would change (kubectl diff; nothing below means nothing):");
            // exit 1 means "there are differences"
            let changes = cmd!(self.sh, "kubectl -n {namespace} diff -f -")
                .stdin(manifest)
                .quiet()
                .ignore_status()
                .read()?;
            println!("{changes}");
        }
        Ok(())
    }

    /// Deletes every object of a rendered manifest from the environment, or in a dry run says so.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `kubectl` fails.
    pub fn delete(&self, manifest: &str) -> Result<()> {
        let namespace = self.environment.namespace();
        if self.execute {
            cmd!(
                self.sh,
                "kubectl -n {namespace} delete --ignore-not-found -f -"
            )
            .stdin(manifest)
            .run()?;
        } else {
            println!("would run: kubectl -n {namespace} delete --ignore-not-found -f - with:\n{manifest}");
        }
        Ok(())
    }

    /// Restarts the Deployment's pods, or in a dry run says so.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `kubectl` fails.
    pub fn rollout_restart(&self) -> Result<()> {
        let namespace = self.environment.namespace();
        if self.execute {
            cmd!(
                self.sh,
                "kubectl -n {namespace} rollout restart {DEPLOYMENT}"
            )
            .run()?;
        } else {
            println!("would run: kubectl -n {namespace} rollout restart {DEPLOYMENT}");
        }
        Ok(())
    }

    /// Waits until the Deployment's rollout has finished, or in a dry run says so.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the rollout does not finish in three minutes: the new pods do not start, do not become
    /// ready, or (in a namespace with a memory quota) are refused.
    pub fn rollout_status(&self) -> Result<()> {
        let namespace = self.environment.namespace();
        if self.execute {
            cmd!(
                self.sh,
                "kubectl -n {namespace} rollout status {DEPLOYMENT} --timeout=180s"
            )
            .run()?;
        } else {
            println!(
                "would run: kubectl -n {namespace} rollout status {DEPLOYMENT} --timeout=180s"
            );
        }
        Ok(())
    }

    /// Reads the build the environment's public site serves, from `GET /v1/api/version`.
    ///
    /// The request goes to the public host, so an answer also proves the Ingress and the certificate.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the request fails or the answer is not a [`BuildVersion`].
    pub fn public_version(&self) -> Result<BuildVersion> {
        let url = self.version_url();
        let body = cmd!(self.sh, "curl -fsS --max-time 10 {url}")
            .quiet()
            .read()
            .with_context(|| format!("GET {url}"))?;
        serde_json::from_str(&body).with_context(|| format!("{url} answered {body:?}"))
    }

    /// Waits until the environment's public site serves `image`, or in a dry run says so.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the site does not report the image's git hash within five minutes. On an environment's
    /// first deploy that can be the certificate, which cert-manager may still be issuing; `cargo xtask verify`
    /// settles it afterwards.
    pub fn wait_for_build(&self, image: &Image) -> Result<()> {
        let url = self.version_url();
        let hash = image.git_hash();
        if !self.execute {
            println!("would wait until {url} reports gitHash {hash}");
            return Ok(());
        }
        println!("waiting until {url} reports gitHash {hash}");
        let started = std::time::Instant::now();
        loop {
            let last = match self.public_version() {
                Ok(version) if version.git_hash == hash => {
                    println!("{url} serves {hash} (built {})", version.build_date);
                    return Ok(());
                }
                Ok(version) => format!("it reports gitHash {}", version.git_hash),
                Err(e) => format!("{e:#}"),
            };
            if started.elapsed() >= VERSION_WAIT {
                bail!(
                    "{url} did not report gitHash {hash} within {} seconds: {last}",
                    VERSION_WAIT.as_secs()
                );
            }
            std::thread::sleep(VERSION_POLL);
        }
    }

    /// Returns the HTTP status the environment's public site answers an admin route with, when asked with a
    /// token that expired long ago.
    ///
    /// The request is `GET /v1/api/allSkippers` with [`expired_token`] as its bearer token. A server whose
    /// `auth` table holds an admin answers 401. A 2xx means the table is empty, and the server is in bootstrap
    /// mode: every bearer token is the admin's, on a public host.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the request fails or `curl` prints no status.
    pub fn expired_token_status(&self) -> Result<u16> {
        let url = self
            .environment
            .url(&format!("/v1/api{}", api_paths::ALL_SKIPPERS));
        let format = "%{http_code}";
        let authorization = format!("Authorization: Bearer {}", expired_token());
        let status = cmd!(
            self.sh,
            "curl -sS --max-time 10 -o /dev/null -w {format} -H {authorization} {url}"
        )
        .quiet()
        .read()
        .with_context(|| format!("GET {url}"))?;
        status
            .trim()
            .parse()
            .with_context(|| format!("{url}: curl reported the status {status:?}"))
    }

    fn version_url(&self) -> String {
        self.environment
            .url(&format!("/v1/api{}", api_paths::VERSION))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_token_is_a_whole_login_response_that_has_expired() {
        let decoded = STANDARD.decode(expired_token()).unwrap();
        let login: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        let fields: Vec<&str> = login
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        // The server refuses a token with a missing or an unknown field before it looks at `expires`.
        assert_eq!(fields.len(), 4);
        for field in ["id", "hashOfHash", "salt", "expires"] {
            assert!(fields.contains(&field), "{field}");
        }
        let expires: jiff::Timestamp = login["expires"].as_str().unwrap().parse().unwrap();
        assert!(expires < jiff::Timestamp::now());
    }
}
