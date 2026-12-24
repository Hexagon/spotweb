#!/usr/bin/env bash
# Fetch real ENTSO-e responses into tests/fixtures/entsoe/ for the parser tests.
#
# Usage: scripts/fetch-entsoe-fixtures.sh [options]
#
#   --date YYYY-MM-DD   day to fetch (UTC, default: yesterday)
#   --out DIR           output directory (default: tests/fixtures/entsoe in the repo)
#   --only NAME         fetch only fixtures whose name contains NAME (repeatable)
#   --token-file FILE   read the token from FILE (first line)
#   --env-file FILE     read API_TOKEN=... from FILE (e.g. /etc/spotweb/spotweb.env)
#   --raw               keep the real responses (default: fuzz them, see fuzz-entsoe-fixtures.py;
#                       raw responses must not be committed)
#   --list              list the fixtures and exit
#   -h, --help          show this help
#
# The token is taken from, in order: --token-file, --env-file, $ENTSOE_TOKEN, $API_TOKEN.
# It is only sent to ENTSO-e; saved files are checked so that it never ends up in the repo.
#
# Exit codes: 0 ok, 1 a fetch failed or a response looked wrong, 2 usage error/no token.
set -euo pipefail

ENDPOINT="${ENTSOE_ENDPOINT:-https://web-api.tp.entsoe.eu/api}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$REPO/tests/fixtures/entsoe"
DATE=""
TOKEN=""
ONLY=()
LIST=0
RAW=0

usage() { sed -n '2,19p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }
die() { echo "error: $*" >&2; exit 2; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --date) DATE="${2:?}"; shift 2 ;;
        --out) OUT="${2:?}"; shift 2 ;;
        --only) ONLY+=("${2:?}"); shift 2 ;;
        --token-file) TOKEN="$(head -n1 "${2:?}" | tr -d '[:space:]')"; shift 2 ;;
        --env-file) TOKEN="$(sed -n 's/^API_TOKEN=//p' "${2:?}" | head -n1 | tr -d "[:space:]\"'")"; shift 2 ;;
        --list) LIST=1; shift ;;
        --raw) RAW=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done

[[ -z "$DATE" ]] && DATE="$(date -u -d yesterday +%F)"
date -u -d "$DATE" +%F >/dev/null 2>&1 || die "invalid date: $DATE"

# ENTSO-e wants yyyyMMddHHmm (UTC)
ts() { date -u -d "$1" +%Y%m%d%H%M; }
DAY_START="$(ts "$DATE 00:00")"
DAY_END="$(ts "$DATE 00:00 +1 day")"
# "42 days ago", not "-42 days": after a time of day, some versions of date read a signed number as a time zone
WEEKS_START="$(ts "$DATE 00:00 42 days ago")"
MONTH_END="$(ts "$DATE 00:00 30 days")"
FUTURE_START="$(ts "$DATE 00:00 +2 years")"
FUTURE_END="$(ts "$DATE 00:00 +2 years +1 day")"

SE2=10Y1001A1001A45N
SE3=10Y1001A1001A46L
NO2=10YNO-2--------T
FI=10YFI-1--------U
DK1=10YDK-1--------W
DE_LU=10Y1001A1001A82H

# name | description | query parameters (without token)
FIXTURES=(
    "a44-se3|Day-ahead prices SE3, 15-minute resolution|documentType=A44&in_Domain=$SE3&out_Domain=$SE3&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a44-ack-no-data|Acknowledgement: day-ahead prices two years ahead|documentType=A44&in_Domain=$SE3&out_Domain=$SE3&periodStart=$FUTURE_START&periodEnd=$FUTURE_END"
    "a75-se3|Actual generation per production type SE3|documentType=A75&processType=A16&in_Domain=$SE3&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a65-se3|Actual total load SE3|documentType=A65&processType=A16&outBiddingZone_Domain=$SE3&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a72-se2|Hydro reservoirs SE2, last six weeks|documentType=A72&processType=A16&in_Domain=$SE2&periodStart=$WEEKS_START&periodEnd=$DAY_END"
    "a11-se3-fi|Physical flows SE3 -> FI|documentType=A11&out_Domain=$SE3&in_Domain=$FI&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a09-se3-fi|Scheduled commercial exchanges SE3 -> FI (day-ahead)|documentType=A09&contract_MarketAgreement.Type=A01&out_Domain=$SE3&in_Domain=$FI&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a09-dk1-de-lu|Scheduled commercial exchanges DK1 -> DE-LU (day-ahead)|documentType=A09&contract_MarketAgreement.Type=A01&out_Domain=$DK1&in_Domain=$DE_LU&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a61-se3-fi|Day-ahead transfer capacity SE3 -> FI|documentType=A61&contract_MarketAgreement.Type=A01&out_Domain=$SE3&in_Domain=$FI&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a61-dk1-de-lu|Day-ahead transfer capacity DK1 -> DE-LU|documentType=A61&contract_MarketAgreement.Type=A01&out_Domain=$DK1&in_Domain=$DE_LU&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a80-no2|Generation unit unavailability NO2 (zip), first page|documentType=A80&biddingZone_Domain=$NO2&offset=0&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a77-se3|Production unit unavailability SE3 (zip), first page|documentType=A77&biddingZone_Domain=$SE3&offset=0&periodStart=$DAY_START&periodEnd=$DAY_END"
    "a78-no2-de-lu|Transmission unavailability NO2 -> DE-LU (zip), 30 days, first page|documentType=A78&out_Domain=$NO2&in_Domain=$DE_LU&offset=0&periodStart=$DAY_START&periodEnd=$MONTH_END"
)

