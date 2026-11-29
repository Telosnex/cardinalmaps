#!/bin/sh
# Downloads gtfsrt.io's daily vehicle-positions Parquet files for one feed.
#
# Usage:
#   fetch-gtfsrt-io.sh <feed-url> <first-day> <last-day> <out-dir>
#
# Days are YYYY-MM-DD (UTC, as gtfsrt.io partitions them). Each day lands in
# <out-dir>/<day>.parquet; days already downloaded are skipped, and days the archive
# doesn't have (HTTP 404) are reported and skipped. Downloads go to a temporary name first,
# so an interrupted run never leaves a truncated file behind.
#
# Example (King County Metro):
#   fetch-gtfsrt-io.sh https://s3.amazonaws.com/kcm-alerts-realtime-prod/vehiclepositions.pb \
#     2026-09-15 2026-11-22 data/kcm/vehicle_positions
set -eu

if [ "$#" -ne 4 ]; then
	echo "usage: $0 <feed-url> <first-day> <last-day> <out-dir>" >&2
	exit 2
fi
feed="$1"
day="$2"
last="$3"
out="$4"
mkdir -p "$out"

# gtfsrt.io keys feeds by the URL-safe base64 of the feed URL, without padding.
key="$(printf '%s' "$feed" | base64 -w0 | tr '+/' '-_' | tr -d '=')"

missing=0
while [ "$(date -u -d "$day" +%s)" -le "$(date -u -d "$last" +%s)" ]; do
	dest="$out/$day.parquet"
	if [ -s "$dest" ]; then
		day="$(date -u -d "$day + 1 day" +%F)"
		continue
	fi
	url="http://parquet.gtfsrt.io/vehicle_positions/date=$day/base64url=$key/data.parquet"
	status="$(curl -sS -m 600 --retry 3 -o "$dest.part" -w '%{http_code}' "$url")"
	case "$status" in
	200)
		mv "$dest.part" "$dest"
		echo "$day ok $(stat -c %s "$dest") bytes"
		;;
	404)
		rm -f "$dest.part"
		echo "$day missing"
		missing=$((missing + 1))
		;;
	*)
		rm -f "$dest.part"
		echo "$day failed: HTTP $status" >&2
		exit 1
		;;
	esac
	day="$(date -u -d "$day + 1 day" +%F)"
done
echo "done; $missing day(s) missing from the archive"
