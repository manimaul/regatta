#!/usr/bin/env python3
"""Back up and restore the regatta databases: production, staging and the local dev container.

    python3 -I database/db_actions.py backup                    # prod    -> database/backup/prod_dump_<stamp>.sql
    python3 -I database/db_actions.py restore-prod --yes        # prod    <- database/backup/prod_current.sql
    python3 -I database/db_actions.py restore-staging           # staging <- database/backup/prod_current.sql
    python3 -I database/db_actions.py restore-dev               # dev     <- database/backup/prod_current.sql
    python3 -I database/db_actions.py restore-dev --dump database/backup/prod_dump_....sql

Production and staging are two databases on one managed PostgreSQL server, each owned by its own
role and reached directly over TLS as that role:

    environment   database          role
    production    regatta           regatta_admin
    staging       regatta_staging   regatta_staging

The names are fixed here, as they are in `cargo xtask` (crates/xtask/src/environment.rs), so no
variable can point an action at the other environment's database. Dev is the podman `postgres:16`
container from `database/docker-compose.yaml`, published on localhost:5432.

Read from the environment, each environment's under its own prefix and with no fallback:
  REGATTA_PRODUCTION_PG_HOST, REGATTA_PRODUCTION_PG_PORT   the managed server's endpoint
  REGATTA_PRODUCTION_PG_PASS                               the password of regatta_admin
  REGATTA_STAGING_PG_HOST, REGATTA_STAGING_PG_PORT         the managed server's endpoint
  REGATTA_STAGING_PG_PASS                                  the password of regatta_staging
  REGATTA_STAGING_ADMIN_USER, REGATTA_STAGING_ADMIN_PASS   the site admin `restore-staging` creates
The endpoint is the managed server's own, which this machine can reach. It is not the in-cluster
relay the pods dial. Dev uses the compose file's defaults (regatta_admin / mysecretpassword).

Passwords go to psql and pg_dump through PGPASSWORD, never on a command line or inside a URI, so
they show up in neither `ps` nor the shell history.

A restore replaces everything in the `public` schema with the dump in one transaction: the
database is never seen half-restored, and a failure leaves it as it was. A role that may drop the
schema (it owns the database and, since PostgreSQL 15, `public` belongs to `pg_database_owner`)
drops and recreates it. A managed server may create `public` owned by its own superuser instead;
the role then drops each object in the schema and keeps the schema. `restore-prod` refuses without
--yes and takes a fresh backup first (unless --no-backup), so the state being replaced is always on
disk.

`restore-staging` loads a production dump and, in the same transaction, replaces every row of
`auth` with one admin of staging's own. Production's password hashes never reach staging, a token
issued by one site is refused by the other, and the table is never empty: a server whose `auth`
table is empty treats every request as the admin. It refuses a staging password that an admin in
the dump already has.
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

PROD_DB = "regatta"
PROD_ROLE = "regatta_admin"
STAGING_DB = "regatta_staging"
STAGING_ROLE = "regatta_staging"
DEV_DB = "regatta"
BACKUP_DIR = Path(__file__).resolve().parent / "backup"
CURRENT_LINK = "prod_current.sql"
COMPLETION_MARKER = "PostgreSQL database dump complete"

DEV_HOST = "localhost"
DEV_PORT = "5432"
DEV_USER = "regatta_admin"
DEV_PASS = "mysecretpassword"


class Fail(Exception):
    pass


def log(msg: str) -> None:
    print(msg, flush=True)


def run(cmd: list[str], *, env: dict[str, str] | None = None, stdin=None, input: str | None = None) -> str:
    full_env = dict(os.environ)
    if env:
        full_env.update(env)
    proc = subprocess.run(cmd, env=full_env, stdin=stdin, input=input, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode != 0:
        raise Fail(f"{cmd[0]} failed ({proc.returncode}):\n{proc.stderr.strip()}")
    if proc.stderr.strip():
        log(proc.stderr.rstrip())
    return proc.stdout


# ---------------------------------------------------------------- credentials

def require_env(name: str) -> str:
    value = os.environ.get(name)
    if not value:
        raise Fail(f"{name} is not set")
    return value


# ---------------------------------------------------------------- connections

class Conn:
    def __init__(self, label: str, host: str, port: str, user: str, password: str, database: str,
                 ssl: bool) -> None:
        self.label = label
        self.host = host
        self.port = port
        self.user = user
        self.password = password
        self.database = database
        self.ssl = ssl

    def __str__(self) -> str:
        return f"{self.label} ({self.user}@{self.host}:{self.port}/{self.database})"

    def _env(self) -> dict[str, str]:
        env = {"PGPASSWORD": self.password, "PGCONNECT_TIMEOUT": "20"}
        if self.ssl:
            env["PGSSLMODE"] = "require"
        return env

    def _conn_args(self) -> list[str]:
        return ["-h", self.host, "-p", self.port, "-U", self.user, "-d", self.database]

    def psql(self, args: list[str], *, stdin=None, input: str | None = None) -> str:
        cmd = ["psql", "-X", "-q", "-At", "-v", "ON_ERROR_STOP=1"] + self._conn_args() + args
        return run(cmd, env=self._env(), stdin=stdin, input=input)

    def sql(self, sql: str) -> str:
        # Through stdin, not -c, so several statements run in one session.
        return self.psql(["-f", "-"], input=sql)

    def pg_dump(self, out: Path) -> None:
        cmd = ["pg_dump", "--no-owner", "--no-privileges", "--no-tablespaces",
               "--encoding=UTF8", "--format=plain"] + self._conn_args()
        with out.open("w") as f:
            proc = subprocess.run(cmd, env={**os.environ, **self._env()}, stdout=f,
                                  stderr=subprocess.PIPE, text=True)
        if proc.returncode != 0:
            out.unlink(missing_ok=True)
            raise Fail(f"pg_dump failed ({proc.returncode}):\n{proc.stderr.strip()}")

    def check(self) -> None:
        try:
            version = self.sql("select version();").strip()
        except Fail as e:
            hint = ""
            if self.label == "dev":
                hint = "\nIs the dev database up? `cd database && podman-compose up`"
            raise Fail(f"cannot connect to {self}:\n{e}{hint}")
        # The server's own word for where this session landed, before anything is written there.
        database, user = self.sql("select current_database(), current_user;").strip().split("|")
        if (database, user) != (self.database, self.user):
            raise Fail(f"{self} answered as {user} in {database}")
        log(f"{self.label}: {version.split(',')[0]}")


def prod() -> Conn:
    return Conn("prod", require_env("REGATTA_PRODUCTION_PG_HOST"), require_env("REGATTA_PRODUCTION_PG_PORT"),
                PROD_ROLE, require_env("REGATTA_PRODUCTION_PG_PASS"), PROD_DB, ssl=True)


def staging() -> Conn:
    return Conn("staging", require_env("REGATTA_STAGING_PG_HOST"), require_env("REGATTA_STAGING_PG_PORT"),
                STAGING_ROLE, require_env("REGATTA_STAGING_PG_PASS"), STAGING_DB, ssl=True)


def dev(host: str, port: str) -> Conn:
    return Conn("dev", host, port, DEV_USER, DEV_PASS, DEV_DB, ssl=False)


# ---------------------------------------------------------------- actions

def backup(conn: Conn) -> Path:
    BACKUP_DIR.mkdir(exist_ok=True)
    stamp = dt.datetime.now().strftime("%Y-%m-%d_%H_%M_%S")
    path = BACKUP_DIR / f"prod_dump_{stamp}.sql"
    log(f"dumping {conn} -> {path}")
    conn.pg_dump(path)
    tail = path.read_text()[-400:]
    if COMPLETION_MARKER not in tail:
        path.unlink(missing_ok=True)
        raise Fail(f"{path.name} does not end with pg_dump's completion marker; the stream was cut")
    link = BACKUP_DIR / CURRENT_LINK
    link.unlink(missing_ok=True)
    link.symlink_to(path.name)
    log(f"  {path.stat().st_size:,} bytes; {CURRENT_LINK} -> {path.name}")
    return path


def resolve_dump(arg: Path | None) -> Path:
    path = arg if arg else BACKUP_DIR / CURRENT_LINK
    if not path.exists():
        raise Fail(f"{path} does not exist" + ("" if arg else "; run `backup` first or pass --dump"))
    text = path.read_text()
    if COMPLETION_MARKER not in text[-400:]:
        raise Fail(f"{path} does not end with pg_dump's completion marker; refusing to restore a cut dump")
    return path.resolve()


# Settings a newer pg_dump emits that an older server rejects (pg_dump 17+ writes
# `SET transaction_timeout`, which PostgreSQL 16, the dev container, does not know). Dropping them
# restores the server's defaults, which is what they are set to anyway.
UNPORTABLE_SET = re.compile(r"^SET transaction_timeout = .*$", re.M)


# A dump taken without --no-owner hands each object to the role that owned it in the source
# database. `backup` writes none of these; an older dump may.
OWNER_STATEMENT = re.compile(r"^ALTER [^;\n]+ OWNER TO [^;\n]+;$", re.M)


# Statements of a dump that only the owner of the `public` schema may run.
SCHEMA_STATEMENT = re.compile(r"^(?:CREATE SCHEMA public|COMMENT ON SCHEMA public IS [^\n]*);$", re.M)

# Whether this session's role may drop the `public` schema: it owns it, is a member of its owner,
# or is a superuser.
OWNS_PUBLIC = "select pg_has_role(current_user, nspowner, 'USAGE') from pg_namespace where nspname = 'public';"

# Drops everything in the `public` schema and leaves the schema itself, for a role that may not
# drop it. A managed server creates a database's `public` schema owned by its own superuser, not by
# the database's owner. The statements are collected before any runs, because a cascade removes
# objects a later one names. Anything left over (an object kind not listed here, or one that
# belongs to another role) raises, which rolls the restore back.
EMPTY_PUBLIC = """
DO $empty_public$
DECLARE
    statements text[];
    statement text;
    remaining bigint;
