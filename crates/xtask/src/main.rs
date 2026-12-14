//! The `cargo xtask` tasks: running the server, building the container image, and deploying it to staging and
//! then to production.
//!
//! The `xtask` alias is in `.cargo/config.toml`, and every command runs from the repository root.
//!
//! # Environments
//!
//! There are two, [`Environment::Staging`] and [`Environment::Production`], chosen with the global `--env` flag.
//! **Staging is the default**, so production is reached only by naming it, and no environment variable selects
//! one. Every task that reads or changes the cluster prints the environment first.
//!
//! # Dry run
//!
//! A task that changes the registry or the cluster prints what it would do, the rendered manifests included, and
//! changes nothing. The global `--execute` flag makes it act.
//!
//! # Build once, promote
//!
//! An image is built once, runs on staging, and that same image is promoted to production:
//!
//! ```text
//! cargo xtask --execute deploy-server              # staging: build, push, apply, wait for the rollout, verify
//! cargo xtask --env production promote             # dry run: the image staging runs, and what would change
//! cargo xtask --env production --execute promote
//! ```
//!
//! `deploy-server` is for staging only and `promote` for production only. An image is tagged
//! `<UTC date>-<git hash>` ([`Image`]) and the tag is never moved; `latest` is never pushed or deployed. The
//! running server reports its git hash at `/v1/api/version`, which is how a release checks that the public host
//! serves the image it was given, and how `promote` checks that staging serves the image it is about to release.
//!
//! # Manifests and secrets
//!
//! `k8s_deploy/server.yaml` and `k8s_deploy/secrets.yaml` are templates. [`manifest`] fills them for one
//! environment, refuses a render that names the other, and the result is piped to `kubectl apply -f -`, so a
//! filled manifest never touches the disk. The database password comes from the environment's own variable,
//! `REGATTA_STAGING_PG_PASS` or `REGATTA_PRODUCTION_PG_PASS`, with no fallback to an unprefixed name; the role, the
//! database and the relay a pod dials follow from the environment. When `REGATTA_KUBE_CONTEXT` is set, a task
//! stops unless it is the current `kubectl` context.

mod cluster;
mod environment;
mod image;
mod manifest;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use cluster::Cluster;
use environment::Environment;
use image::{Image, PLATFORM};
use manifest::Password;
use std::path::{Path, PathBuf};
use xshell::{cmd, Shell};

#[derive(Parser)]
#[command(
    name = "cargo xtask",
    bin_name = "cargo xtask",
    about = "regatta build, image and deploy tasks"
)]
struct Cli {
    /// The environment a deploy task acts on. Production is reached only by naming it.
    #[arg(long, global = true, value_enum, default_value_t = Environment::Staging)]
    env: Environment,
    /// Act. Without it, a task that changes the registry or the cluster prints what it would do and changes
    /// nothing.
    #[arg(long, global = true)]
    execute: bool,
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Build and serve the release site on :8888 (needs the database: `cd database && podman-compose up`).
    Run,
    /// Build the linux/amd64 container image, tagged <UTC date>-<git hash>, and print its name.
    MakeImg,
    /// Build the image and push it to ghcr.io (needs `podman login ghcr.io`), or push one already built.
    PubImg {
        /// Push the local image with this tag instead of building one.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Print a manifest rendered for the environment, the database password masked.
    Render {
        /// Which manifest of `k8s_deploy/`.
        #[arg(value_enum)]
        manifest: ManifestArg,
        /// Render the server manifest with this image tag instead of the one the environment runs.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Apply the environment's database URL secret (first deploy and password changes).
    K8sApplySecrets,
    /// Apply the server manifest with the image the environment already runs (a manifest change, never a new
    /// build).
    K8sApplyServer,
    /// Staging only: delete everything the server manifest creates.
    K8sDeleteServer,
    /// Restart the environment's pods and wait for the rollout.
    RolloutRestart,
    /// Staging only: build and push an image, release it, and verify.
    DeployServer,
    /// Production only: release the image staging runs, or a named one (a rollback), and verify.
    Promote {
        /// Release the image with this tag, already in the registry, instead of the one staging runs.
        #[arg(long)]
        tag: Option<String>,
    },
    /// Check that the public host serves the image its Deployment runs, and that the server is not in bootstrap
    /// mode.
    Verify,
    /// The golden regression: race reports and standings over the snapshot, byte for byte (needs podman).
    Golden,
    /// Replay the recorded REST contract against an in-process server (needs podman).
    Contract,
}

/// A manifest of `k8s_deploy/` that `render` can print.
#[derive(Clone, Copy, ValueEnum)]
enum ManifestArg {
    /// `server.yaml`: autoscaler, service, deployment, certificate, ingress.
    Server,
    /// `secrets.yaml`: the database URL secret.
    Secrets,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let sh = Shell::new()?;
    sh.change_dir(repo_root());
    let (environment, execute) = (cli.env, cli.execute);
    match cli.task {
        Task::Run => cmd!(sh, "cargo leptos serve --release").run()?,
        Task::MakeImg => {
            build_image(&sh)?;
        }
        Task::PubImg { tag } => pub_img(&sh, execute, tag.as_deref())?,
        Task::Render { manifest, tag } => render(&sh, environment, manifest, tag.as_deref())?,
        Task::K8sApplySecrets => apply_secrets(&open(&sh, environment, execute)?)?,
        Task::K8sApplyServer => apply_server(&open(&sh, environment, execute)?)?,
        Task::K8sDeleteServer => delete_server(&sh, environment, execute)?,
        Task::RolloutRestart => {
            let cluster = open(&sh, environment, execute)?;
            cluster.rollout_restart()?;
            cluster.rollout_status()?;
        }
        Task::DeployServer => deploy_server(&sh, environment, execute)?,
        Task::Promote { tag } => promote(&sh, environment, execute, tag.as_deref())?,
        Task::Verify => verify(&open_to_read(&sh, environment)?)?,
        Task::Golden => cmd!(sh, "cargo test -p regatta-server --test golden").run()?,
        Task::Contract => cmd!(sh, "cargo test -p regatta-server --test contract").run()?,
    }
    Ok(())
}

/// Returns the repository root, two levels above this crate.
pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/xtask sits two levels below the repository root")
        .to_path_buf()
}

/// Opens an environment of the cluster for a task that changes it, saying first which one and whether the task
/// will act.
fn open<'a>(sh: &'a Shell, environment: Environment, execute: bool) -> Result<Cluster<'a>> {
    announce(environment);
    if !execute {
        eprintln!("dry run: nothing is changed; pass --execute to act");
    }
    Cluster::open(sh, environment, execute)
}

