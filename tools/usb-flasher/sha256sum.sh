#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
exec /bin/busybox sha256sum "$@"
