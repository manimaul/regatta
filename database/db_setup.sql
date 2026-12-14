-- One-time setup of an environment's database and role on the managed PostgreSQL server.
--
-- Nothing in the regatta server creates its role or its database: the startup check assumes both
-- exist. Run this once per environment, by hand, as the managed server's admin user (akmadmin).
-- The same server holds production's `regatta` database and other projects' databases; this
-- script touches none of them. For staging:
--
--   psql "postgresql://akmadmin@$REGATTA_STAGING_PG_HOST:$REGATTA_STAGING_PG_PORT/defaultdb?sslmode=require" \
--     -v db=regatta_staging -v role=regatta_staging -v pass="$REGATTA_STAGING_PG_PASS" \
--     -v connection_limit=25 -f database/db_setup.sql
--
--   db                 the database to create
--   role               the role to create: it owns the database, and the server connects as it
--   pass               the role's password, passed as a variable so it is not written here
--   connection_limit   optional: the most connections the role may hold (default: no limit)
--
-- The database and the role are the ones `cargo xtask k8s-apply-secrets` writes into the
-- environment's `regatta-db` secret (crates/xtask/src/environment.rs): regatta_staging for both in
-- staging. The host and port are the managed server's own endpoint, not the relay the secret
-- names, which only pods can reach.
--
-- Staging's limit of 25 holds two pods' pools of 10 (a rollout runs two for a moment) and a psql
-- session, and keeps staging from taking the connections production needs: the managed server
-- allows 97 client connections in all.
--
-- The database is left empty. `python3 -I database/db_actions.py restore-staging` fills it, and
-- must run before the environment's first deploy: a server that starts on an empty database
-- treats every request as the admin.
--
-- Production's database, `regatta`, exists, is owned by `regatta_admin`, and already refuses
-- CONNECT to PUBLIC. It was not created by this script and needs nothing from it.

\set ON_ERROR_STOP on

\if :{?db}
\else
  \warn 'db is not set: pass -v db=<database>'
  DO $$ BEGIN RAISE EXCEPTION 'db_setup.sql: a required variable is not set'; END $$;
\endif
\if :{?role}
\else
  \warn 'role is not set: pass -v role=<role>'
  DO $$ BEGIN RAISE EXCEPTION 'db_setup.sql: a required variable is not set'; END $$;
\endif
\if :{?pass}
\else
  \warn 'pass is not set: pass -v pass=<password>'
  DO $$ BEGIN RAISE EXCEPTION 'db_setup.sql: a required variable is not set'; END $$;
\endif
\if :{?connection_limit}
\else
  \set connection_limit -1
\endif

-- A dedicated role per environment, so that neither environment's database URL can open the
-- other's database.
CREATE ROLE :"role" LOGIN PASSWORD :'pass' CONNECTION LIMIT :connection_limit;

-- The admin user is not a superuser on the managed server. Membership in the new role lets it
-- create a database that role owns, and connect to it once PUBLIC cannot.
GRANT :"role" TO CURRENT_USER;

CREATE DATABASE :"db" OWNER :"role";

-- PostgreSQL lets every role connect to every database unless this is revoked. Afterwards only
-- the owner, and the members of the owner role, can.
REVOKE CONNECT ON DATABASE :"db" FROM PUBLIC;

-- Verify. `access` must not hold an entry that starts with `=c` or `=Tc` (CONNECT for PUBLIC).
SELECT datname AS database, pg_get_userbyid(datdba) AS owner, datacl AS access
  FROM pg_database WHERE datname = :'db';
SELECT rolname AS role, rolconnlimit AS connection_limit FROM pg_roles WHERE rolname = :'role';
