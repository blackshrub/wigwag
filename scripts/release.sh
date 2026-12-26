#!/bin/sh
# Makes what people download, for Intel, AMD and ARM: the program files, and one Docker image for all of them.
#   scripts/release.sh            builds everything and tries it, publishes nothing
#   scripts/release.sh publish    then pushes the image and makes the release on GitHub, for the commit you are on
# Needs cargo-zigbuild with zig, Docker, and for publishing gh. OUT is a folder with a few hundred MB of room.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd)
image=ghcr.io/blackshrub/wigwag
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=${OUT:-$root/target/release-files}
target=${CARGO_TARGET_DIR:-$root/target}
[ "${1:-}" != publish ] || [ -z "$(git status --porcelain)" ] || { echo "Commit first, a release is made from a commit." >&2; exit 1; }

# Programs that run on every Linux since 2019: Debian 10, Ubuntu 20.04, Red Hat 8. Both at once, because the last step of each
# is mostly one thread.
export RUSTFLAGS="-C force-unwind-tables=no"
if [ ! -f web/dist/index.html ] || [ -n "$(find web/src web/public web/index.html web/package.json -newer web/dist/index.html)" ]; then
  (cd web && npx --yes pnpm@12.23.0 install --frozen-lockfile --silent && npx pnpm@12.23.0 run --silent build)
fi
make() {
  CARGO_TARGET_DIR="$target/$2" cargo zigbuild --release --quiet --target "$1-unknown-linux-gnu.2.28" \
    --config 'profile.release.lto="thin"' --config 'profile.release.codegen-units=16' || return 1
  mkdir -p "$out/$2/etc/ssl/certs" && cp "$target/$2/$1-unknown-linux-gnu/release/wigwag" "$out/$2/wigwag"
  cp /etc/ssl/certs/ca-certificates.crt "$out/$2/etc/ssl/certs/"
}
make x86_64 amd64 & intel=$!
make aarch64 arm64 & arm=$!
wait $intel
wait $arm

files=""
for kind in amd64 arm64; do
  name="wigwag-$version-linux-$kind"
  rm -rf "${out:?}/$name" && mkdir "$out/$name" && cp "$out/$kind/wigwag" LICENSE README.md "$out/$name/"
  tar -C "$out" --owner=0 --group=0 --sort=name -czf "$out/$name.tar.gz" "$name"
  files="$files $name.tar.gz"
  # The folder takes the place of the stage that compiles, so the image holds the very same program.
  docker buildx build --quiet --provenance=false --platform "linux/$kind" --build-context "build=$out/$kind" --load -t "wigwag-try:$kind" . >/dev/null
done
# shellcheck disable=SC2086
(cd "$out" && sha256sum $files >SHA256SUMS && cat SHA256SUMS)

# The image has to start as a stranger would start it, and answer.
if [ "$(uname -m)" = x86_64 ]; then own=amd64; else own=arm64; fi
box=$(docker run --detach --rm --publish 127.0.0.1::3000 "wigwag-try:$own" --demo)
trap 'docker rm --force "$box" >/dev/null 2>&1 || true' EXIT
at=$(docker port "$box" 3000)
for _ in 1 2 3 4 5 6 7 8 9 10; do curl -sf -o /dev/null "http://$at/health" && break; sleep 0.5; done
curl -sf "http://$at/health" >/dev/null && echo "The image answers on http://$at"
docker exec "$box" sh -c 'test -s /data/api-key && ffmpeg -version | head -1'

[ "${1:-}" = publish ] || exit 0
gh auth token | docker login ghcr.io --username blackshrub --password-stdin >/dev/null
for kind in amd64 arm64; do
  docker tag "wigwag-try:$kind" "$image:$version-$kind" && docker push --quiet "$image:$version-$kind"
done
docker buildx imagetools create --tag "$image:$version" --tag "$image:latest" "$image:$version-amd64" "$image:$version-arm64"
docker logout ghcr.io >/dev/null
# shellcheck disable=SC2086
(cd "$out" && gh release create "v$version" $files SHA256SUMS --repo blackshrub/wigwag --target "$(git -C "$root" rev-parse HEAD)" \
  --title "Wigwag $version" --notes-file "$root/docs/releases/$version.md")