/// Opens an environment of the cluster for a task that only reads it, saying first which one.
fn open_to_read<'a>(sh: &'a Shell, environment: Environment) -> Result<Cluster<'a>> {
    announce(environment);
    Cluster::open(sh, environment, false)
}

/// Says which environment a task is about to read or change.
///
/// The line goes to stderr, so `render` prints nothing but the manifest on stdout.
fn announce(environment: Environment) {
    eprintln!(
        "environment: {environment} (namespace {}, host {})",
        environment.namespace(),
        environment.host()
    );
}

/// Reads a manifest template of `k8s_deploy/`.
fn template(sh: &Shell, name: &str) -> Result<String> {
    let path = Path::new("k8s_deploy").join(name);
    sh.read_file(&path)
        .with_context(|| format!("reading {}", path.display()))
}

/// The commit an image is built from: its short hash, its branch and whether the tree has uncommitted changes.
///
/// A value git cannot tell is `unknown`, and a tree it cannot inspect counts as dirty.
struct Source {
    hash: String,
    branch: String,
    dirty: bool,
}

impl Source {
    fn read(sh: &Shell) -> Source {
        let git = |args: &[&str]| -> String {
            cmd!(sh, "git {args...}")
                .quiet()
                .ignore_stderr()
                .read()
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "unknown".into())
        };
        Source {
            hash: git(&["rev-parse", "--verify", "--short", "HEAD"]),
            branch: git(&["symbolic-ref", "--short", "-q", "HEAD"]),
            dirty: !cmd!(sh, "git diff-index --quiet HEAD --")
                .quiet()
                .ignore_status()
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false),
        }
    }

    /// Names the image a build of this source made now would be: today's UTC date and the hash, and for a dirty
    /// tree the UTC time, which makes each such build's tag its own.
    fn image(&self) -> Result<Image> {
        let now = jiff::Timestamp::now();
        let date = now.strftime("%Y-%m-%d").to_string();
        let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
        Image::new(&date, &self.hash, self.dirty.then_some(stamp.as_str()))
            .context("an image is tagged with its commit; build from a git checkout")
    }
}

