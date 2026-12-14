# Staging environment

Plan for a second, complete Regatta environment that every change reaches before production.

Status: planned on 2026-12-10, revised on 2026-12-14 to run staging in the `mxstaging`
namespace. Step 0's measurements were taken on 2026-12-14, and they changed how each
environment's database endpoint is named ([Design](#one-set-of-manifests-two-environments)).
Nothing else is done. The decisions in [Decisions](#decisions) are proposals until step 0's
last item confirms them.

## Goal

| | Production | Staging |
|---|---|---|
| Host | `regatta.mxmariner.com` | `staging-regatta.mxmariner.com` |
| Kubernetes namespace | `mxmariner` | `mxstaging` (njord's and mxmariner.com's staging run in it too) |
| Object names | `regatta-…` (unchanged) | `regatta-…` (the same; the namespace tells them apart) |
| PostgreSQL database / role | `regatta` / `regatta_admin` | `regatta_staging` / `regatta_staging` |
| `cargo xtask` target | only with `--env production` | **the default** |

The rule the plan is built around: **an image is built once, runs in staging, and that same image
is promoted to production.** Production never gets a build that staging has not run.

## Where things stand

The repository at `83cc7b2` and the cluster (context `lke275679-ctx`) as read on 2026-12-10, and
the `mxstaging` namespace as read on 2026-12-14.

- `cargo xtask` knows one environment. The namespace, the Deployment and the database name are
  constants in `crates/xtask/src/main.rs`, `k8s_deploy/server.yaml` has no placeholders, and the
  database secret is filled from `REGATTA_PG_HOST` / `_PORT` / `_USER` / `_PASS`.
  `k8s_deploy/k8s_init.sh` creates the `ghreg` pull secret in `mxmariner` by name.
- Production runs `ghcr.io/manimaul/regatta:latest` with `imagePullPolicy: Always`, and
  `deploy-server` is build, push `:latest`, apply, `rollout restart`. **A staging deploy with
  today's xtask would push over `:latest`, and production would start running it at its next pod
  start**: a node drain, an eviction, or the autoscaler adding a second pod. Fixing this is
  step 2, before anything is deployed to staging.
- A build reports its git hash only in the page footer (`crates/app/src/app.rs`). No route
  returns it as data, so nothing can check which build a host serves.
- `database/db_actions.py` knows `prod` and `dev`. It reads the role from the `REGATTA_PG_*`
  variables and the managed server's endpoint from two variables that belong to another project.
- **A pod does not dial the managed server; it dials the relay.** `REGATTA_PG_HOST` and `_PORT`,
  which `k8s-apply-secrets` writes into the pod's URL, hold
  `njord-db-relay.mxmariner.svc.cluster.local:6432`: njord's `hostNetwork` DaemonSet, which
  forwards TCP to the managed server from the node's IPv6 address. A pod's direct connection
  goes over IPv4, which is billed. TLS (`sslmode=require`) passes through the relay end to end,
  and the relay does not pool. Its name resolves only inside the cluster, which is why
  `db_actions.py` reads the managed server's own endpoint from other variables. `mxstaging` has
  a relay of its own under the same Service name and port, 3 of 3 ready.
- **A server on an empty database is open.** `startup::prepare` applies the baseline schema, and
  while the `auth` table is empty every request is admin (bootstrap mode). On a public host that
  means anyone can create the first admin. Staging's database must hold an admin before its
  Ingress exists.
- **A login token is signed with the stored password hash and nothing else**
  (`crates/service/src/auth.rs`). Two databases that hold the same `auth` row accept each
  other's tokens. The `regatta_token` cookie carries no `Domain`, so a browser does not send one
  host's cookie to the other; a token copied by hand still works on both.
- `staging-regatta.mxmariner.com` already resolves to the ingress load balancer
  (`172.232.176.134`, the address `regatta.mxmariner.com` resolves to). No DNS work is needed, and
  cert-manager's HTTP-01 challenge passes as soon as the Ingress exists.
- **`mxstaging` exists, and it is njord's namespace first.** njord's bootstrap created it, and it
  holds njord's staging chart server and ingest worker, its `njord-db-relay` DaemonSet, an NFS
  provisioner and mxmariner.com's staging pod. What a Regatta there finds:
  - The `ghreg` pull secret, which njord's and mxmariner.com's pods pull with. It holds the
    token `mxmariner`'s `ghreg` holds, which production's Regatta pod pulls with.
  - A memory quota, `njord-memory` (njord's `deploy/k8s/staging.yaml`): 2Gi of requests and 4Gi
    of limits, with 1136Mi and 2016Mi in use. A quota on memory makes a request and a limit
    mandatory on every pod in the namespace; Regatta's pod has both.
  - The PriorityClass `njord-staging` (-100, never preempts), which every pod in the namespace
    names. A PriorityClass is cluster-scoped.
  - No NetworkPolicy and no LimitRange.

  The `letsencrypt-prod` ClusterIssuer and the `haproxy` ingress class are cluster-wide, so the
  namespace needs neither.
- Production's pod uses 26Mi of memory against a 64Mi request and a 256Mi limit, one replica
  (the autoscaler allows three). The three nodes have about 3.8Gi allocatable each and 1764Mi,
  2492Mi and 2883Mi in use; requests stand at 59% to 65% on each.
- The database is small: the newest production dump (2026-12-07) is 214 KB.
- The Course screen's chart style URLs are compiled into the wasm bundle
  (`crates/app/src/chart/mod.rs`) and name the production chart server.

## Decisions

### D1. Its own namespace, the same names

Staging runs in `mxstaging`, the namespace njord's and mxmariner.com's staging already run in.
Production stays in `mxmariner`. Every staging object keeps production's name
(`regatta-deployment`, `regatta-service`, `regatta-db`, …), as njord's and mxmariner.com's do in
the same two namespaces: the person deploying all three reads one idiom, and the manifest
differs in a handful of values.

- **The namespace does the isolating.** A Service selects pods in its own namespace only, so a
  staging pod labeled `app: regatta-service` cannot receive production's traffic. A pod can
  mount only its own namespace's Secrets, so staging's Deployment cannot read production's
  `regatta-db`.
- **The namespace is therefore the one value that keeps a command off production.**
  `kubectl -n mxmariner` and `kubectl -n mxstaging` reach objects of the same name. Every object
  in a rendered manifest carries its namespace, the xtask passes `-n` on every `kubectl` call
  and never relies on the context's default, and the isolation checks
  ([Design](#isolation-checks)) refuse a render that names the other namespace.
- **The namespace is shared, and it is njord's.** Regatta's manifests create no namespace, quota
  or PriorityClass; they use what njord's bootstrap made. The `ghreg` secret there serves three
  products: replacing it with a token that reads only Regatta's package stops njord's and
  mxmariner.com's pulls.
- **The quota counts Regatta's pod** (D5), and refuses any pod without a memory request and
  limit, a `kubectl run` or `kubectl debug` pod included.
- No NetworkPolicy separates the namespaces: a staging pod can open a connection to
  production's Service or to the database server. What keeps staging out of production's data is
  the database role (D2).

### D2. Where the staging database lives

Staging gets its own database, `regatta_staging`, owned by its own role, `regatta_staging`, on
the managed PostgreSQL server production uses. The data and the credentials are separate; the
CPU, disk and connection limit are shared. Staging runs the PostgreSQL version production runs,
so a schema change rehearsed there is faithful.

- `REVOKE CONNECT ON DATABASE regatta_staging FROM PUBLIC`, so `regatta_admin` cannot open it.
  `regatta` already has it revoked (step 0), so `regatta_staging` cannot open production's.
- `ALTER ROLE regatta_staging CONNECTION LIMIT 25`: a pod pools at most 10 connections, a
  rollout runs two pods for a moment, and a `psql` session fits on top. It is a cap, not a
  reservation: the server allows 97 client connections, 9 were open when measured, and the
  pools on it at their maximums already pass 97 on paper.
- Staging's pod reaches the server through `mxstaging`'s relay and production's through
  `mxmariner`'s. Both forward to the one managed server; the role and the database in the URL
  decide what a pod can read.

### D3. What data staging holds

A copy of production, loaded from a backup file by hand:
`python3 -I database/db_actions.py restore-staging`. Nothing in staging reads production's
database; the dump crosses on the operator's machine, in one direction.

- **The restore replaces the `auth` rows with staging's own admin**, in the transaction that
  loads the dump, from `REGATTA_STAGING_ADMIN_USER` and `REGATTA_STAGING_ADMIN_PASS` (the stored
  hash is `base64(sha512(password))`). Production's password hashes never reach staging, a
  staging token is worth nothing on production, and the table is never empty, so staging is
  never in bootstrap mode.
- Staging is not refreshed automatically. It is as old as its last restore, and a release that
  depends on recent data starts with `backup` and `restore-staging`.
- A destructive test costs one restore, which takes seconds at this size.
- **A schema change is rehearsed on production's own rows**: restore a fresh backup, deploy the
  build, and the upgrade step in `crates/service/src/startup.rs` runs against the data it will
  meet in production.

### D4. Who can reach staging

Staging is public, like production: the data is already public on production and the admin
routes need a token. Two things keep it from being mistaken for production, both driven by one
runtime setting so the image stays the same in both environments:

- `REGATTA_ENVIRONMENT=staging` (default `production`) makes the server render a "Staging"
  banner on every page. Staging holds real-looking races and the same screens; without the
  banner a race committee member can enter results on the wrong site.
- The same setting adds `X-Robots-Tag: noindex` to every response.

### D5. Capacity

Staging runs on the existing three nodes with production's memory request and limit
(64Mi / 256Mi), so a build that outgrows the limit is OOM-killed on staging first. It is fixed at
one replica. Its pod names the namespace's PriorityClass, `njord-staging` (-100,
`preemptionPolicy: Never`), so when a node runs short it is staging that is evicted or stays
Pending. No node is added: the pod adds 64Mi of requests to nodes with more than 900Mi really
free.

**The quota is not raised.** With Regatta's pod, `njord-memory` holds 1200Mi of its 2Gi of
requests and 2272Mi of its 4Gi of limits at rest. A rolling update runs a second Regatta pod
for a moment (64Mi, 256Mi), and the first certificate's HTTP-01 solver pod adds 64Mi of each by
cert-manager's defaults; both fit. The one combination that does not is njord's two nightly
jobs (320Mi of requests and 1.2Gi of limits while they run; neither CronJob is in the namespace
today) together with a chart server rollout and a Regatta rollout: about 4.2Gi of limits. The
pod refused is then a rollout's surge pod: the old pod keeps serving and the ReplicaSet retries.
The cure is to wait for the jobs; raising the quota is a change to njord's manifest.

## Design

### One set of manifests, two environments

`k8s_deploy/server.yaml` and `k8s_deploy/secrets.yaml` get a placeholder for everything that
differs, in the `{NAME}` form `secrets.yaml` already uses. Each environment is one value of an
`Environment` type in `crates/xtask`. Production's values are what it runs today, so moving
production onto the templates recreates nothing.

| Setting | Production | Staging |
|---|---|---|
| Namespace, on every object | `mxmariner` | `mxstaging` |
| Host | `regatta.mxmariner.com` | `staging-regatta.mxmariner.com` |
| Autoscaler replicas | 1–3 | 1–1 |
| `REGATTA_ENVIRONMENT` | `production` | `staging` |
| PriorityClass | none (no `priorityClassName` line) | `njord-staging` |
| Database, role (in the secret's URL) | `regatta`, `regatta_admin` | `regatta_staging`, `regatta_staging` |
| Database host and port (in the secret's URL) | `njord-db-relay.mxmariner.svc.cluster.local:6432` | `njord-db-relay.mxstaging.svc.cluster.local:6432` |

The relay's name follows from the namespace, so it is the environment's and not a variable.
Production's is the value its secret holds today.

Everything else is a literal, the same in both: the object names (`regatta-deployment`,
`regatta-service`, `regatta-scaler`, `regatta-cert`, the Ingress `regatta`, the secret
`regatta-db`), the pod label, the pull secret `ghreg`, the issuer, the ingress class, the
probes, the node selector, and the memory request and limit (64Mi / 256Mi).

No manifest creates a namespace, a quota or a PriorityClass: `mxmariner` and `mxstaging` exist,
and staging's quota and PriorityClass are njord's (`deploy/k8s/staging.yaml` there). One new
file and one changed script:

- `database/db_setup.sql`: one-time creation of an environment's role and database, run with
  `psql` as the managed server's admin. It takes the database, role, password and connection
  limit as `psql` variables, grants the admin membership in the new role so it can create a
  database that role owns, and revokes `CONNECT` from `PUBLIC`.
- `k8s_deploy/k8s_init.sh` takes the environment as a required first argument, and the
  namespace follows from it. It no longer creates the namespace. In `mxstaging` it is needed
  only if step 0 finds that `ghreg` cannot read Regatta's package, and then with a token that
  reads njord's and mxmariner.com's packages too.

### Environment selection in `cargo xtask`

- A global `--env <staging|production>` flag, **default `staging`**. Every task prints the
  environment and its namespace in its first line.
- The environment comes from the flag alone. No variable selects it, so a value left in a shell
  cannot redirect a deploy.
- **Every `kubectl` call carries `-n <the environment's namespace>`.** The object names are the
  same in both namespaces, so a call that fell back to the context's default namespace could
  act on the other environment.
- Secrets are read per environment, with no fallback to the unprefixed names, so a staging
  `k8s-apply-secrets` can never write production's password:

  | Staging | Production | Read by |
  |---|---|---|
  | `REGATTA_STAGING_PG_PASS` | `REGATTA_PRODUCTION_PG_PASS` | `k8s-apply-secrets`, `db_actions.py` |
  | `REGATTA_STAGING_PG_HOST`, `_PG_PORT` | `REGATTA_PRODUCTION_PG_HOST`, `_PG_PORT` | `db_actions.py` and step 4's `psql`: the managed server's endpoint, which the operator's machine can reach |
  | `REGATTA_STAGING_ADMIN_USER`, `_ADMIN_PASS` | none | `db_actions.py restore-staging` |

  The database name, the role and the relay a pod dials are the environment's and are not
  variables, so `cargo xtask` reads a password and nothing else. Both environments' `_PG_HOST`
  and `_PG_PORT` name the one managed server today. `REGATTA_PG_HOST`, `_PORT`, `_USER` and
  `_PASS` are no longer read; the xtask says so when one is set.
- `REGATTA_KUBE_CONTEXT`, optional: when set, a task that reads or changes the cluster stops
  unless `kubectl config current-context` is that context.
- **Dry run is the default.** A task that changes the registry or the cluster prints the
  commands and the rendered manifests (secrets masked) and changes nothing; a global `--execute`
  makes it act. This replaces the per-task `--dry-run`.

### Isolation checks

Run on every render, before anything is printed or applied, and in a unit test that renders
both environments and feeds each the other's values:

- Every object in a rendered manifest has a `metadata.namespace`, and it is the environment's.
  An object without one would land in the `kubectl` context's default namespace.
- A manifest rendered for one environment must not contain the other's namespace, host, relay
  or PriorityClass.
- The database secret's URL is the environment's, compared whole: its role, its relay and its
  database, with `sslmode=require`. The role and the database are checked there and not as
  words anywhere in a manifest, because production's database is named `regatta`, as the
  Ingress is in both environments.
- The Deployment starts the server as the environment (`REGATTA_ENVIRONMENT`).
- No placeholder is left unfilled.
- A server manifest whose image does not name a build (`<date>-<hash>`) is refused, `latest`
  among them.

Values are compared whole, never as substrings: `staging-regatta.mxmariner.com` contains both
`regatta.mxmariner.com` and the namespace `mxmariner`, and `regatta_staging` contains `regatta`.
A value written into a manifest as a literal where a placeholder belongs is caught here.

### Build once, promote

- **Immutable tags.** `make-img` tags the image `<UTC date>-<short git hash>`, for example
  `2026-12-10-83cc7b2`. The hash is the one the build reports as `gitHash`. A dirty tree adds
  `-dirty-` and a UTC timestamp. `:latest` is never pushed again. Since a tag now names one
  image, `imagePullPolicy` becomes `IfNotPresent`.
- **`GET /v1/api/version`**, new and public: `version`, `gitHash`, `gitBranch`, `dirty` and
  `buildDate` from `VersionInfo::CURRENT`. The contract scenario gets one step for it with every
  field volatile.
- **`deploy-server` is staging-only**: `make-img`, `pub-img`, then a release. With
  `--env production` it refuses and points at `promote`.
- **`promote`** has no build step. It reads the image `regatta-deployment` runs in `mxstaging`,
  checks that `https://staging-regatta.mxmariner.com/v1/api/version` reports that tag's git
  hash, refuses a `-dirty-` tag, and releases that image to production. `--tag <tag>` names
  another image already in the registry: a rollback. Without `--env production` it refuses.
- **A release**, the part `deploy-server` and `promote` share: apply `server.yaml` with the
  image, wait for the rollout, then wait until the environment's public `/v1/api/version`
  reports the image's git hash. That last wait also proves the Ingress and the certificate. A
  new image replaces the pods by itself; when the environment already runs the image, the
  release restarts the Deployment instead. The readiness probe on `/` already keeps a build that
  does not start from taking traffic.
- **`k8s-apply-server` and `render` never change the image.** They use the image the
  environment already runs, read from its Deployment. Otherwise
  `--env production k8s-apply-server` would put whatever commit is checked out onto production
  and bypass staging.
- **`verify`** compares `/v1/api/version` with the tag the Deployment runs, and checks that an
  admin route called with a well-formed token that expired in 2000 answers 401: a 2xx means the
  environment is in bootstrap mode. The logged-out client's `Bearer none` cannot be the probe:
  once an admin exists the server answers a bearer value it cannot parse with a 500, which the
  contract cassettes pin.
- **`k8s-delete-server` is staging-only.** It is the one task that removes an Ingress and a
  Deployment, and only the namespace separates staging's from production's of the same name;
  production's are removed by hand.

| Task | Environment | Does |
|---|---|---|
| `make-img` | none | Build `ghcr.io/manimaul/regatta:<date>-<hash>` for linux/amd64, check the architecture, print the image |
| `pub-img [--tag <tag>]` | none | Push the image `make-img` tags, or a named one |
| `render <server\|secrets>` | either | Print the rendered manifest, secrets masked |
| `k8s-apply-secrets` | either | The environment's database URL secret |
| `k8s-apply-server` | either | Render and apply, with the image the environment already runs |
| `k8s-delete-server` | staging | Delete what the server manifest creates |
| `rollout-restart` | either | Restart the Deployment and wait |
| `deploy-server` | staging | `make-img`, `pub-img`, release |
| `promote [--tag <tag>]` | production | Release the image staging runs |
| `verify` | either | Version and bootstrap-mode checks |

### `database/db_actions.py`

| Action | Target | Change |
|---|---|---|
| `backup` | production, read-only | reads `REGATTA_PRODUCTION_PG_*` |
| `restore-prod` | production | reads `REGATTA_PRODUCTION_PG_*` |
| `restore-staging` | staging | new: loads a production dump, then replaces `auth` (D3) |
| `restore-dev` | the local container | unchanged |

`restore-staging` connects as `regatta_staging` to `regatta_staging` and to nothing else. The
script reads the managed server's endpoint from `REGATTA_<ENV>_PG_HOST` and `_PG_PORT`, and
stops reading another project's variables for it.

## Steps

### 0. Measure and confirm

Read-only, from the managed server as `regatta_admin` and from the cluster. Measured on
2026-12-14.

- [x] The size of the `regatta` database: 9.4 MB (9374 kB), its largest table 448 kB.
      `regatta_staging` will be the same size.
- [x] `datacl` of `regatta`: `{=T/regatta_admin,regatta_admin=CTc/regatta_admin}`. `PUBLIC`
      holds `TEMPORARY` alone, so `CONNECT` is already revoked and production needs no change.
- [x] The server: PostgreSQL 17.11, `max_connections` 100 with 3 reserved for superusers, so 97
      for clients. 9 were open, one of them production Regatta's. Production may hold 30 (three
      pods of 10) and staging 25.
- [x] The admin that runs `db_setup.sql` is `akmadmin`: `CREATEDB` and `CREATEROLE`, not a
      superuser, and already a member of every product's role with the admin option.
- [x] The `ghreg` secret in `mxstaging` holds the registry, user and token `mxmariner`'s holds
      (compared by hash), which production's pod pulls `ghcr.io/manimaul/regatta` with today.
- [x] `njord-memory` holds 1136Mi of 2Gi requests and 2016Mi of 4Gi limits, which leaves room
      for two Regatta pods (128Mi, 512Mi). No CronJob is in the namespace and no pod there has
      restarted. The PriorityClass `njord-staging` exists (-100, `Never`).
- [x] `mxstaging`'s `njord-db-relay` is 3 of 3 ready behind its Service on port 6432.
- [ ] D1 to D5 confirmed.

### 1. Server: version route and environment setting

No cluster change. Ships to production with the first promote (step 5).

- [x] `GET /v1/api/version`, its path constant in `crates/common/src/api_paths.rs`, and a
      contract step with volatile fields (step 278).
- [x] `REGATTA_ENVIRONMENT` in `crates/service/src/config.rs`; the staging banner; the
      `X-Robots-Tag` header. The value reaches the browser the way the theme does, as an
      attribute of `<html>` (`data-environment="staging"`, absent on production), so the server
      render and hydration agree and production's markup is unchanged.
- [x] SSR tests: the banner renders for `staging` and not for `production`.
- [x] Acceptance: `cargo test --workspace`, `cargo xtask golden` and `cargo xtask contract`
      pass; the golden files are unchanged.

Two defects in the tests surfaced here and were fixed with this step, 2026-12-14:

- A bearer token's expiry was measured against the wall clock while `REGATTA_FIXED_NOW` stamped
  it, so every admin step of the contract replay had failed since 2026-11-13, 30 days after the
  recorded instant. The expiry check now uses the server's clock, which is the wall clock
  unless that test-only variable is set.
- The golden and contract harness read the exit code of the dump's `psql` before it had
  finished under podman, and the server's startup check then ran on a half-loaded database. The
  harness now reads the command's output to its end first.

### 2. `cargo xtask`: environments, immutable tags, `promote`

No cluster change.

- [x] The `Environment` type and `--env`, default `staging`; `-n` on every `kubectl` call;
      `--execute`; the per-environment variables; the old variables reported as ignored;
      `REGATTA_KUBE_CONTEXT`.
- [x] The image tag `<date>-<hash>`; `deploy-server` staging-only; `promote`; `verify`;
      `render`; `k8s-delete-server` staging-only.
- [x] The isolation checks and their unit tests.
- [x] `README.MD`, `CLAUDE.md` and the module doc of `crates/xtask/src/main.rs` in the same
      change: `deploy-server` changes meaning, so the old text becomes dangerous.

Until production's first `promote`, its Deployment runs `:latest`, which names no build, so
`--env production k8s-apply-server`, `render server` without `--tag` and `verify` refuse.

### 3. Manifests and database scripts

No cluster change: production keeps running what was applied before, until its first `promote`.

- [x] The placeholders in `k8s_deploy/server.yaml` and `secrets.yaml`, the namespace on every
      object among them; `imagePullPolicy: IfNotPresent`; `k8s_deploy/k8s_init.sh` takes the
      environment.
- [x] `database/db_setup.sql`, run once against a local PostgreSQL as a non-superuser admin
      (`CREATEDB`, `CREATEROLE`), over TLS. Afterwards neither role could connect to the other's
      database.
- [x] `db_actions.py`: `restore-staging`, the per-environment variables, and a test of the
      `auth` replacement against that local PostgreSQL with a server on it: the staging admin
      logs in; a token minted before the restore is refused; an admin row the dump brought is
      gone, and neither its login nor a token signed with its hash is accepted; a staging
      password an admin in the dump already has rolls the restore back. `restore-staging` also
      drops a dump's `OWNER TO` statements, which staging's role cannot run; `backup` writes
      none, the golden snapshot has them.
- [x] Acceptance, 2026-12-14: `cargo xtask --env production render server --tag <a new tag>`,
      piped to `kubectl -n mxmariner diff`, differs from the live objects only in the image,
      `imagePullPolicy` and the `REGATTA_ENVIRONMENT` variable. Staging's render passes
      `kubectl apply --dry-run=client --validate=strict` and names `mxmariner` nowhere but
      inside its host.

### 4. Bootstrap staging

The order matters: the database holds an admin before a pod or an Ingress exists. The namespace,
its quota, its PriorityClass and its pull secret are already there (step 0).

```shell
# Role and database, once, as the managed server's admin. REGATTA_STAGING_PG_HOST and _PG_PORT
# are the managed server's endpoint, not the relay.
psql "postgresql://akmadmin@$REGATTA_STAGING_PG_HOST:$REGATTA_STAGING_PG_PORT/defaultdb?sslmode=require" \
  -v db=regatta_staging -v role=regatta_staging -v pass="$REGATTA_STAGING_PG_PASS" \
  -v connection_limit=25 -f database/db_setup.sql

python3 -I database/db_actions.py backup            # production -> database/backup/
python3 -I database/db_actions.py restore-staging   # staging <- that dump, with staging's admin

cargo xtask --execute k8s-apply-secrets             # regatta-db in mxstaging
cargo xtask --execute deploy-server                 # build, push, apply, rollout, verify
kubectl -n mxstaging wait --for=condition=Ready certificate/regatta-cert --timeout=10m
```

The release's last wait needs the certificate; on this first deploy it may time out before
cert-manager finishes, and `cargo xtask verify` afterwards settles it. The certificate is issued
over HTTP-01, so cert-manager runs a short-lived solver pod in `mxstaging`, which the quota
counts. If the certificate stays pending, or the pod is never created, look for a quota refusal
in `kubectl -n mxstaging get events`.

- [ ] Acceptance: `https://staging-regatta.mxmariner.com/v1/api/version` reports the deployed
      hash; the page shows the banner and carries `X-Robots-Tag`; the staging admin can log in
      and a production token is refused; `cargo xtask verify` passes.
- [ ] Acceptance: `kubectl -n mxstaging get endpoints regatta-service` lists staging's pod
      alone, and `kubectl -n mxmariner get pods -l app=regatta-service` shows production's pod
      alone, with no restart.
- [ ] Acceptance: `njord-memory` reports 1200Mi of requests and 2272Mi of limits, and
      `kubectl -n mxstaging get pods` shows no restart of njord's or mxmariner.com's pods.

### 5. Move production onto the new flow

- [ ] Export the `REGATTA_PRODUCTION_PG_*` variables (the password, and the managed server's
      endpoint for `db_actions.py`); remove `REGATTA_PG_*` from the shell profile.
- [ ] `python3 -I database/db_actions.py backup`.
- [ ] `cargo xtask --env production promote`: dry run, review, then `--execute`. This is
      production's first immutable tag. `kubectl diff` of what it would apply shows the image,
      `imagePullPolicy` and `REGATTA_ENVIRONMENT`, and nothing else.
- [ ] Acceptance: both hosts report the same `gitHash`, and `regatta-deployment` runs the same
      tag in both namespaces.

### 6. Documentation

- [x] `CLAUDE.md`: the Container image and deploy section, the configuration table
      (`REGATTA_ENVIRONMENT`), the new route.
- [x] `README.MD`: Deploy to Kubernetes, and the local `podman run`, which names `:latest`.
- [x] `database/README.md`: staging's database, `restore-staging`, the variables.
- [ ] Outside this repository, what lists the tenants of `mxstaging`: the quota's comment in
      njord's `deploy/k8s/staging.yaml` gains Regatta's pod (64Mi requested, 256Mi limit), and
      the parent repository's `docs/runbook/release_web.md` gains Regatta as a sharer of the
      namespace and its package as one the `ghreg` token must read.
- [ ] Move this document to `docs/explore_implemented/` with the measurements and dates filled in.

## The release flow afterwards

```shell
cargo xtask --execute deploy-server              # staging: build, push, apply, rollout, verify
# check the change on https://staging-regatta.mxmariner.com
cargo xtask --env production promote             # dry run: shows the image and the manifests
cargo xtask --env production --execute promote
cargo xtask --env production --execute verify
```

For a build with a schema change: `backup`, `restore-staging`, then `deploy-server`, so the
upgrade step runs on production's current rows; `backup` again immediately before `promote`.
Rolling production back is `promote --tag <previous tag>`. That does not undo a schema change;
`restore-prod` from the backup taken before the promote does.

## Risks

| Risk | Mitigation |
|---|---|
| A staging build replaces production's image tag | Immutable tags, step 2, before staging exists |
| A command meant for staging reaches production's object of the same name | Every rendered object carries its namespace; the xtask passes `-n` on every `kubectl` call; the isolation checks; `--env` defaults to staging |
| Staging starts on an empty database and anyone becomes admin | The restore comes before the first deploy; `restore-staging` never leaves `auth` empty; `verify` detects bootstrap mode |
| A staging token or password hash opens production | `restore-staging` replaces the `auth` rows (D3) |
| Someone enters real results on staging | The banner (D4); staging's own admin login, which the race committee does not have |
| A stale shell variable sends a default deploy to production | The environment comes only from `--env`; the old variables are not read |
| Staging takes memory production needs | One replica, a limit, the `njord-staging` PriorityClass, the namespace's quota |
| The quota refuses a Regatta pod | The pod has a request and a limit; D5's arithmetic; a refused surge pod leaves the old pod serving |
| A new `ghreg` in `mxstaging` stops njord's and mxmariner.com's pulls | `k8s_init.sh` is not part of the bootstrap; when it is needed there, its token reads all three packages |
| Staging exhausts the managed server's connections | `CONNECTION LIMIT 25` on its role |
| Staging's data goes stale and stops predicting production | `restore-staging` is one command; the schema-change flow starts with it |

## Out of scope

- A quota, a PriorityClass or a NetworkPolicy of Regatta's own. `mxstaging`'s quota and
  PriorityClass are njord's, and nothing separates the namespaces on the network (D1).
- Running the contract scenario against staging. It needs a fresh load of the golden dump with
  an empty `auth` table, which on a public host is an open admin.
- A chart server per environment. The style URLs are compiled into the bundle; staging reads
  the production chart server, a read-only dependency, so that the image stays identical.
- Scheduled refreshes of staging's data.
- CI. Deploys stay manual through `cargo xtask`.
- The bare-metal install in `README.MD`.
