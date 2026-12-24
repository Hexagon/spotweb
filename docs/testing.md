# Testing

```sh
TZ=Europe/Stockholm cargo test --locked      # same as CI
cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings
```

## ENTSO-e fixtures

`tests/fixtures/entsoe/` holds responses from the ENTSO-e transparency API, so the parsers in
`src/entsoe.rs` can be tested against what the API actually sends and not only against hand-written XML.
They are fuzzed before they are saved (`scripts/fuzz-entsoe-fixtures.py`), so the repository has the real
layout but no real data: prices and quantities get ±15 % noise (zero stays zero), and unit names, unit and
document ids and reason texts are made up. Time intervals, resolutions, positions, codes and bidding zones
are kept. The tests are in `fixture_tests` at the end of `src/entsoe.rs`.
`tests/fixtures/entsoe/SOURCES.md` lists every file with its query and the time it was fetched.

| File | Document |
|---|---|
| `a44-se3.xml` | Day-ahead prices (A44), 15-minute resolution |
| `a44-ack-no-data.xml` | Acknowledgement document (no data) |
| `a75-se3.xml` | Actual generation per production type (A75) |
| `a65-se3.xml` | Actual total load (A65) |
| `a72-se2.xml` | Hydro reservoirs (A72), six weeks |
| `a11-se3-fi.xml` | Physical flows (A11) |
| `a09-*.xml` | Scheduled commercial exchanges, day-ahead (A09) |
| `a61-*.xml` | Day-ahead transfer capacity (A61); flow-based borders may answer with an acknowledgement |
| `a80-no2.zip`, `a77-se3.zip` | Generation/production unavailability: a zip with one document per unit, or an acknowledgement |
| `a78-no2-de-lu.zip` | Transmission unavailability (A78) for one direction of a border, 30 days: a zip with one document per notice. Until it is next fetched it is built by hand from the layout of real answers (see `SOURCES.md`) |

Files are named after the document type and area, and the extension follows the response (`.zip` or `.xml`).
In a test, read them with `include_str!` / `include_bytes!`, e.g.
`include_str!("../tests/fixtures/entsoe/a44-se3.xml")` from `src/entsoe.rs`.
Assert on structure and plausibility (number of points, resolution, value ranges), not on exact prices, so the
tests keep passing when the fixtures are refreshed.

### Updating the fixtures

Fetching needs an ENTSO-e API token (the same `API_TOKEN` spotweb uses). The token is only sent to ENTSO-e;
the script refuses to save a response that contains it.

```sh
scripts/fetch-entsoe-fixtures.sh --list                         # what is fetched
ENTSOE_TOKEN=... scripts/fetch-entsoe-fixtures.sh               # all, for yesterday (UTC)
scripts/fetch-entsoe-fixtures.sh --token-file ~/.secret/entsoe-token --date 2026-12-01
scripts/fetch-entsoe-fixtures.sh --env-file <(sudo cat /etc/spotweb/spotweb.env) --only a44   # on the server
git diff --stat tests/fixtures/entsoe && cargo test --locked
```

- `--raw` skips the fuzzing, for debugging only – never commit raw responses.
- `--only NAME` (repeatable) refreshes a subset; `SOURCES.md` keeps the rows for the other files.
- The script pauses 2 s between requests and exits with 1 if any response failed or looked wrong (HTTP error,
  not XML/zip, token in the body); the previous file is then left untouched.
- Pick a normal day: around DST changes the day has 92 or 100 quarter-hours, which is worth a fixture of its own
  but will break tests that expect 96.
- Keep each file below 1 MB (the script warns). If the outage zips grow too large, use a shorter period.
- To add a fixture, add a line to `FIXTURES` in the script (name, description, query without the token).
