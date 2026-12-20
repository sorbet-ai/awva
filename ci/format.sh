#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "format": clang-format 15 (tools/format.sh --check) on the sources it covers; the ci/ files
# shared with the other repositories, ioquay's at ci/common.pin (common_check).
# Usage: ci/format.sh        CLANG_FORMAT: the clang-format 15 to run (default clang-format-15)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
export CLANG_FORMAT="${CLANG_FORMAT:-clang-format-15}"
need "$CLANG_FORMAT" grep
"$CLANG_FORMAT" --version
tools/format.sh --check
common_check
