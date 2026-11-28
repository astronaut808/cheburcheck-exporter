#!/usr/bin/env bash
set -euo pipefail

image="${1:?usage: docker-smoke.sh IMAGE}"
container="cheburcheck-smoke-${GITHUB_RUN_ID:-$$}"
work_dir="$(mktemp -d)"
compose=(docker compose --project-name "$container" --project-directory "$work_dir"
  -f "$PWD/compose.yaml" -f "$PWD/compose.dynamic.yaml")
export CHEBURCHECK_EXPORTER_IMAGE="$image"

cleanup() {
  status=$?
  if (( status != 0 )); then
    docker logs "$container" >&2 || true
  fi
  "${compose[@]}" down --remove-orphans >/dev/null 2>&1 || true
  rm -rf -- "$work_dir"
}
trap cleanup EXIT

sed 's/^  enabled: false$/  enabled: true/' config.example.yaml > "$work_dir/config.yaml"
chmod 0644 "$work_dir/config.yaml"

check_unavailable_token() {
  local endpoint port metrics
  export CHEBURCHECK_API_TOKEN_HOST_DIR="$1"
  "${compose[@]}" run --detach --no-deps --pull never \
    --name "$container" --publish 127.0.0.1::10056 cheburcheck-exporter >/dev/null

  endpoint="$(docker port "$container" 10056/tcp)"
  port="${endpoint##*:}"
  for _ in {1..30}; do
    if curl --fail --silent --max-time 2 "http://127.0.0.1:$port/health" >/dev/null &&
      docker logs "$container" 2>&1 | grep -F 'cannot read CHEBURCHECK_API_TOKEN_FILE' >/dev/null; then
      break
    fi
    sleep 1
  done
  docker logs "$container" 2>&1 | grep -F 'cannot read CHEBURCHECK_API_TOKEN_FILE' >/dev/null
  curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/health" >/dev/null
  metrics="$(curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/metrics")"
  grep -q '^cheburcheck_target_check_success{' <<<"$metrics"
  grep -q '^cheburcheck_dynamic_check_success{.*} 0$' <<<"$metrics"
  docker rm --force "$container" >/dev/null
}

check_unavailable_token "$work_dir/absent"
mkdir -m 0755 "$work_dir/fifo"
mkfifo -m 0644 "$work_dir/fifo/cheburcheck_api_token"
check_unavailable_token "$work_dir/fifo"
echo "Docker smoke passed"