BEGIN
    SELECT array_agg(s.statement ORDER BY s.ord) INTO statements FROM (
        SELECT format('DROP %s IF EXISTS %I.%I CASCADE',
                      CASE c.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW'
                                     WHEN 'S' THEN 'SEQUENCE' WHEN 'f' THEN 'FOREIGN TABLE'
                                     WHEN 'c' THEN 'TYPE' ELSE 'TABLE' END,
                      'public', c.relname) AS statement,
               CASE c.relkind WHEN 'c' THEN 3 ELSE 1 END AS ord
        FROM pg_catalog.pg_class c
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'f', 'c')
        UNION ALL
        SELECT format('DROP %s IF EXISTS %I.%I(%s) CASCADE',
                      CASE p.prokind WHEN 'p' THEN 'PROCEDURE' WHEN 'a' THEN 'AGGREGATE' ELSE 'FUNCTION' END,
                      'public', p.proname, pg_catalog.pg_get_function_identity_arguments(p.oid)), 2
        FROM pg_catalog.pg_proc p
        WHERE p.pronamespace = 'public'::regnamespace
        UNION ALL
        SELECT format('DROP %s IF EXISTS %I.%I CASCADE',
                      CASE t.typtype WHEN 'd' THEN 'DOMAIN' ELSE 'TYPE' END, 'public', t.typname), 3
        FROM pg_catalog.pg_type t
        WHERE t.typnamespace = 'public'::regnamespace AND t.typtype IN ('d', 'e', 'r')
    ) s;
    IF statements IS NOT NULL THEN
        FOREACH statement IN ARRAY statements LOOP
            EXECUTE statement;
        END LOOP;
    END IF;
    SELECT (SELECT count(*) FROM pg_catalog.pg_class WHERE relnamespace = 'public'::regnamespace)
         + (SELECT count(*) FROM pg_catalog.pg_proc WHERE pronamespace = 'public'::regnamespace)
         + (SELECT count(*) FROM pg_catalog.pg_type WHERE typnamespace = 'public'::regnamespace)
      INTO remaining;
    IF remaining > 0 THEN
        RAISE EXCEPTION 'the public schema still holds % object(s) after emptying it', remaining;
    END IF;
