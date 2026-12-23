# shellcheck shell=sh
set -eu
ctl loader "$(cat /inputs/reg)" "$(cat /inputs/key)"
