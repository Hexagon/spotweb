# ENTSO-e fixtures

Responses from the ENTSO-e transparency API, fetched with `scripts/fetch-entsoe-fixtures.sh` and
fuzzed with `scripts/fuzz-entsoe-fixtures.py` (values +-15 %, made-up units and ids), so they have the
real layout but are not real data. See `docs/testing.md`. Do not edit them by hand.

| File | Contents | Response | Query (token removed) | Fetched |
|---|---|---|---|---|
| `a09-dk1-de-lu.xml` | Scheduled commercial exchanges DK1 -> DE-LU (day-ahead) | Publication_MarketDocument | `documentType=A09&contract_MarketAgreement.Type=A01&out_Domain=10YDK-1--------W&in_Domain=10Y1001A1001A82H&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a09-se3-fi.xml` | Scheduled commercial exchanges SE3 -> FI (day-ahead) | Publication_MarketDocument | `documentType=A09&contract_MarketAgreement.Type=A01&out_Domain=10Y1001A1001A46L&in_Domain=10YFI-1--------U&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a11-se3-fi.xml` | Physical flows SE3 -> FI | Publication_MarketDocument | `documentType=A11&out_Domain=10Y1001A1001A46L&in_Domain=10YFI-1--------U&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a44-ack-no-data.xml` | Acknowledgement: day-ahead prices two years ahead | acknowledgement: No matching data found for Data item ENERGY_PRICES [12.1.D] (10Y1001A1001A46L, 10Y1001A1001A46L) and interval 2028-12-02T00:00:00Z/2028-12-03T00:00:00Z. | `documentType=A44&in_Domain=10Y1001A1001A46L&out_Domain=10Y1001A1001A46L&periodStart=202812020000&periodEnd=202812030000` | 2026-12-03T23:43:17Z |
| `a44-se3.xml` | Day-ahead prices SE3, 15-minute resolution | Publication_MarketDocument | `documentType=A44&in_Domain=10Y1001A1001A46L&out_Domain=10Y1001A1001A46L&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:44:42Z |
| `a61-dk1-de-lu.xml` | Day-ahead transfer capacity DK1 -> DE-LU | Publication_MarketDocument | `documentType=A61&contract_MarketAgreement.Type=A01&out_Domain=10YDK-1--------W&in_Domain=10Y1001A1001A82H&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a61-se3-fi.xml` | Day-ahead transfer capacity SE3 -> FI | acknowledgement: No matching data found for Data item FORECASTED_TRANSFER_CAPACITIES_EXPLICIT [11.1] (10YFI-1--------U, 10Y1001A1001A46L) and interval 2026-12-02T00:00:00Z/2026-12-03T00:00:00Z. | `documentType=A61&contract_MarketAgreement.Type=A01&out_Domain=10Y1001A1001A46L&in_Domain=10YFI-1--------U&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a65-se3.xml` | Actual total load SE3 | GL_MarketDocument | `documentType=A65&processType=A16&outBiddingZone_Domain=10Y1001A1001A46L&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a72-se2.xml` | Hydro reservoirs SE2, last six weeks | GL_MarketDocument | `documentType=A72&processType=A16&in_Domain=10Y1001A1001A45N&periodStart=202610210000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a75-se3.xml` | Actual generation per production type SE3 | GL_MarketDocument | `documentType=A75&processType=A16&in_Domain=10Y1001A1001A46L&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a77-se3.zip` | Production unit unavailability SE3 (zip), first page | zip, 4 documents | `documentType=A77&biddingZone_Domain=10Y1001A1001A46L&offset=0&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
| `a78-no2-de-lu.zip` | Transmission unavailability NO2 -> DE-LU (zip), 30 days, first page. Not fetched yet: four documents written by hand in the layout of real answers (an active one with three points, the same asset the day after, a cancelled one, one without an asset), with invented values, then fuzzed | zip, 4 documents | `documentType=A78&out_Domain=10YNO-2--------T&in_Domain=10Y1001A1001A82H&offset=0&periodStart=202612170000&periodEnd=202701230000` | 2026-12-24T03:16:00Z |
| `a80-no2.zip` | Generation unit unavailability NO2 (zip), first page | zip, 9 documents | `documentType=A80&biddingZone_Domain=10YNO-2--------T&offset=0&periodStart=202612020000&periodEnd=202612030000` | 2026-12-03T23:43:17Z |