END
$empty_public$;
"""


def restore(conn: Conn, dump_path: Path, after: str = "", keep_owners: bool = True) -> None:
    """Replaces the contents of the database's `public` schema with the dump, then runs `after`, in one transaction.

    A role that may drop the schema drops and recreates it; any other role empties it and loads
    the dump into the schema that is there. With `keep_owners` false the dump's ownership
    statements are dropped, and every object belongs to the role that loads it.
    """
    text = UNPORTABLE_SET.sub("", dump_path.read_text())
    if not keep_owners:
        text = OWNER_STATEMENT.sub("", text)
    if conn.sql(OWNS_PUBLIC).strip() == "t":
        # pg_dump omits the pinned public schema unless its owner or ACL changed; recreate it
        # ourselves only when the dump does not.
        recreate = "" if re.search(r"^CREATE SCHEMA public;", text, re.M) else "CREATE SCHEMA public;\n"
        clear = "DROP SCHEMA public CASCADE;\n" + recreate
    else:
        log(f"  {conn.user} does not own the public schema: emptying it instead of dropping it")
        text = SCHEMA_STATEMENT.sub("", text)
        clear = EMPTY_PUBLIC
    script = "SET client_min_messages = warning;\n" + clear + text + after
    log(f"restoring {dump_path.name} into {conn} (single transaction)")
    conn.psql(["--single-transaction", "-f", "-"], input=script)
    tables = conn.sql("select count(*) from pg_tables where schemaname = 'public';").strip()
    version = conn.sql("select value from metadata where name = 'version';").strip()
    log(f"  restore complete: {tables} tables, metadata.version = {version}")


def stored_hash(password: str) -> str:
    """The `auth.hash` of a password: base64 of its SHA-512, what the site stores when an admin is created."""
    return base64.b64encode(hashlib.sha512(password.encode()).digest()).decode()


def sql_literal(value: str) -> str:
    return "'" + value.replace("'", "''") + "'"


def replace_admins_sql(user_name: str, password: str) -> str:
    """SQL that replaces every row of `auth` with one admin, for the end of a restore's transaction.

    It raises, which rolls the whole restore back, when an admin the dump brought already has this
    password: the two sites would then accept each other's logins. Names are schema-qualified
    because a pg_dump script empties `search_path`.
    """
    if not 1 <= len(user_name) <= 128:
        raise Fail("the staging admin's user name must be 1 to 128 characters")
    new_hash = sql_literal(stored_hash(password))
    return f"""