/// Builds the linux/amd64 image of the checked-out commit, checks that it really is amd64, and prints its name.
///
/// The build stage has no `.git`, so the git hash, branch and dirty flag go in as the `REGATTA_GIT_*` build
/// arguments. The hash is the one in the image's tag, and the one the server will report at `/v1/api/version`.
fn build_image(sh: &Shell) -> Result<Image> {
    let source = Source::read(sh);
    let image = source.image()?;
    let reference = image.reference();
    let build_args = [
        "--build-arg".to_string(),
        format!("REGATTA_GIT_HASH={}", source.hash),
        "--build-arg".to_string(),
        format!("REGATTA_GIT_BRANCH={}", source.branch),
        "--build-arg".to_string(),
        format!("REGATTA_GIT_DIRTY={}", source.dirty),
    ];
    cmd!(
        sh,
        "podman build --platform {PLATFORM} {build_args...} -f Containerfile -t {reference} ."
    )
    .run()?;
    let format = "{{.Architecture}}";
    let arch = cmd!(sh, "podman image inspect --format {format} {reference}").read()?;
    if arch.trim() != "amd64" {
        bail!("{reference} was built for {arch}, expected amd64");
    }
    println!("{reference}");
    Ok(image)
}

/// Pushes an image to the registry, or in a dry run says so.
fn push(sh: &Shell, image: &Image, execute: bool) -> Result<()> {
    let reference = image.reference();
    if execute {
        cmd!(sh, "podman push {reference}").run()?;
    } else {
        println!("would run: podman push {reference}");
    }
    Ok(())
}

/// `pub-img`: builds the image and pushes it, or pushes the local image with `tag`.
fn pub_img(sh: &Shell, execute: bool, tag: Option<&str>) -> Result<()> {
    if !execute {
        eprintln!("dry run: nothing is changed; pass --execute to act");
    }
    let image = match tag {
        Some(tag) => Image::from_tag(tag)?,
        None => build_or_plan(sh, execute)?,
    };
    push(sh, &image, execute)
}

/// Builds the image, or in a dry run names the image a build would make without building it.
fn build_or_plan(sh: &Shell, execute: bool) -> Result<Image> {
    if execute {
        return build_image(sh);
    }
    let image = Source::read(sh).image()?;
    println!("would build {image} for {PLATFORM}");
    Ok(image)
}

/// `render`: prints a manifest as it would be applied to the environment, the database password masked.
fn render(
    sh: &Shell,
    environment: Environment,
    which: ManifestArg,
    tag: Option<&str>,
) -> Result<()> {
    let rendered = match which {
        ManifestArg::Server => {
            let image = match tag {
                Some(tag) => Image::from_tag(tag)?,
                None => open_to_read(sh, environment)?.running_image()?,
            };
            manifest::render_server(&template(sh, manifest::SERVER)?, environment, &image)?
        }
        ManifestArg::Secrets => {
            if tag.is_some() {
                bail!("--tag is for the server manifest");
            }
            manifest::render_secrets(
                &template(sh, manifest::SECRETS)?,
                environment,
                Password::Masked,
            )?
        }
    };
    print!("{rendered}");
    Ok(())
}

/// The variables an earlier `cargo xtask` filled the database secret from, which nothing reads now.
const RETIRED_VARIABLES: [&str; 4] = [
    "REGATTA_PG_HOST",
    "REGATTA_PG_PORT",
    "REGATTA_PG_USER",
    "REGATTA_PG_PASS",
];

/// `k8s-apply-secrets`: applies the environment's database URL secret, the password from the environment's own
/// variable.
fn apply_secrets(cluster: &Cluster) -> Result<()> {
    let environment = cluster.environment();
    let retired: Vec<&str> = RETIRED_VARIABLES
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some())
        .collect();
    if !retired.is_empty() {
        eprintln!(
            "note: {} set but no longer read; the password comes from {}",
            retired.join(", "),
            environment.password_variable()
        );
    }
    let password = require_env(environment.password_variable())?;
    let template = template(cluster.shell(), manifest::SECRETS)?;
    let manifest = manifest::render_secrets(&template, environment, Password::Plain(&password))?;
    let shown = manifest::render_secrets(&template, environment, Password::Masked)?;
    cluster.apply(&manifest, &shown, false)
}

/// `k8s-apply-server`: applies the server manifest with the image the environment already runs.
///
/// It never changes the image. With the checked-out commit's image instead, `--env production k8s-apply-server`
/// would put a build onto production that staging never ran.
fn apply_server(cluster: &Cluster) -> Result<()> {
    let image = cluster.running_image()?;
    let manifest = manifest::render_server(
        &template(cluster.shell(), manifest::SERVER)?,
        cluster.environment(),
        &image,
    )?;
    cluster.apply(&manifest, &manifest, true)?;
    cluster.rollout_status()
}

