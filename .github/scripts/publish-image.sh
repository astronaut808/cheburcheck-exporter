#!/usr/bin/env bash
set -euo pipefail

channel="${1:?usage: publish-image.sh TAG}"
owner=$(printf '%s' "$GITHUB_REPOSITORY_OWNER" | tr '[:upper:]' '[:lower:]')
image="ghcr.io/$owner/cheburcheck-exporter"
sha=$(git rev-parse HEAD)

push_image() {
  docker tag cheburcheck-exporter:ci "$image:$1"
  docker push "$image:$1"
}

if [[ "$GITHUB_REF_TYPE" != tag ]]; then
  push_image "$sha"
  push_image "$channel"
  exit 0
fi

# Only a confirmed missing manifest permits creating a version tag.
inspect_version() {
  local ref="$image:$1" details
  if details=$(docker buildx imagetools inspect "$ref" \
    --format '{{ .Manifest.Digest }} {{ index .Image.Config.Labels "org.opencontainers.image.revision" }}' 2>&1); then
    printf '%s\n' "$details"
  elif [[ "$details" == "ERROR: $ref: not found" ]]; then
    return 1
  else
    printf '%s\n' "$details" >&2
    return 2
  fi
}

if details=$(inspect_version "$channel"); then
  echo "Reusing the published image for $channel"
else
  [[ "$?" == 1 ]] || exit 1
  push_image "$channel"
  details=$(inspect_version "$channel")
fi

read -r digest revision <<< "$details"
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ && "$revision" == "$sha" ]] || {
  printf 'Image %s does not match commit %s\n' "$channel" "$sha" >&2
  exit 1
}

# Stable publications are serialized. Ignore newer Git tags with no published image.
aliases=(--tag "$image:$sha")
tags=$(git tag --merged refs/remotes/origin/master --sort=-version:refname)
while IFS= read -r tag; do
  if [[ "$tag" == "$channel" ]]; then
    aliases+=(--tag "$image:latest")
    break
  fi
  [[ "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || continue
  if inspect_version "$tag" >/dev/null; then
    break
  elif [[ "$?" != 1 ]]; then
    exit 1
  fi
done <<< "$tags"

docker buildx imagetools create --prefer-index=false "${aliases[@]}" "$image@$digest"
printf 'image=%s@%s\n' "$image" "$digest" >> "$GITHUB_OUTPUT"