SET standard_conforming_strings = on;
DO $staging_admin$
BEGIN
    IF EXISTS (SELECT 1 FROM public.auth WHERE hash = {new_hash}) THEN
        RAISE EXCEPTION 'REGATTA_STAGING_ADMIN_PASS is the password of an admin in the dump; staging needs its own';
    END IF;
END
$staging_admin$;
DELETE FROM public.auth;
INSERT INTO public.auth (hash, user_name) VALUES ({new_hash}, {sql_literal(user_name)});
"""


def restore_staging(conn: Conn, dump_path: Path) -> None:
    if (conn.database, conn.user) != (STAGING_DB, STAGING_ROLE) or conn.database == PROD_DB:
        raise Fail(f"restore-staging writes to {STAGING_DB} as {STAGING_ROLE} and nowhere else, not to {conn}")
    user_name = require_env("REGATTA_STAGING_ADMIN_USER")
    password = require_env("REGATTA_STAGING_ADMIN_PASS")
    # Staging's role owns what it loads: it is not a member of production's role and cannot hand
    # an object to it.
    restore(conn, dump_path, after=replace_admins_sql(user_name, password), keep_owners=False)
    admins = conn.sql("select user_name from auth order by id;").splitlines()
    if admins != [user_name]:
        raise Fail(f"{conn} holds the admins {admins}, expected only {user_name!r}")
    log(f"  the only admin of {conn.label} is {user_name!r}")


# ---------------------------------------------------------------- main

def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="action", required=True)

    sub.add_parser("backup", help="dump production to database/backup/ and repoint prod_current.sql")

    rp = sub.add_parser("restore-prod", help="replace production with a dump (backs up first)")
    rp.add_argument("--dump", type=Path, help=f"dump to restore (default: backup/{CURRENT_LINK})")
    rp.add_argument("--yes", action="store_true", help="really replace the production database")
    rp.add_argument("--no-backup", action="store_true", help="skip the fresh backup taken before restoring")

    rs = sub.add_parser("restore-staging",
                        help="replace staging with a production dump, under staging's own site admin")
    rs.add_argument("--dump", type=Path, help=f"dump to restore (default: backup/{CURRENT_LINK})")

    rd = sub.add_parser("restore-dev", help="replace the local dev database with a dump")
    rd.add_argument("--dump", type=Path, help=f"dump to restore (default: backup/{CURRENT_LINK})")
    rd.add_argument("--dev-host", default=DEV_HOST)
    rd.add_argument("--dev-port", default=DEV_PORT)

    args = p.parse_args()
    try:
        if args.action == "backup":
            conn = prod()
            conn.check()
            backup(conn)
        elif args.action == "restore-prod":
            dump_path = resolve_dump(args.dump)
            conn = prod()
            if not args.yes:
                raise Fail(f"this replaces {conn} with {dump_path.name}; re-run with --yes")
            conn.check()
            if not args.no_backup:
                backup(conn)
            restore(conn, dump_path)
        elif args.action == "restore-staging":
            dump_path = resolve_dump(args.dump)
            conn = staging()
            conn.check()
            restore_staging(conn, dump_path)
        elif args.action == "restore-dev":
            dump_path = resolve_dump(args.dump)
            conn = dev(args.dev_host, args.dev_port)
            conn.check()
            restore(conn, dump_path)
        return 0
    except Fail as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
