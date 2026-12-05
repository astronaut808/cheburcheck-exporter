#!/usr/bin/env bash
set -euo pipefail

work_dir=$(mktemp -d)
trap 'rm -rf -- "$work_dir"' EXIT
bin_dir="$RUNNER_TEMP/cheburcheck-audit-bin"
mkdir -p "$bin_dir"
cd "$work_dir"

download() {
  local url="$1" sha="$2" asset="${1##*/}"
  curl --fail --silent --show-error --location --retry 2 --max-time 60 -o "$asset" "$url"
  printf '%s  %s\n' "$sha" "$asset" | sha256sum --check --strict
}

download 'https://github.com/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz' \
  '8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8'
tar -xzf actionlint_1.7.12_linux_amd64.tar.gz actionlint
install -m 0755 actionlint "$bin_dir/actionlint"

download 'https://github.com/koalaman/shellcheck/releases/download/v0.11.0/shellcheck-v0.11.0.linux.x86_64.tar.xz' \
  '8c3be12b05d5c177a04c29e3c78ce89ac86f1595681cab149b65b97c4e227198'
tar -xJf shellcheck-v0.11.0.linux.x86_64.tar.xz shellcheck-v0.11.0/shellcheck
install -m 0755 shellcheck-v0.11.0/shellcheck "$bin_dir/shellcheck"

download 'https://github.com/hadolint/hadolint/releases/download/v2.15.1/hadolint-linux-x86_64' \
  'c7187db94eeeeca956519a6af171adc31453941a1e777961f6e680f697c8c507'
install -m 0755 hadolint-linux-x86_64 "$bin_dir/hadolint"

download 'https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz' \
  '551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb'
tar -xzf gitleaks_8.30.1_linux_x64.tar.gz gitleaks
install -m 0755 gitleaks "$bin_dir/gitleaks"

pipx install zizmor==1.33.1
printf '%s\n' "$bin_dir" >> "$GITHUB_PATH"
