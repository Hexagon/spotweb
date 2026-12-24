# MET Norway fixtures

`locationforecast-compact.json` has the shape of a real answer from
`https://api.met.no/weatherapi/locationforecast/2.0/compact?lat=59.33&lon=18.07`, fetched 24 Dec 2026 (85 entries: 53
hourly, then 31 of six hours and a last one with only `instant`). It is shortened to nine entries that follow each
other, with invented values:

- the first hours have `next_1_hours`, `next_6_hours` and `next_12_hours` (the last with empty `details`)
- the last five hours before the change have only `next_1_hours`
- the steps of six hours have `next_6_hours` (and `next_12_hours` while the forecast reaches that far)
- the last entry has only `instant`

Where the steps change differs between places (Stockholm 53 hours ahead, Madrid 65 in the same run), so the length of a
step is read from the times. The answer had `Expires` half an hour after `Last-Modified`, and a request with
`If-Modified-Since` got `304 Not Modified` with the same `Expires`.

Tests: `weather::tests` in `src/weather.rs`.
