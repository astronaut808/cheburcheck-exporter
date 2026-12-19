#!/usr/bin/env bash
set -euo pipefail

version_tag="${1:?usage: publish-image.sh TAG}"
owner=$(printf '%s' "$GITHUB_REPOSITORY_OWNER" | tr '[:upper:]' '[:lower:]')
image="ghcr.io/$owner/cheburcheck-exporter"
sha=$(git rev-parse HEAD)

# Also recognize legacy single-platform tags when choosing latest.
inspect_version() {
  local ref="$image:$1" digest
  if digest=$(docker buildx imagetools inspect "$ref" --format '{{.Manifest.Digest}}' 2>&1); then
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || return 2
    printf '%s\n' "$digest"
  elif [[ "$digest" == "ERROR: $ref: not found" ]]; then
    return 1
  else
    printf '%s\n' "$digest" >&2
    return 2
  fi
}

verify_index() {
  local index="$1" arch child
  jq -e '([.manifests[].platform | .os + "/" + .architecture] | sort)
         == ["linux/amd64", "linux/arm64"]' <<<"$index" >/dev/null
  for arch in amd64 arm64; do
    child=$(jq -er --arg arch "$arch" '.manifests[] | select(.platform.architecture == $arch) | .digest' <<<"$index")
    [[ "$child" =~ ^sha256:[0-9a-f]{64}$ ]]
    docker buildx imagetools inspect "$image@$child" --format '{{json .Image}}' |
      jq -e --arg arch "$arch" --arg sha "$sha" '
        .os == "linux" and .architecture == $arch and
        .config.Labels["org.opencontainers.image.revision"] == $sha' >/dev/null
  done
}

if digest=$(inspect_version "$version_tag"); then
  echo "Reusing the published image for $version_tag"
else
  [[ "$?" == 1 ]] || exit 1
  sources=()
  for arch in amd64 arm64; do
    local_ref="cheburcheck-exporter:ci-$arch"
    ref="$image:$sha-$arch"
    docker image inspect "$local_ref" | jq -e --arg arch "$arch" --arg sha "$sha" '
      .[0] | .Os == "linux" and .Architecture == $arch and
      .Config.Labels["org.opencontainers.image.revision"] == $sha' >/dev/null
    docker tag "$local_ref" "$ref"
    docker push --platform "linux/$arch" "$ref"
    child=$(inspect_version "$sha-$arch")
    # Image IDs vary by Docker storage backend. Compare the uncompressed layers.
    layers=$(docker image inspect "$local_ref" --format '{{json .RootFS.Layers}}')
    docker buildx imagetools inspect "$image@$child" --format '{{json .Image}}' |
      jq -e --argjson layers "$layers" '.rootfs.diff_ids == $layers' >/dev/null
    sources+=("$image@$child")
  done
  preview=$(docker buildx imagetools create --dry-run "${sources[@]}")
  verify_index "$preview"
  docker buildx imagetools create --tag "$image:$version_tag" "${sources[@]}"
  digest=$(inspect_version "$version_tag")
fi

index=$(docker buildx imagetools inspect "$image@$digest" --raw)
verify_index "$index"

# Stable publications are serialized. Ignore newer Git tags with no published image.
aliases=("$sha")
tags=$(git tag --merged refs/remotes/origin/master --sort=-version:refname)
while IFS= read -r tag; do
  if [[ "$tag" == "$version_tag" ]]; then
    aliases+=(latest)
    break
  fi
  [[ "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || continue
  if inspect_version "$tag" >/dev/null; then
    break
  elif [[ "$?" != 1 ]]; then
    exit 1
  fi
done <<< "$tags"

for alias in "${aliases[@]}"; do
  docker buildx imagetools create --prefer-index=false --tag "$image:$alias" "$image@$digest"
  [[ "$(inspect_version "$alias")" == "$digest" ]]
done
printf 'image=%s@%s\n' "$image" "$digest" >> "$GITHUB_OUTPUT"
