#!/bin/sh
# Lists the OSM ways where buses can run apart from general traffic: designated bus or HOV
# lanes, busways, and bus-only roads. Bus speeds there say little about cars, so `ratios`
# marks those edges rather than counting them as observations.
#
# Usage:
#   bus-lane-ways.sh <extract.osm.pbf> <out.txt>
#
# Writes "<way id> <direction>" per line, the direction being forward or backward (relative to
# the way's node order) for a lane on one side only, or both. Needs osmium-tool.
set -eu

if [ "$#" -ne 2 ]; then
	echo "usage: $0 <extract.osm.pbf> <out.txt>" >&2
	exit 2
fi
pbf="$1"
out="$2"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# A coarse filter by key; values are checked below.
osmium tags-filter --overwrite -o "$tmp/candidates.osm.pbf" "$pbf" \
	w/bus:lanes w/bus:lanes:forward w/bus:lanes:backward \
	w/psv:lanes w/psv:lanes:forward w/psv:lanes:backward \
	w/hov:lanes w/hov:lanes:forward w/hov:lanes:backward \
	w/lanes:bus w/lanes:psv w/busway w/highway=busway w/hov w/bus w/psv
osmium cat -f opl "$tmp/candidates.osm.pbf" | awk '
	# The direction a key with a :forward or :backward suffix applies to, or both.
	function side(k) {
		if (k ~ /:forward$/) return "forward"
		if (k ~ /:backward$/) return "backward"
		return "both"
	}
	{
		id = substr($1, 2)
		tags = ""
		for (i = 2; i <= NF; i++) if (substr($i, 1, 1) == "T") tags = substr($i, 2)
		n = split(tags, kv, ",")
		fwd = 0
		bwd = 0
		general = 1
		designated = 0
		for (j = 1; j <= n; j++) {
			eq = index(kv[j], "=")
			k = substr(kv[j], 1, eq - 1)
			v = substr(kv[j], eq + 1)
			hit = ""
			# Per-lane tags: a lane designated for buses or HOVs.
			if (k ~ /^(bus|psv|hov):lanes(:forward|:backward)?$/ && v ~ /designated/) hit = side(k)
			# A count of bus or PSV lanes above zero.
			if (k ~ /^lanes:(bus|psv)(:forward|:backward)?$/ && v + 0 > 0) hit = side(k)
			if (k ~ /^busway(:left|:right|:both)?$/ && v == "lane") hit = "both"
			# A contraflow bus lane runs against the way.
			if (k ~ /^busway(:left|:right|:both)?$/ && v ~ /^opposite(_lane)?$/) hit = "backward"
			if (k == "highway" && v == "busway") hit = "both"
			if (hit == "forward" || hit == "both") fwd = 1
			if (hit == "backward" || hit == "both") bwd = 1
			# A whole road for HOVs or buses: designated, with general access off.
			if (k ~ /^(hov|bus|psv)$/ && v == "designated") designated = 1
			if (k ~ /^(access|motor_vehicle|motorcar)$/ && v == "no") general = 0
		}
		if (designated && !general) { fwd = 1; bwd = 1 }
		if (fwd && bwd) print id, "both"
		else if (fwd) print id, "forward"
		else if (bwd) print id, "backward"
	}' | sort -n -u >"$out"
echo "$(wc -l <"$out") ways written to $out"
