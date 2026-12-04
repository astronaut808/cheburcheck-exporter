#!/usr/bin/env bash
set -euo pipefail

image="${1:?usage: docker-smoke.sh IMAGE}"
container="cheburcheck-smoke-${GITHUB_RUN_ID:-$$}"
work_dir="$(mktemp -d)"
compose_base=(docker compose --project-name "$container" --project-directory "$work_dir"
  --env-file "$work_dir/.env" -f "$PWD/compose.yaml")
compose=("${compose_base[@]}" -f "$PWD/compose.dynamic.yaml")
export CHEBURCHECK_EXPORTER_IMAGE="$image"
unset CHEBURCHECK_API_TOKEN

cleanup() {
  status=$?
  if (( status != 0 )); then
    docker logs "$container" >&2 || true
  fi
  "${compose[@]}" down --remove-orphans >/dev/null 2>&1 || true
  rm -rf -- "$work_dir"
}
trap cleanup EXIT

sed 's|https://cheburcheck.ru|https://127.0.0.1:1|' config.example.yaml > "$work_dir/config.yaml"
grep -Fxq '  base_url: "https://127.0.0.1:1"' "$work_dir/config.yaml"
chmod 0644 "$work_dir/config.yaml"
printf 'CHEBURCHECK_API_TOKEN=synthetic-compose-token\n' > "$work_dir/.env"
"${compose_base[@]}" config | grep -E '^[[:space:]]+CHEBURCHECK_API_TOKEN: "?synthetic-compose-token"?$' >/dev/null

check_dynamic_startup() {
  local expected_log="$1" endpoint port metrics
  shift
  "$@" run --detach --no-deps --pull never \
    --env NO_PROXY=127.0.0.1 --env no_proxy=127.0.0.1 \
    --name "$container" --publish 127.0.0.1::10056 cheburcheck-exporter >/dev/null

  endpoint="$(docker port "$container" 10056/tcp)"
  port="${endpoint##*:}"
  for _ in {1..30}; do
    if curl --fail --silent --max-time 2 "http://127.0.0.1:$port/health" >/dev/null &&
      docker logs "$container" 2>&1 | grep -F "$expected_log" >/dev/null; then
      break
    fi
    sleep 1
  done
  docker logs "$container" 2>&1 | grep -F "$expected_log" >/dev/null
  curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/health" >/dev/null
  metrics="$(curl --fail --silent --show-error --max-time 5 "http://127.0.0.1:$port/metrics")"
  grep -q '^cheburcheck_target_check_success{' <<<"$metrics"
  grep -q '^cheburcheck_dynamic_check_success{.*} 0$' <<<"$metrics"
  if [[ ! -d "$work_dir/rust-licenses" ]]; then
    docker cp "$container:/usr/share/doc/cheburcheck-exporter/rust-licenses" "$work_dir/"
    test -s "$work_dir/rust-licenses/COPYRIGHT-library.html"
    grep -q $'^tokio\t' "$work_dir/rust-licenses/inventory.tsv"
    grep -q $'^ring\t' "$work_dir/rust-licenses/inventory.tsv"
    grep -q $'^querying\t' "$work_dir/rust-licenses/inventory.tsv"
  fi
  docker rm --force "$container" >/dev/null
}

check_dynamic_startup 'API credit balance refresh failed' "${compose_base[@]}"
export CHEBURCHECK_API_TOKEN_HOST_DIR="$work_dir/absent"
check_dynamic_startup 'cannot read CHEBURCHECK_API_TOKEN_FILE' "${compose[@]}"
mkdir -m 0755 "$work_dir/fifo"
mkfifo -m 0644 "$work_dir/fifo/cheburcheck_api_token"
export CHEBURCHECK_API_TOKEN_HOST_DIR="$work_dir/fifo"
check_dynamic_startup 'cannot read CHEBURCHECK_API_TOKEN_FILE' "${compose[@]}"
sed 's/interval: "6h"/interval: "5m"/' "$work_dir/config.yaml" > "$work_dir/legacy.yaml"
chmod 0644 "$work_dir/legacy.yaml"
mv "$work_dir/legacy.yaml" "$work_dir/config.yaml"
check_dynamic_startup 'dynamic interval must be at least 3h' "${compose_base[@]}"
echo "Docker smoke passed"