selected() {
    [[ ${#ONLY[@]} -eq 0 ]] && return 0
    local o
    for o in "${ONLY[@]}"; do [[ "$1" == *"$o"* ]] && return 0; done
    return 1
}

if [[ $LIST -eq 1 ]]; then
    for f in "${FIXTURES[@]}"; do IFS='|' read -r n d q <<<"$f"; printf '%-16s %s\n' "$n" "$d"; done
    exit 0
fi

[[ -z "$TOKEN" ]] && TOKEN="${ENTSOE_TOKEN:-${API_TOKEN:-}}"
[[ -z "$TOKEN" ]] && die "no ENTSO-e token (use --token-file, --env-file, ENTSOE_TOKEN or API_TOKEN)"

mkdir -p "$OUT"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
FAILED=0
FETCHED_AT="$(date -u +%FT%TZ)"
MANIFEST="$TMP/manifest"
: >"$MANIFEST"

for f in "${FIXTURES[@]}"; do
    IFS='|' read -r name desc query <<<"$f"
    selected "$name" || continue
    body="$TMP/$name.body"
    headers="$TMP/$name.headers"
    # The token goes in a curl config on stdin so that it never shows up in ps
    status="$(printf 'url = "%s?securityToken=%s&%s"\n' "$ENDPOINT" "$TOKEN" "$query" |
        curl -sS --max-time 120 -K - -D "$headers" -o "$body" -w '%{http_code}' || true)"

    if head -c4 "$body" | grep -q $'^PK\x03\x04'; then
        ext=zip
        kind="zip, $(python3 -c 'import sys,zipfile; print(len(zipfile.ZipFile(sys.argv[1]).namelist()))' "$body" 2>/dev/null || echo '?') documents"
    elif grep -q 'Acknowledgement_MarketDocument' "$body"; then
        ext=xml
        reason="$(grep -o '<text>[^<]*</text>' "$body" | head -n1 | sed 's/<[^>]*>//g')"
        kind="acknowledgement: ${reason:-no reason}"
        # ENTSO-e also uses code 999 for errors such as a bad token, so check the HTTP status and text
        if [[ "$status" != 200 ]] || ! grep -qi 'no matching data' <<<"$reason"; then
            echo "FAIL $name: HTTP $status, $kind" >&2
            FAILED=1
            continue
        fi
    elif grep -q '_MarketDocument' "$body"; then
        ext=xml
        kind="$(grep -o '<[A-Za-z_]*_MarketDocument' "$body" | head -n1 | tr -d '<')"
    else
        echo "FAIL $name: HTTP $status, unexpected response ($(head -c 200 "$body" | tr '\n' ' '))" >&2
        FAILED=1
        continue
    fi
    if [[ "$status" != 200 ]]; then
        echo "FAIL $name: HTTP $status" >&2
        FAILED=1
        continue
    fi
    # Never commit the token: check the raw body and, for zips, the unpacked documents
    if grep -aqF "$TOKEN" "$body" ||
        { [[ $ext == zip ]] && unzip -p "$body" 2>/dev/null | grep -aqF "$TOKEN"; }; then
        echo "FAIL $name: response contains the token, not saved" >&2
        FAILED=1
        continue
    fi

    # Not real data in the repository: values get noise, units and ids are made up
    if [[ $RAW -eq 0 ]] && ! python3 "$REPO/scripts/fuzz-entsoe-fixtures.py" "$body"; then
        echo "FAIL $name: fuzzing failed, not saved" >&2
        FAILED=1
        continue
    fi
    rm -f "$OUT/$name.xml" "$OUT/$name.zip"
    mv "$body" "$OUT/$name.$ext"
    size="$(du -k "$OUT/$name.$ext" | cut -f1)"
    printf 'ok   %-16s %6s kB  %s\n' "$name.$ext" "$size" "$kind"
    [[ $size -gt 1024 ]] && echo "warn $name.$ext is larger than 1 MB" >&2
    printf '| `%s` | %s | %s | `%s` |\n' "$name.$ext" "$desc" "$kind" "$query" >>"$MANIFEST"
    sleep 2
done

# Keep a record of where every file came from (rows for files not fetched this time are kept)
INDEX="$OUT/SOURCES.md"
[[ -s "$MANIFEST" ]] || exit "$FAILED"
{
    echo "# ENTSO-e fixtures"
    echo
    echo "Responses from the ENTSO-e transparency API, fetched with \`scripts/fetch-entsoe-fixtures.sh\` and"
    echo "fuzzed with \`scripts/fuzz-entsoe-fixtures.py\` (values +-15 %, made-up units and ids), so they have the"
    echo "real layout but are not real data. See \`docs/testing.md\`. Do not edit them by hand."
    echo
    echo "| File | Contents | Response | Query (token removed) | Fetched |"
    echo "|---|---|---|---|---|"
    {
        sed 's/$/ '"$FETCHED_AT"' |/' "$MANIFEST"
        if [[ -f "$INDEX" ]]; then
            grep '^| `' "$INDEX" | while IFS= read -r row; do
                file="$(cut -d'`' -f2 <<<"$row")"
                grep -qF "| \`$file\` |" "$MANIFEST" || { [[ -f "$OUT/$file" ]] && echo "$row"; }
            done
        fi
    } | sort
} >"$TMP/index"
mv "$TMP/index" "$INDEX"

exit "$FAILED"