/// `k8s-delete-server`: removes staging's autoscaler, service, deployment, certificate and ingress.
fn delete_server(sh: &Shell, environment: Environment, execute: bool) -> Result<()> {
    require(
        environment,
        Environment::Staging,
        "k8s-delete-server removes an Ingress and a Deployment, and only the namespace separates staging's from \
         production's of the same name; production's are removed by hand",
    )?;
    let cluster = open(sh, environment, execute)?;
    // Only the names matter to a delete; any image that names a build renders.
    let image = match cluster.running_reference()?.map(|r| Image::parse(&r)) {
        Some(Ok(image)) => image,
        _ => Source::read(sh).image()?,
    };
    let manifest = manifest::render_server(&template(sh, manifest::SERVER)?, environment, &image)?;
    cluster.delete(&manifest)
}

/// `deploy-server`: builds an image of the checked-out commit, pushes it and releases it to staging.
fn deploy_server(sh: &Shell, environment: Environment, execute: bool) -> Result<()> {
    require(
        environment,
        Environment::Staging,
        "deploy-server builds an image, and a new image goes to staging first; production gets the image staging \
         runs: cargo xtask --env production promote",
    )?;
    let cluster = open(sh, environment, execute)?;
    let image = build_or_plan(sh, execute)?;
    push(sh, &image, execute)?;
    release(&cluster, &image)?;
    if execute {
        verify(&cluster)?;
    }
    Ok(())
}

/// `promote`: releases to production the image staging runs, or the image with `tag` (a rollback).
///
/// There is no build step. Without `tag` the image is read from staging's Deployment, and staging's public site
/// must report that image's git hash: production gets what staging is serving, not what was last applied there.
fn promote(sh: &Shell, environment: Environment, execute: bool, tag: Option<&str>) -> Result<()> {
    require(
        environment,
        Environment::Production,
        "promote releases to production, which is reached only by naming it: cargo xtask --env production promote",
    )?;
    let production = open(sh, environment, execute)?;
    let image = match tag {
        Some(tag) => Image::from_tag(tag)?,
        None => {
            let staging = Cluster::open(sh, Environment::Staging, false)?;
            let image = staging.running_image()?;
            let served = staging.public_version()?;
            if served.git_hash != image.git_hash() {
                bail!(
                    "staging's Deployment runs {image}, but {} reports gitHash {}: wait for its rollout, or \
                     deploy again",
                    Environment::Staging.host(),
                    served.git_hash
                );
            }
            println!("staging runs and serves {image}");
            image
        }
    };
    if image.is_dirty() {
        bail!(
            "{image} was built from uncommitted changes; commit, deploy to staging, then promote"
        );
    }
    release(&production, &image)?;
    if execute {
        verify(&production)?;
    }
    Ok(())
}

/// Releases an image to an environment: applies the server manifest with it, waits for the rollout, then waits
/// until the public site reports the image's git hash.
///
/// A new image replaces the pods by itself. When the environment already runs the image, applying changes no
/// pod, so the Deployment is restarted instead. The last wait goes through the public host, so it also proves the
/// Ingress and the certificate.
fn release(cluster: &Cluster, image: &Image) -> Result<()> {
    let environment = cluster.environment();
    let manifest = manifest::render_server(
        &template(cluster.shell(), manifest::SERVER)?,
        environment,
        image,
    )?;
    let running = cluster.running_reference()?;
    println!(
        "{environment}: releasing {image} (running now: {})",
        running.as_deref().unwrap_or("nothing")
    );
    cluster.apply(&manifest, &manifest, true)?;
    if running.as_deref() == Some(image.reference().as_str()) {
        cluster.rollout_restart()?;
    }
    cluster.rollout_status()?;
    cluster.wait_for_build(image)
}

/// `verify`: checks that the environment's public site serves the image its Deployment runs, and that an admin
/// route refuses an expired token.
fn verify(cluster: &Cluster) -> Result<()> {
    let environment = cluster.environment();
    let host = environment.host();
    let image = cluster.running_image()?;
    let served = cluster.public_version()?;
    if served.git_hash != image.git_hash() {
        bail!(
            "{host} reports gitHash {}, but {environment}'s Deployment runs {image}",
            served.git_hash
        );
    }
    println!(
        "{host} serves {image} (built {}, branch {})",
        served.build_date, served.git_branch
    );
    check_not_bootstrap(host, cluster.expired_token_status()?)?;
    println!("{host} refuses an admin route to an expired token (401)");
    Ok(())
}

