#!/usr/bin/env bash
#
# The ghcr.io pull secret (`ghreg`) of one environment's namespace, and the registry login.
#
#   k8s_deploy/k8s_init.sh <staging|production> k8s_ghcr
#   k8s_deploy/k8s_init.sh <staging|production> docker_login
#
# The environment is required and comes first, because the secret has the same name in both
# namespaces: nothing but the namespace tells production's from staging's. Reads GH_USER, GH_TOKEN
# and GH_EMAIL.
#
# The namespaces exist and are not created here. `mxstaging` is njord's, and its `ghreg` also pulls
# njord's and mxmariner.com's images: replacing it there needs a token that reads all three
# packages, or those pods stop pulling.

set -euo pipefail

usage() {
  cat <<'EOF'
usage: k8s_init.sh <staging|production> <command>

commands:
  k8s_ghcr      Replace the ghcr.io pull secret (ghreg) in the environment's namespace
  docker_login  Log docker in to ghcr.io
  print_token   Print the GitHub user, token and email this script would use
  help          Print this help

Reads GH_USER, GH_TOKEN and GH_EMAIL. In staging the secret is shared: mxstaging's ghreg also
pulls njord's and mxmariner.com's images, so the token must read all three packages.
EOF
}

case "${1:-}" in
  staging) NAMESPACE=mxstaging ;;
  production) NAMESPACE=mxmariner ;;
  help | -h | --help)
    usage
    exit 0
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
ENVIRONMENT=$1

k8s_ghcr() {
  : "${GH_USER:?GH_USER is not set}" "${GH_TOKEN:?GH_TOKEN is not set}" "${GH_EMAIL:?GH_EMAIL is not set}"
  if [ -n "${REGATTA_KUBE_CONTEXT:-}" ] && [ "$(kubectl config current-context)" != "$REGATTA_KUBE_CONTEXT" ]; then
    echo "the kubectl context is $(kubectl config current-context), but REGATTA_KUBE_CONTEXT is $REGATTA_KUBE_CONTEXT" >&2
    exit 1
  fi
  echo "environment: $ENVIRONMENT (namespace $NAMESPACE)"
  if [ "$ENVIRONMENT" = staging ]; then
    echo "note: $NAMESPACE's ghreg also pulls njord's and mxmariner.com's images; this token must read all three packages"
  fi
  kubectl delete secret --namespace "$NAMESPACE" ghreg --ignore-not-found
  kubectl create secret --namespace "$NAMESPACE" docker-registry ghreg \
    --docker-server=ghcr.io --docker-username="$GH_USER" --docker-password="$GH_TOKEN" --docker-email="$GH_EMAIL"
}

print_token() {
  echo "user = ${GH_USER:-}"
  echo "token = ${GH_TOKEN:-}"
  echo "email = ${GH_EMAIL:-}"
}

docker_login() {
  : "${GH_USER:?GH_USER is not set}" "${GH_TOKEN:?GH_TOKEN is not set}"
  echo "$GH_TOKEN" | docker login ghcr.io -u "$GH_USER" --password-stdin
}

case "${2:-}" in
  k8s_ghcr) k8s_ghcr ;;
  print_token) print_token ;;
  docker_login) docker_login ;;
  help) usage ;;
  *)
    usage >&2
    exit 2
    ;;
esac
