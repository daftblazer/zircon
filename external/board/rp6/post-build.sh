#!/bin/sh
# The RP6's firmware into the system; it isn't ours, so it lies outside the repository (SHARD_FW, see the Makefile).
set -e
to=$1/lib/firmware/qcom/sm8550/retroidpocket/rp6
mkdir -p "$to"
for f in adsp.mbn adsp_dtb.mbn adspr.jsn adsps.jsn adspua.jsn battmgr.jsn; do
	[ -s "$SHARD_FW/$f" ] || { echo "firmware missing: $f (looked in SHARD_FW)" >&2; exit 1; }
	cp "$SHARD_FW/$f" "$to/"
done
