#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Runs every job of .github/workflows/ci.yml on the commit checked out here, before a push: the
# same ci/<job>.sh scripts GitHub runs, each job in a clean clone of the commit of its own, all at
# once (ci/local_lib.sh: the run's folders, the slots, the Mac, the machine's queue; any number of
# runs at once).
#   Linux jobs     in Docker on this machine (ci/linux.Dockerfile: the ubuntu-22.04 runner's OS
#                  and tool versions; ci/plugins-linux.Dockerfile: the ubuntu-24.04 runner's with
#                  what the plugins job installs), each on its lane's 4 CPUs ($CI_DOCKER_ARGS)
#   Windows jobs   on this machine, when it is Windows (Git Bash, as on the runner)
#   macOS jobs     on this machine when it is a Mac, else on the Mac named by `git config ci.mac`
# The plugins jobs (plugins-*: ci/plugins.sh) and the app's (app-*: ci/app.sh) run as on GitHub:
# when the commit changes what they are built from since origin/main (ci/changes.sh), or when named.
# A slot keeps the builds (the app's cargo target too) and the plugins' dependencies (the
# submodules are checked out by fetch_deps.sh), so later builds are incremental.
#
# SIGNING=true signs the plugins' and the app's jobs' builds (plugins-*, app-*: tools/sign.sh) with
# the credentials from fnox (the profile `git config ci.fnox-profile`, default "signing"; the Mac's
# jobs get them on ssh's stdin, read by `read`, never on a command line or in a file); the other jobs
# run unsigned.
# Usage: ci/local.sh [--fresh] [--affected [<base>] | <job>...]
#   jobs: format test-ubuntu sanitizers rust test-windows test-macos plugins-linux plugins-windows
#         plugins-macos app-linux app-windows app-macos (default: all of them; the plugins and app
#         jobs when ci/changes.sh says so)
#   --affected: the jobs whose inputs the commit changes since <base> (default: main's upstream;
#         the plugins and app jobs: ci/changes.sh <base>), for iterating; a full run before a push
# Exit status: 0 when every job passed.
set -euo pipefail
# shellcheck source=ci/local_lib.sh
. "$(dirname "$0")/local_lib.sh"
# (longest first: the queue's order in a run; ci_job is called in this order)
all="app-linux sanitizers plugins-linux test-ubuntu app-windows plugins-macos plugins-windows rust test-windows app-macos test-macos format"
default="format test-ubuntu sanitizers rust test-windows test-macos"
if [ "$(cd "$(dirname "$0")/.." && ci/changes.sh 2> /dev/null)" = plugins=true ]; then
  default="$default plugins-linux plugins-windows plugins-macos app-linux app-windows app-macos"
fi
keep="/build /plugins/build /plugins/deps /target"
light="format"
# shellcheck disable=SC2329 # run by ci_affected
ci_changed() { # <job> <base>: the commit changes what the job builds, checks or runs since <base>
  local base=(ci/lib.sh ci/common.sh)
  case "$1" in
  format) ci_diff "$2" dsp sdk component examples tools/harness/harness_util.h .clang-format tools/format.sh ci/format.sh "${base[@]}" ci/common.pin ci/local_lib.sh ;;
  rust) ci_diff "$2" rust host presets component rust-toolchain.toml ci/rust.sh ci/linux.Dockerfile "${base[@]}" \
    ci/changes.sh ci/changes_test.py Cargo.toml '*/Cargo.toml' ;; # (awva-sdk links host)
  plugins-* | app-*) [ "$(ci/changes.sh "$2" 2> /dev/null)" = plugins=true ] ;;
  *) # test-*, sanitizers: the SDK (its programs link host), the engines, the component, the examples, the docs it checks
    ci_diff "$2" . ':!plugins' ':!app' ':!Cargo.toml' ':!Cargo.lock' ':!ci' ':!.github' ||
      ci_diff "$2" ci/test.sh ci/sanitizers.sh ci/linux.Dockerfile "${base[@]}" ;;
  esac
}
signing="${SIGNING:-false}"
unset SIGNING
ci_init "$all" "$default" "$@"

fnox_profile="$(git config --get ci.fnox-profile || echo signing)"
if [ "$signing" = true ]; then
  # shellcheck source=/dev/null # (this PC's fnox: the age key unlocked for each call)
  . "$HOME/.config/fnox/fnox.bash"
