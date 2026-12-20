#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Runs every job of .github/workflows/ci.yml on the commit checked out here, before a push: the
# same ci/<job>.sh scripts GitHub runs, each job in a clean clone of the commit of its own.
#   Linux jobs     in Docker on this machine (ci/linux.Dockerfile: the ubuntu-22.04 runner's OS
#                  and tool versions; ci/plugins-linux.Dockerfile: the ubuntu-24.04 runner's with
#                  what the plugins job installs), each on 4 CPUs of its own (--cpuset-cpus)
#   Windows jobs   on this machine, when it is Windows (Git Bash, as on the runner)
#   macOS jobs     on this machine when it is a Mac, else on the Mac named by `git config ci.mac`
#                  (an ssh host): the commit goes there with git push (to a bare repository in
#                  ~/ci-work there, or `git config ci.mac-work`), never as a copy of files
# The plugins jobs (plugins-*: ci/plugins.sh) and the app's (app-*: ci/app.sh) run as on GitHub:
# when the commit changes what they are built from since origin/main (ci/changes.sh), or when named.
# Every job builds and tests with JOBS=4; all of them run at once. The clones are in
# `git config ci.work` (default ~/.cache/ci-work)/<repo>/<job>, kept between runs with their builds
# and the plugins' dependencies (later builds are incremental; --fresh removes them). Logs:
# <ci.work>/logs/<repo>-<commit>/. Uncommitted changes are not in the run (it says so).
#
# SIGNING=true signs the app's jobs' builds (app-windows, app-macos: app/tools/sign.sh) with the
# credentials from fnox (the profile `git config ci.fnox-profile`, default "signing"; the Mac's job
# gets them on ssh's stdin, never on a command line or in a file); the other jobs run unsigned.
# Usage: ci/local.sh [--fresh] [<job>...]
#   jobs: format test-ubuntu sanitizers rust test-windows test-macos plugins-linux plugins-windows
#         plugins-macos app-linux app-windows app-macos (default: all of them; the plugins and app
#         jobs when ci/changes.sh says so)
# Exit status: 0 when every job passed.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
url="$(git remote get-url origin 2> /dev/null || echo "$root")"
name="$(basename "${url%.git}")"
commit="$(git rev-parse HEAD)"
fresh=0
if [ "${1:-}" = --fresh ]; then fresh=1; shift; fi
all=(format test-ubuntu sanitizers rust test-windows test-macos plugins-linux plugins-windows plugins-macos app-linux app-windows app-macos)
want=("$@")
if [ ${#want[@]} -eq 0 ]; then
  want=(format test-ubuntu sanitizers rust test-windows test-macos)
  if [ "$(ci/changes.sh 2> /dev/null)" = plugins=true ]; then
    want+=(plugins-linux plugins-windows plugins-macos app-linux app-windows app-macos)
  fi
fi
for j in "${want[@]}"; do
  case " ${all[*]} " in *" $j "*) ;; *) echo "ci/local.sh: no job $j (jobs: ${all[*]})" >&2; exit 2 ;; esac
done
wants() { case " ${want[*]} " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

signing="${SIGNING:-false}"
unset SIGNING
fnox_profile="$(git config --get ci.fnox-profile || echo signing)"
# the Mac's credentials (app/tools/sign.sh; Windows' come through fnox exec as they are)
sign_vars_macos=(MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD MACOS_SIGNING_IDENTITY MACOS_NOTARY_APPLE_ID MACOS_NOTARY_TEAM_ID MACOS_NOTARY_PASSWORD)
if [ "$signing" = true ]; then
  # shellcheck source=/dev/null # (this PC's fnox: the age key unlocked for each call)
  . "$HOME/.config/fnox/fnox.bash"
fi
# shellcheck disable=SC2329 # run by the jobs
signed() { # <job> <command...>: the app's jobs with SIGNING and the credentials from fnox, when asked
  local j="$1"
  shift
  case "$signing:$j" in
  true:app-*) fnox -P "$fnox_profile" --no-defaults exec -- env SIGNING=true "$@" ;;
  *) "$@" ;;
  esac
}
# shellcheck disable=SC2329 # run by mac_job
sign_lines() { # <job>: the Mac's credentials as NAME=value lines then __end__, for ssh's stdin
  case "$signing:$1" in
  true:app-*)
    fnox -P "$fnox_profile" --no-defaults exec -- bash -c 'for v in "$@"; do printf "%s=%s\n" "$v" "${!v:-}"; done' _ "${sign_vars_macos[@]}"
    echo SIGNING=true
    ;;
  esac
  echo __end__
}

