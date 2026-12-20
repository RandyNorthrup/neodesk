#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Run CI's container jobs here on the current commit: their pinned image, their environment and their own steps, in
# order, each job (and each combination of its matrix) in a fresh container, one after another. The steps are read
# from .github/workflows/ci.yml and run as written (each with the shell it names); the checkout step is the current
# commit, and artifacts pass from job to job through a folder here.
#
#   ci-in-container.sh                       every container job
#   ci-in-container.sh JOB [NAME=VALUE...]   one job (one matrix combination: tests shard=2)
#   ci-in-container.sh JOB [...] -- STEP...  that job, stopping after the last step named
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
workflow="$root/.github/workflows/ci.yml"
image=$(sed -n 's/^ *image: *//p' "$workflow" | head -n1)
options=$(sed -n 's/^ *options: *//p' "$workflow" | head -n1) # the containers' own options
work=$(mktemp -d)
mkdir "$work/artifacts"
trap 'rm -rf "$work"' EXIT
git -C "$root" archive --format=tar --prefix=checkout/ -o "$work/checkout.tar" HEAD
cp "$workflow" "$work/ci.yml"
cp "$root/packaging/run_workflow_job.py" "$work/"

# One container: Python and PyYAML for the runner, then the runner's arguments. Files it leaves in the artifacts
# folder go back to whoever ran this, or the trap above could not remove them.
in_container() {
	# shellcheck disable=SC2086 # the options are words, as the runner passes them to docker create
	docker run --rm $options -e HOST_IDS="$(id -u):$(id -g)" -v "$work:/build:ro" -v "$work/artifacts:/artifacts" \
		"$image" bash -euo pipefail -c '
		trap "chown -R $HOST_IDS /artifacts" EXIT
		pacman -Syu --noconfirm --needed python python-yaml >/dev/null  # a full upgrade: Arch has no partial ones
		python /build/run_workflow_job.py /build/ci.yml "$@"
	' bash "$@"
}

run_job() { # JOB [NAME=VALUE...] [-- STEP...]
	local job=$1 matrix=() stop=()
	shift
	while (($#)) && [[ $1 != -- ]]; do
		matrix+=(--matrix "$1")
		shift
	done
	(($#)) && shift && stop=("$@")
	echo "::job:: $job ${matrix[*]}"
	in_container "${matrix[@]}" "$job" /build/checkout.tar "${stop[@]}"
}

if (($#)); then
	run_job "$@"
else
	mapfile -t jobs < <(in_container --plan)
	for line in "${jobs[@]}"; do
		read -ra words <<<"$line"
		run_job "${words[@]}"
	done
fi