fi
# shellcheck disable=SC2329 # run by ci_job
signed() { # <job> <command...>: the plugins' and the app's jobs with SIGNING and the credentials from fnox, when asked
  local j="$1"
  shift
  case "$signing:$j" in
  true:app-* | true:plugins-*) fnox -P "$fnox_profile" --no-defaults exec -- env SIGNING=true "$@" ;;
  *) "$@" ;;
  esac
}
# shellcheck disable=SC2329 # run by ci_mac (ci/local_lib.sh)
ci_mac_stdin() { # <job>: the Mac's credentials (tools/sign.sh), each line read by `read`, never run
  # shellcheck disable=SC2016 # (expanded on the Mac)
  echo 'while IFS= read -r l && [ "$l" != __end__ ]; do export "${l?}"; done'
  case "$signing:$1" in
  true:app-* | true:plugins-*)
    # shellcheck disable=SC2016 # fnox's bash's
    fnox -P "$fnox_profile" --no-defaults exec -- bash -c 'for v in "$@"; do printf "%s=%s\n" "$v" "${!v:-}"; done' _ \
      MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD MACOS_SIGNING_IDENTITY MACOS_NOTARY_APPLE_ID \
      MACOS_NOTARY_TEAM_ID MACOS_NOTARY_PASSWORD
    echo SIGNING=true
    ;;
  esac
  echo __end__
}

image_of() { echo "$name-ci-$1:$(git rev-parse "$commit:ci/$2" | cut -c1-12)"; } # <tag> <Dockerfile>
image="$(image_of linux linux.Dockerfile)"
plugins_image="$(image_of plugins-linux plugins-linux.Dockerfile)"
build_image() { # <image> <Dockerfile>
  docker image inspect "$1" > /dev/null 2>&1 && return 0
  echo "  building the Linux image $1 ($logs/image-${1%%:*}.log)"
  git show "$commit:ci/$2" | docker build -t "$1" - > "$logs/image-${1%%:*}.log" 2>&1 || true
}
# shellcheck disable=SC2329 # run by ci_job
linux_job() { # <script> <image> [docker run options...]: the script in the image, on the slot (here), on the lane's CPUs
  local script="$1" img="$2" user=()
  shift 2
  docker image inspect "$img" > /dev/null 2>&1 ||
    { echo "the image $img did not build: see $logs/image-${img%%:*}.log" >&2; return 1; }
  [ "$os" != linux ] || user=(--user "$(id -u):$(id -g)" -e HOME=/tmp)
  # shellcheck disable=SC2086 # (its label and its lane's CPUs, split on spaces)
  MSYS_NO_PATHCONV=1 docker run --rm $CI_DOCKER_ARGS -e JOBS -e CI=true \
    "${user[@]+"${user[@]}"}" "$@" -v "$(pwd -W 2> /dev/null || pwd):/src" -w /src "$img" "$script"
}

# (each group after its Linux image; in each, ci_job in the order of $all)
if ci_wants plugins-linux || ci_wants app-linux; then
  (
    build_image "$plugins_image" plugins-linux.Dockerfile
    # (the downloads kept between runs in volumes: cargo's registry and git checkouts)
    cargo_volumes=(-v "$name-ci-cargo:/opt/cargo/registry" -v "$name-ci-cargo-git:/opt/cargo/git")
    ci_job app-linux linux linux_job ci/app.sh "$plugins_image" "${cargo_volumes[@]}"
    ci_job plugins-linux linux linux_job ci/plugins.sh "$plugins_image" "${cargo_volumes[@]}"
    wait
  ) &
fi
if ci_wants format || ci_wants test-ubuntu || ci_wants sanitizers || ci_wants rust; then
  (
    build_image "$image" linux.Dockerfile
    ci_job sanitizers linux linux_job ci/sanitizers.sh "$image"
    ci_job test-ubuntu linux linux_job ci/test.sh "$image"
    ci_job rust linux linux_job ci/rust.sh "$image"
    ci_job format linux linux_job ci/format.sh "$image"
    wait
  ) &
fi
ci_job app-windows windows signed app-windows bash ci/app.sh
ci_job plugins-macos mac bash ci/plugins.sh
ci_job plugins-windows windows signed plugins-windows bash ci/plugins.sh
ci_job test-windows windows bash ci/test.sh
ci_job app-macos mac bash ci/app.sh
ci_job test-macos mac bash ci/test.sh
wait
ci_summary
