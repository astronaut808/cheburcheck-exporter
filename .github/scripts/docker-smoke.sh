#!/usr/bin/env bash
set -euo pipefail

image="${1:?usage: docker-smoke.sh IMAGE}"
container="cheburcheck-smoke-${GITHUB_RUN_ID:-$$}"

cleanup() {
  status=$?
  if (( status != 0 )); then
    docker logs "$container" >&2 || true
  fi
  docker rm --force "$container" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker run --detach \
  --name "$container" \
  --publish 127.0.0.1::10056 \
  --volume "$PWD/config.example.yaml:/etc/cheburcheck-exporter/config.yaml:ro" \
  "$image" >/dev/null

endpoint="$(docker port "$container" 10056/tcp)"
port="${endpoint##*:}"
for _ in {1..30}; do
  if curl --fail --silent --max-time 2 "http://127.0.0.1:$port/health" >/dev/null; then
    break
  fi
  sleep 1
done

curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/health" >/dev/null
metrics="$(curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/metrics")"
grep -q '^cheburcheck_target_check_success{' <<<"$metrics"
echo "Docker smoke passed"