/// Judges the status an admin route answered an expired bearer token with.
///
/// # Errors
///
/// - Returns `Err` for a 2xx: the server's `auth` table is empty, so it is in bootstrap mode and anyone who
///   reaches the host is the admin.
/// - Returns `Err` for any other status but 401, which says nothing either way.
fn check_not_bootstrap(host: &str, status: u16) -> Result<()> {
    match status {
        401 => Ok(()),
        200..=299 => bail!(
            "{host} answered an admin route with {status} to an expired token: its auth table is empty \
             (bootstrap mode), and anyone can create the first admin. Restore its database \
             (database/db_actions.py) before anything else."
        ),
        other => bail!("{host} answered an admin route with {other}; expected 401"),
    }
}

/// Refuses a task run for an environment it is not for, with the reason.
fn require(environment: Environment, only: Environment, why: &str) -> Result<()> {
    if environment != only {
        bail!("refused for {environment}: {why}");
    }
    Ok(())
}

fn require_env(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => bail!("{name} is not set"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("xtask").chain(args.iter().copied()))
            .unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    #[test]
    fn staging_and_dry_run_are_the_defaults() {
        let cli = parse(&["deploy-server"]);
        assert_eq!(cli.env, Environment::Staging);
        assert!(!cli.execute);
    }

    #[test]
    fn the_flags_may_come_before_or_after_the_task() {
        for args in [
            ["--env", "production", "--execute", "promote"],
            ["promote", "--env", "production", "--execute"],
        ] {
            let cli = parse(&args);
            assert_eq!(cli.env, Environment::Production);
            assert!(cli.execute);
            assert!(matches!(cli.task, Task::Promote { tag: None }));
        }
        let cli = parse(&[
            "--env",
            "production",
            "promote",
            "--tag",
            "2026-12-10-83cc7b2",
        ]);
        assert!(
            matches!(cli.task, Task::Promote { tag: Some(tag) } if tag == "2026-12-10-83cc7b2")
        );
    }

    #[test]
    fn an_unknown_environment_is_refused() {
        assert!(Cli::try_parse_from(["xtask", "--env", "prod", "verify"]).is_err());
        assert!(Cli::try_parse_from(["xtask", "--env", "", "verify"]).is_err());
    }

    #[test]
    fn the_per_task_dry_run_flag_is_gone() {
        // Dry run is the default now; the old flag must not be accepted and then ignored.
        assert!(Cli::try_parse_from(["xtask", "k8s-apply-server", "--dry-run"]).is_err());
    }

    #[test]
    fn render_takes_a_manifest_and_an_optional_tag() {
        let cli = parse(&["render", "secrets"]);
        assert!(matches!(
            cli.task,
            Task::Render {
                manifest: ManifestArg::Secrets,
                tag: None
            }
        ));
        assert!(Cli::try_parse_from(["xtask", "render", "quota"]).is_err());
        assert!(Cli::try_parse_from(["xtask", "render"]).is_err());
    }

    #[test]
    fn a_task_is_refused_for_the_environment_it_is_not_for() {
        assert!(require(Environment::Staging, Environment::Staging, "why").is_ok());
        let error = require(
            Environment::Production,
            Environment::Staging,
            "builds an image",
        )
        .unwrap_err()
        .to_string();
        assert_eq!(error, "refused for production: builds an image");
        // `promote` without `--env production` is refused: staging is the default.
        assert!(require(parse(&["promote"]).env, Environment::Production, "why").is_err());
    }

    #[test]
    fn bootstrap_mode_fails_verify() {
        assert!(check_not_bootstrap("host", 401).is_ok());
        let open = check_not_bootstrap("host", 200).unwrap_err().to_string();
        assert!(open.contains("bootstrap mode"), "{open}");
        assert!(check_not_bootstrap("host", 204).is_err());
        let odd = check_not_bootstrap("host", 503).unwrap_err().to_string();
        assert!(odd.contains("expected 401"), "{odd}");
    }

    #[test]
    fn the_checked_out_commit_names_an_image() {
        let source = Source {
            hash: "83cc7b2".into(),
            branch: "main".into(),
            dirty: false,
        };
        let image = source.image().unwrap();
        assert_eq!(image.git_hash(), "83cc7b2");
        assert!(!image.is_dirty());
        let dirty = Source {
            dirty: true,
            ..source
        };
        assert!(dirty.image().unwrap().is_dirty());
        let no_git = Source {
            hash: "unknown".into(),
            branch: "unknown".into(),
            dirty: true,
        };
        assert!(no_git.image().is_err());
    }
}
