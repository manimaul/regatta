# Local Dev
* `REGATTA_DB_URL=postgres://regatta_admin:mysecretpassword@localhost:5432/regatta` (the server's default)
* username = `regatta_admin`
* password = `mysecretpassword`


Rather than installing PostgreSQL on your development machine just use `podman-compose` to bring up the database running
in a container with port `5432` exposed to your host network.
```shell
podman-compose up
```

## Production and staging databases
Both are on one managed PostgreSQL server, each owned by its own role, and neither role can connect to the other's
database:

| Environment | Database | Role | Variables |
|---|---|---|---|
| production | `regatta` | `regatta_admin` | `REGATTA_PRODUCTION_PG_HOST`, `_PG_PORT`, `_PG_PASS` |
| staging | `regatta_staging` | `regatta_staging` | `REGATTA_STAGING_PG_HOST`, `_PG_PORT`, `_PG_PASS` |

`_PG_HOST` and `_PG_PORT` are the managed server's own endpoint, which this machine can reach; both environments'
name the one server today. The pods do not use them: they dial the `njord-db-relay` Service in their namespace,
which `cargo xtask k8s-apply-secrets` writes into the database secret together with the same `_PG_PASS`. The
database and role names are fixed in the scripts and in `crates/xtask/src/environment.rs`, never read from a
variable. Keep the password in `PGPASSWORD`, never in the URI.

```shell
export PGPASSWORD="$REGATTA_PRODUCTION_PG_PASS"
psql "postgresql://regatta_admin@$REGATTA_PRODUCTION_PG_HOST:$REGATTA_PRODUCTION_PG_PORT/regatta?sslmode=require"   # prod shell
export PGPASSWORD="$REGATTA_STAGING_PG_PASS"
psql "postgresql://regatta_staging@$REGATTA_STAGING_PG_HOST:$REGATTA_STAGING_PG_PORT/regatta_staging?sslmode=require"   # staging shell
```

### Creating an environment's database
Once per environment, as the managed server's admin user. `db_setup.sql` creates the role and the database it owns
and revokes `CONNECT` from `PUBLIC`; the database is left empty.
```shell
psql "postgresql://akmadmin@$REGATTA_STAGING_PG_HOST:$REGATTA_STAGING_PG_PORT/defaultdb?sslmode=require" \
  -v db=regatta_staging -v role=regatta_staging -v pass="$REGATTA_STAGING_PG_PASS" \
  -v connection_limit=25 -f database/db_setup.sql
```
**Fill it before the environment's first deploy** (`restore-staging` below): a server that starts on an empty
database treats every request as the admin.

## Backup and restore
`db_actions.py` does all four. Dev uses `docker-compose.yaml`'s defaults. Dumps land in `database/backup/`
(gitignored) as `prod_dump_<stamp>.sql`, and `prod_current.sql` always points at the newest.
```shell
python3 -I database/db_actions.py backup                 # prod    -> database/backup/prod_dump_<stamp>.sql
python3 -I database/db_actions.py restore-prod --yes     # prod    <- prod_current.sql (takes a fresh backup first)
python3 -I database/db_actions.py restore-staging        # staging <- prod_current.sql, under staging's own admin
python3 -I database/db_actions.py restore-dev            # dev     <- prod_current.sql
python3 -I database/db_actions.py restore-dev --dump database/backup/prod_dump_<stamp>.sql
```
A restore replaces everything in the `public` schema with the dump in one transaction, so the
database is never seen half-restored and a failure leaves it as it was. It drops and recreates the
schema when the role may, and otherwise empties it object by object: on the managed server a new
database's `public` schema belongs to the server's superuser, not to the database's owner. `restore-prod` refuses
without `--yes`; `--no-backup` skips the backup it otherwise takes before writing. The dev container
is PostgreSQL 16 and the managed server 17, so the restore strips the `SET transaction_timeout`
a newer `pg_dump` emits.

`restore-staging` is how staging gets its data: a copy of production, as old as the dump it was given. In the
same transaction it replaces every row of `auth` with one admin, from `REGATTA_STAGING_ADMIN_USER` and
`REGATTA_STAGING_ADMIN_PASS`. Production's password hashes never reach staging, a token from one site is refused
by the other, and staging is never left without an admin. It refuses a staging password that an admin in the dump
already has, and it drops a dump's `OWNER TO` statements, so staging's role owns everything it loads. A release
with a schema change starts with `backup` and `restore-staging`, so the upgrade step runs against production's
own rows first.

## Fix ORC wind bands
Makes every race's ORC wind bands follow its PHRF B factor with the 5-Band Windward/Leeward option,
through the REST API (R4b in `docs/explore_unimplemented/orc_series_standings.md`). Dry run by
default; back up first, then `--apply` with the admin bearer token from "Copy auth token" on the
web home page (`--token` or `REGATTA_TOKEN`, prompted otherwise).
```shell
python3 -I database/fix_orc_bands.py                                # report
python3 -I database/fix_orc_bands.py --apply --token <pasted token> # write
REGATTA_TOKEN=<pasted token> python3 -I database/fix_orc_bands.py --base-url https://host --apply
```

# Scripts
* `fix_orc_bands.py` — make every race's ORC wind bands follow its PHRF B factor (REST API, dry run by default).
* `orc_backfill.py` — resolve the ORC file id (certificate link) of stored certificates still on ORC's active list (REST API, dry run by default): `python3 -I database/orc_backfill.py --apply --token <token>`.
* `audit_scoring.py`, `scrub_dump.py` — golden regression helpers for `crates/scoring/tests/golden/`, see `CLAUDE.md`.
* `db_actions.py` — back up production; restore production, staging or the dev database from a backup (above).
* `db_setup.sql` — create an environment's role and database, once (above).