work="$(git config --get ci.work || echo "$HOME/.cache/ci-work")"
# (two runs at once, e.g. two branches' agents, each with its own ci.work and ci.mac-work: one run's
# checkout and clean in a clone would pull the files from under the other's build)
mac_work="$(git config --get ci.mac-work || echo ci-work)"
clones="$work/$name"
logs="$work/logs/$name-${commit:0:12}"
mkdir -p "$logs" "$clones"
rm -f "$logs"/*.status
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "ci/local.sh: uncommitted changes are not in this run (it tests ${commit:0:12})" >&2
fi
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) os=windows ;; Darwin) os=macos ;; *) os=linux ;; esac
ssh_cmd="$(command -v ssh || true)" # Git Bash: Windows' OpenSSH (its agent holds the keys)
image_of() { echo "$name-ci-$1:$(git rev-parse "$commit:ci/$2" | cut -c1-12)"; } # <tag> <Dockerfile>
image="$(image_of linux linux.Dockerfile)"
plugins_image="$(image_of plugins-linux plugins-linux.Dockerfile)"
# what a clone keeps between runs (unless --fresh): the builds (the app's cargo target), the plugins'
# dependencies (the submodules are checked out by plugins/fetch_deps.sh)
keep_paths=(/build /plugins/build /plugins/deps /app/target)

# shellcheck disable=SC2329 # run by the jobs
# sync_clone <dir>: <dir> a clean checkout of the commit (a clone of this checkout); the builds stay
# unless --fresh
sync_clone() {
  local c="$1" keep=() p
  if [ "$fresh" = 0 ]; then for p in "${keep_paths[@]}"; do keep+=(-e "$p"); done; fi
  [ -d "$c/.git" ] || git clone --quiet --no-checkout "$root" "$c"
  git -C "$c" config core.autocrlf false
  git -C "$c" fetch --quiet --force "$root" "$commit"
  git -C "$c" checkout --quiet --force --detach "$commit"
  git -C "$c" clean -ffdxq "${keep[@]+"${keep[@]}"}"
}

# job <name> <command...>: runs it, its output in <logs>/<name>.log, its result and time in
# <logs>/<name>.status
job() {
  local j="$1" t0 rc=0
  shift
  wants "$j" || return 0
  t0=$(date +%s)
  echo "  $j: started ($logs/$j.log)"
  "$@" > "$logs/$j.log" 2>&1 || rc=$?
  echo "$rc $(($(date +%s) - t0))" > "$logs/$j.status"
  if [ "$rc" = 0 ]; then echo "  $j: passed"; else echo "  $j: FAILED (exit $rc)"; fi
}

# shellcheck disable=SC2329 # run by job
native_job() { # <job> <script>: the script in the job's clone, here
  sync_clone "$clones/$1"
  (cd "$clones/$1" && JOBS=4 signed "$1" bash "$2")
}

# shellcheck disable=SC2329 # run by job
linux_job() { # <job> <script> <cpus> <image> [docker run options...]: the script in the job's clone, in the image
  local c="$clones/$1" script="$2" cpus="$3" img="$4" path user=()
  shift 4
  sync_clone "$c"
  docker image inspect "$img" > /dev/null 2>&1 ||
    { echo "the image $img did not build: see $logs/image-${img%%:*}.log" >&2; return 1; }
  path="$(cd "$c" && { pwd -W 2> /dev/null || pwd; })"
  [ "$os" != linux ] || user=(--user "$(id -u):$(id -g)" -e HOME=/tmp)
  MSYS_NO_PATHCONV=1 docker run --rm --cpuset-cpus="$cpus" -e JOBS=4 -e CI=true \
    "${user[@]+"${user[@]}"}" "$@" -v "$path:/src" -w /src "$img" "$script"
}

# shellcheck disable=SC2329 # run by job
mac_job() { # <job> <script>: here on a Mac, else on ci.mac over ssh
  local j="$1" script="$2" mac excl="" p
  if [ "$os" = macos ]; then
    native_job "$j" "$script"
    return
  fi
  mac="$(git -C "$root" config --get ci.mac)" ||
    { echo "no Mac: set one with git config ci.mac <ssh host>" >&2; return 2; }
  if [ "$fresh" = 0 ]; then for p in "${keep_paths[@]}"; do excl="$excl -e $p"; done; fi
  "$ssh_cmd" -o BatchMode=yes "$mac" "mkdir -p $mac_work/$name && { [ -d $mac_work/$name.git ] || git init --quiet --bare $mac_work/$name.git; }"
  GIT_SSH_COMMAND="$ssh_cmd" git -C "$root" push --quiet --force "$mac:$mac_work/$name.git" "$commit:refs/heads/ci-$j"
  # shellcheck disable=SC2087 # expanded here on purpose (the names), the rest quoted for the Mac
  { cat << 'END'
while IFS= read -r l && [ "$l" != __end__ ]; do export "${l?}"; done
END
    sign_lines "$j"
    cat << END
set -euo pipefail
# Homebrew's tools, Rust (rustup)
export PATH="\$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:\$PATH" JOBS=4
cd $mac_work/$name
[ -d "$j/.git" ] || git clone --quiet --no-checkout ../$name.git "$j"
cd "$j"
git fetch --quiet --force origin ci-$j
git checkout --quiet --force --detach "$commit"
git clean -ffdxq$excl
$script
END
  } | "$ssh_cmd" -o BatchMode=yes "$mac" bash -s
}

echo "ci/local.sh: ${commit:0:12} in $clones (jobs: ${want[*]})"
t_start=$(date +%s)
build_image() { # <image> <Dockerfile>
  docker image inspect "$1" > /dev/null 2>&1 && return 0
  echo "  building the Linux image $1 ($logs/image-${1%%:*}.log)"
  git show "$commit:ci/$2" | docker build -t "$1" - > "$logs/image-${1%%:*}.log" 2>&1 || true
}
if wants format || wants test-ubuntu || wants sanitizers || wants rust; then
  (
    build_image "$image" linux.Dockerfile
    job format linux_job format ci/format.sh 0-3 "$image" &
    job test-ubuntu linux_job test-ubuntu ci/test.sh 4-7 "$image" &
    job sanitizers linux_job sanitizers ci/sanitizers.sh 8-11 "$image" &
    job rust linux_job rust ci/rust.sh 16-19 "$image" &
    wait
  ) &
fi
if wants plugins-linux || wants app-linux; then
  (
    build_image "$plugins_image" plugins-linux.Dockerfile
    # (the downloads kept between runs in volumes: cargo's registry and git checkouts)
    cargo_volumes=(-v "$name-ci-cargo:/opt/cargo/registry" -v "$name-ci-cargo-git:/opt/cargo/git")
    job plugins-linux linux_job plugins-linux ci/plugins.sh 12-15 "$plugins_image" "${cargo_volumes[@]}" &
    job app-linux linux_job app-linux ci/app.sh 20-23 "$plugins_image" "${cargo_volumes[@]}" &
    wait
  ) &
fi
for j in test-windows plugins-windows app-windows; do
  case "$j" in test-windows) s=ci/test.sh ;; plugins-windows) s=ci/plugins.sh ;; *) s=ci/app.sh ;; esac
  if [ "$os" = windows ]; then
    job "$j" native_job "$j" "$s" &
  elif wants "$j"; then
    echo "no Windows here: $j not run" > "$logs/$j.log"
    echo "2 0" > "$logs/$j.status"
  fi
done
job test-macos mac_job test-macos ci/test.sh &
job plugins-macos mac_job plugins-macos ci/plugins.sh &
job app-macos mac_job app-macos ci/app.sh &
wait

echo
printf '%-16s %-7s %s\n' job result time
failed=0
for j in "${all[@]}"; do
  wants "$j" || continue
  read -r rc secs < "$logs/$j.status" || { rc=1 secs=0; }
  if [ "$rc" = 0 ]; then r=passed; else r=FAILED; failed=1; fi
  printf '%-16s %-7s %dm%02ds\n' "$j" "$r" $((secs / 60)) $((secs % 60))
done
total=$(($(date +%s) - t_start))
echo "${commit:0:12}: $([ $failed = 0 ] && echo 'every job passed' || echo 'FAILED') in $((total / 60))m$((total % 60))s; logs in $logs"
exit "$failed"
