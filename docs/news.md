# News

spotweb shows news about electricity prices written by an external writer on the same server (an editor, a script or
an AI agent) and pushed through the local news service. spotweb does not write any news by itself (it did in 2.8.0;
those items are removed by migration 9 when upgrading).

## Where news appears

| Url | What |
| --- | ---- |
| `/news` | Global news: items about no particular country |
| `/news/{country}` | News for one country (`/news/sv`), including its zones' items |
| `/news/{id}` | One item, with `NewsArticle` and `BreadcrumbList` structured data |
| `/news/feed.xml?lang=sv` | Atom feed of the global news; `&country=sv` or `&area=SE3` for a country or zone |
| `/api/v2/news` | JSON, see below |
| start page | a box with a mix of global news, news about the zone's country and news in the visitor's language, see below |
| country and zone pages | a box with the latest country or zone items, and the feed in `<head>` |

Every page takes `?lang=` like the rest of the site. Items of importance 2 or more are indexed by search engines; those
of the last 30 days are in `sitemap.xml`. Routine items (importance 1) get `noindex, follow`. The list pages are in
`sitemap.xml` and `hreflang` only in the languages their first page has items in; a list without items in the page
language gets `noindex, follow`.

## Pushing news from the server (local news service)

News can only be loaded on the server itself. Set `SPOTWEB_NEWS_BIND` to a loopback address and spotweb starts a
second, local listener there with the write routes. Other addresses are refused at startup, and the public port has
no write routes at all.

Every write, and everything under `/api/v2/local/`, needs `Authorization: Bearer <token>` with the token in
`SPOTWEB_NEWS_TOKEN` (at least 16 characters, for example from `openssl rand -hex 32`). Loopback alone is not
enough: any process of any user on the machine can reach it. Without a token, or with a shorter one, the site
starts as usual but the news service answers `503` and says so in the log. Keep the token where only spotweb and
the writer's user can read it.

```sh
SPOTWEB_NEWS_BIND=127.0.0.1:6001
SPOTWEB_NEWS_TOKEN=some-long-random-string
```

### `POST /api/v2/news` (local service)

Adds an item, or replaces the one with the same `day` and `slug`. The first publication time is kept on replace.

```json
{
  "slug": "cold-week-ahead",
  "day": "2026-11-29",
  "area": "SE3",
  "importance": 2,
  "texts": {
    "sv": { "title": "Kall vecka väntas höja elpriset i SE3", "paragraphs": ["...", "..."] },
    "en": { "title": "Cold week expected to raise prices in SE3", "paragraphs": ["...", "..."] }
  },
  "facts": { "avg_tomorrow_eur_mwh": 85.2, "source": "spotweb /api/v2/spot" },
  "ai_generated": true
}
```

| Field | Required | |
| ----- | -------- | - |
| `slug` | yes | `a-z`, `0-9` and `-`, 3–80 characters. The id becomes `{day}-{slug}`. |
| `texts` | yes | per language code (`sv fi no dk de en nl fr es it pl pt`): `title` (≤ 200 characters) and 1–20 `paragraphs` (≤ 2000 each). Plain text; html is escaped. |
| `day` | no | `YYYY-MM-DD` the item is about, default today |
| `area` | no | zone (`SE3`); sets the country too |
| `country` | no | country id (`sv`) for a country item without a zone |
| `importance` | no | 1 routine (not indexed), 2 notable (default), 3 important (highlighted) |
| `published` | no | ms since the epoch, default now, at most a day ahead |
| `facts` | no | any JSON, kept with the item and returned by `/api/v2/news` |
| `ai_generated` | no | `true` when the text was written by an AI system, default `false`; shown as an "AI-generated" label on the site and returned by `/api/v2/news` |

Without `area` and `country` the item is **global** and appears on `/news`, the start page and the global feed.

The start page box holds 6 items, newest first, from three groups: news about the country of the zone shown on the
page (in any language it has), news written in the visitor's language about any country, and global news (in the
visitor's language or English). 2, 2 and 1 places are kept for the groups when they have items from the last 30
days, and the newest of all three take the rest. The page is rendered for the default zone of the language (none for
English); when the visitor has picked a zone in another country, the page asks for `/news/latest?area=PL&lang=sv`,
the same box as html.
With them it appears for that country or zone only.

**An item exists in the languages it has texts for**, and `hreflang` lists only those. Where it is shown in other
languages:

- The news boxes on the start, country and zone pages show it in English when it is not written in the visitor's
  language (with a language tag); items in neither are left out. The box then links to the list with `all_langs=1`.
- `/news` and `/news/{country}` list only items in the visitor's language. A switch ("Also show news in other
  languages", `?all_langs=1`, not indexed) lists the others too, in English or else their first language.
- The item page opened without `?lang=` shows the text in English (or its first language) and the rest of the page in
  the visitor's language, with the canonical url pointing at that language. With `?lang=` of a language it lacks, the
  page is in that language and the text in English (or its first language), without a redirect.
- `?lang=` on an item page is not remembered as the site language (links from search engines and feeds carry the
  item's language). The language switch on the page adds `&pick=1`, which is remembered like on other pages.
- Feeds and `/api/v2/news` leave it out.

Country news can therefore be published in that country's languages only.

Answer: `{"status": "ok", "id": "2026-11-29-cold-week-ahead", "url": "/news/2026-11-29-cold-week-ahead"}`, or
`400` with `details`.

### `DELETE /api/v2/news/{id}` (local service)

Removes an item.

### `GET /api/v2/news` (public and local)

Items newest first: `lang` (text language, default `en`), `area`, `country` (`country=` with an empty value gives
global items), `day`, `min_importance`, `before` (ms, for paging), `limit` (≤ 100). Only items that exist in `lang`
are listed. Each item has `id`, `area`, `country`, `day`, `published`, `updated`, `importance`, `url`, `title`,
`summary`, `ai_generated` and in `data` the texts and facts that were pushed.

### Data for a writer

Everything a writer needs is in the public API, which it can read locally (`http://127.0.0.1:6000`):
`/api/v2/spot` (history, any grouping and currency), `/api/v2/hass` (yesterday, today, tomorrow per kWh),
`/api/v2/cheapest`, `/api/v2/flows`, `/api/v2/reservoirs`, `/api/v2/forecast` (forecasts per hour), `/api/v2/month`, `/api/v2/status` (data freshness) and `/api/v2/news`
(what has already been written, with its facts).

Everything is from ENTSO-E and ECB except the weather (`/api/v2/local/weather`), which is from MET Norway and has
to be credited to them in a text that uses it.

The local news service also has a closed API under `/api/v2/local/` with views of the same data that are easier to
write from. It is only served there (never on the public port) and needs the token in `SPOTWEB_NEWS_TOKEN`.
Prices are EUR/MWh, power MW, times ms since the epoch. Bad parameters (an unknown zone, a bad date) give `400`.

#### `GET /api/v2/local/day[?day=YYYY-MM-DD][&area=SE3|country=sv]`

Every zone with prices on the day (each zone's local day; default today, CET), in one call:

- `avg`, `min`, `max`, `complete` (the day is covered, one hour may be missing), `interval`
- `cheapest_hour` and `priciest_hour`: the cheapest and most expensive full hour (`start`, `end`, `avg`)
- `negative`: time with negative prices (`ms`, `first`, `last`)
- `history`, computed from the stored days before it:
  - `prev_day` and `prev_7_days`: their average, `diff` and `pct`
  - `high_since` and `low_since`: the last day with an average at least as high (as low), and the `days` since; with
    `record: true` and `date: null` when no day of the history comes close
  - `max_since` and `min_since`: the same for the highest and lowest interval of the day
  - `percentile_30`, `percentile_365` and `percentile_all`: share of earlier days with a lower average (ties count half)

`overview` has the cheapest and most expensive zone, the average and median of the zones with complete prices and the
zones with negative prices.

#### `GET /api/v2/local/outages[?area=SE3|country=sv][&from=YYYY-MM-DD][&to=YYYY-MM-DD][&published_since=ms]`

Outages (ENTSO-e unavailability of generation and production units) that overlap the days, default from now to 30
days ahead; cancelled and withdrawn ones are left out. Newest publication first. Each has the document `id` (mRID),
`ts` (TimeSeries in the document), `revision`, `published` (when ENTSO-e received the revision), `area`, `country`,
`type` (`Planned maintenance`, `Unplanned outage`), `start`, `end`, `active`, `resource`, `unit`, `fuel`,
`nominal_mw`, `available_mw_min`, `available_mw_now`, `unavailable_mw_max`, `unavailable_mw_now`, `reason_code`,
`reason` and the reported `availability` blocks `[start, end, MW]`. `published_since` gives only revisions published
after a time, for example since the last run.

Outages stored before 2.10 have no zone and publication time; they get them the next time outages are fetched
(daily 08:05 and 14:10). Until then `area` is only set for countries with one zone.

#### `GET /api/v2/local/zones[?area=SE3|country=sv]`

The state of every zone right now: `price_now`, `today` and `tomorrow` (`avg`, `min`, `max`, `complete`),
`neighbours` (zones with a border, also outside spotweb), `generation` (`total_mw`, `load_mw`, `net_mw`, `by_type_mw`
per production type, renewable and fossil free share and carbon intensity in `derived`), `flows_mw` (net export per
neighbour, positive is export), `reservoir` (latest week, `vs_median_pct`, `stale`) and `forecast` with `today` and
`tomorrow` (see below).

`forecast` (also in every zone of `/api/v2/local/day`, for that day) summarises the day-ahead forecasts, `null` when
the zone has none for the day: `complete` (the load forecast covers every hour), `load_mw`, `wind_mw`, `solar_mw` and
`residual_mw` (averages of the day; residual load is load minus wind and solar), `residual_min` and `residual_max`
(`start`, `value`), `renewable_share_pct` (wind and solar as a share of the load) and `price_correlation` (between
residual load and price per hour; near 1 when the price follows the residual load, `null` without prices). The load
forecast for tomorrow is usually there from about 10:30, wind and solar from about 18:30 (CET). The hours are in
`/api/v2/forecast?area=SE3`.

`installed` has the zone's installed capacity per production type (`year`, `by_type_mw`, ENTSO-e A68, the latest
year published), `null` until the `installed` job has run. `utilization` compares the current generation with it for
wind and solar: `now_mw`, `installed_mw` and `pct` ("wind 3.1 of 16 GW"), for the types the zone has capacity for.

`nuclear` (next to `data`, per country id, for the countries in the request with nuclear capacity or outages) is the
nuclear card of the site: `installed`, `unavailable` and `available` (MW), `available_pct`, `production` (latest
measured, MW) and `units` out of service now, largest first (`name`, `planned`, `unavailable`, `nominal`, `end`,
`reason`). A unit reported both as a production unit and as generation units is counted once.

#### `GET /api/v2/local/outlook[?day=YYYY-MM-DD][&area=SE3|country=sv]`

What is known in advance about a day (default tomorrow, CET), per zone and compared with the day before. Built from data
that is already stored (jobs `installed`, `outages` and `schedules`).

`capacity` is the generation capacity in service, `null` when the zone has neither installed capacity nor outages:
`installed_year` and `by_type` with the production types of `installed` (`nuclear`, `water`, `wind`, `gas`, ...), each with

- `installed_mw` (A68), `unavailable_mw` (outages, average of the day) and `available_mw` (the difference)
- `available_mw_min` (the lowest at any time of the day), `available_pct` (of the installed capacity)
- `change_mw`: `available_mw` compared with the day before
- `notices` (outages that apply during the day) and `notices_without_power` (of those, left out of the sums because they
  do not say how large the unit is)

It is what the owners have reported, not a production forecast: only larger units have to be reported, and wind and
solar produce what the weather gives (use `forecast` for them). When a unit has several notices the largest one counts,
and units reported both as production and as generation units are counted once. `outages_updated` is when outages were
last fetched (daily 08:05 and 14:10), so an outage reported after that is not included. The units are in
`/api/v2/local/outages?from=...&to=...`.

`planned_flows` is the day-ahead scheduled commercial exchange (A09), `null` until it has been fetched (after 13:10,
sometimes not complete until 14:00). It is trade between the zones, not the physical flow. Positive is export.

- `by_neighbour`: per neighbour `net_export_mw` (average), `net_export_mwh`, `hours` and `complete` (every hour has
  data), `max` and `min` (`start`, `value`: the hours with the highest and lowest net export), `export_hours`,
  `import_hours` and `change_mw` (against the day before, `null` unless both days are complete)
- also per neighbour: `both_directions` (`false` when ENTSO-e has a schedule for one direction only; the other counts as
  0) and the average transfer capacity `export_capacity_mw` and `import_capacity_mw` (A61), `null` on flow-based borders
- `net`: the same as above summed over `by_neighbour`, for the hours when all of them have data
- `missing`: neighbours without a schedule for the day. `net` leaves them out, so do not call it the zone's total
  when the list is not empty

#### `GET /api/v2/local/transmission[?day=YYYY-MM-DD][&area=SE3|country=sv]`

Lines, cables, transformers and stations between the zones that are out of service on a day (default tomorrow, CET) or
start to be in the 14 days after it (`ahead_days`), from what the grid operators report to ENTSO-E (A78). The job
`transmission` fetches it at 06:15 and 11:15 (`updated` is the last run), so a fault reported later is not included.

**A notice states the capacity that stays available in one direction of a border, not what is lost**, and it does not
say what the capacity normally is. Read it with care:

- A notice with the same value all the time may state the full capacity: it then reduces nothing.
  `below_reference_mw` is the only measure of a reduction. It compares with `reference_mw`: the higher of the most any
  notice of the direction has stated in the last 90 days (`highest_stated_mw`) and the highest flow measured in the
  direction in the last 365 days (`highest_flow_mw`). Both are hints of what the direction can carry, not an official
  capacity
- A reduction that has lasted for months is not news. `change_mw` compares the day with the day before
- `0` can be a value that has not been set yet, for a work far ahead. `scheduled` tells when the market disagrees
- Some notices state a placeholder (such as 9 999 699 MW) and no capacity. Those values are left out, so such a notice
  says nothing for the hours they cover
- `asset` is often missing, and can be a line inside a country that limits the border, not the cable itself. Do not
  write that a named cable is out unless the name says so
- A work is often one notice per day, and the two directions of a border are reported separately

Per zone, `borders` has an entry per neighbour and direction with something to tell (`neighbour`, `direction`:
`export` out of the zone or `import` into it, `from`, `to`), empty when nothing is reported:

- `highest_stated_mw`, `highest_flow_mw` (`null` when no flow is stored for the direction) and `reference_mw`: see above
- `day`, `null` when no notice covers the day:
  - `available_mw`: `min` and `max` of the lowest capacity any notice states at each time of the day
  - `hours` a notice covers and `hours_at_min`
  - `below_reference_mw`: `reference_mw` minus `available_mw.min`
  - `prev_day`: `available_mw` and `hours` of the day before, `null` when no notice covered it, and `change_mw`:
    `available_mw.min` minus that of the day before
  - `scheduled`, `null` until the day-ahead schedule (A09) has been fetched (after 13:10): `hours` with both a notice
    and a schedule, `max_mw` scheduled in them and `hours_above_available`, the hours when more is scheduled than the
    notices say is available. When that is not 0 the notices do not limit the border the way they read: do not build a
    news item on them
  - `notices`, the one that states the least first: `id`, `revision`, `published`, `type` (`planned` or `unplanned`),
    `asset`, `asset_type` (`AC line`, `DC link`, `Substation`, `Transformer`), `location`, `start`, `end`,
    `available_mw` (`min`, `max`) and `hours` in the day, `available_mw_whole_notice`, `reason_code` and `reason`
- `ahead`: what comes in the 14 days after the day, earliest first, the notices of the same asset joined: works that
  start then, and works that go on from the day but state less later on (`ongoing: true`). Each has `asset`,
  `asset_type`, `type`, `start`, `end`, `notices` (how many), `available_mw` (`min`, `max` in those 14 days) and
  `lowest_from`, when the lowest value first applies

#### `GET /api/v2/local/weather[?day=YYYY-MM-DD][&area=SE3|country=sv]`

The weather of a day (each zone's local day; default tomorrow, CET) from the forecast of
[MET Norway](https://api.met.no/) (Locationforecast 2.0), the days after it as far as the forecast reaches (about nine
days) and how the day compares with the days before it. The job `weather` fetches it every third hour (`updated` is
the last run); it needs `SPOTWEB_PUBLIC_URL` or `SPOTWEB_WEATHER_CONTACT`, and no ENTSO-e token.

**The data is licensed under CC BY 4.0: a text that uses it has to name MET Norway as the source** (`source` and
`license` in the answer).

Per zone:

- `points`: the towns the zone's weather is read at (`name`, `lat`, `lon`, `weight`). The zone is their weighted
  average, so it is the weather where most people of the zone live, not that of its whole area (or of its wind farms)
- `forecast`: `true` while the day has not ended in the zone. An earlier day is the last forecast made for each of its
  hours, at most a few hours ahead: close to how the day was, but not a measurement
- `day`, `null` when nothing is stored for it:
  - `temperature_c`: `avg`, `min` and `max` (two metres above the ground)
  - `wind_ms`: `avg` and `max` (ten metres above the ground; hours, not gusts)
  - `precipitation_mm` (sum of the day, `null` when it is not known for all of it) and `cloud_pct` (average)
  - `hours` covered and `complete` (the whole day, an hour may be missing)
  - `resolution_hours`: `1` for the first two or three days, then `6`. With `6` the day is four times of the day
    (00, 06, 12 and 18 UTC): the average holds, but `min` and `max` are not the coldest and warmest of the day
- `history`, from the complete days stored before the day (`days` of them, from `first`; `null` when the day itself
  is not complete). The history starts when the weather job first ran, so a "coldest since" cannot reach further back
  than `first`:
  - `prev_day`: its average temperature and `diff_c`
  - `prev_7_days` and `prev_30_days`: the average of those days, `diff_c` and the `days` they have (`null` with fewer
    than 4 and 20 days)
  - `coldest_since` and `warmest_since`: the last day at least as cold (as warm), with its `temperature_c` and the
    `days` since; `record: true` and `date: null` when no day of the history is
  - when the day is further ahead than tomorrow, the days before it are forecasts too
- `ahead`: the days after it, each like `day`

A cold day raises the demand for electricity where it is used for heating (the Nordics, France), and a hot one where
it is used for cooling. The wind here is the wind in the towns: for wind power use the wind forecast in `forecast`
of `/api/v2/local/zones` and `/api/v2/local/day`, which is in MW, but only for today and tomorrow.

#### `GET /api/v2/local/month[?month=YYYY-MM][&area=SE3|country=sv]`

Also public as `/api/v2/month`. Every zone's average of the month (default this month, CET), so far: the stored days of the month, tomorrow
included once it is published. Per zone:

- `avg` (all intervals of the month), `min` and `max` (single intervals), `days`, `last_day`
- `cheapest_day` and `priciest_day` (`date`, `avg`)
- `prev_month` and `same_month_last_year`: their average, `diff` and `pct`
- `prev_month_same_days`: the same days of the previous month (day 1 up to `last_day`), for a fair comparison of a
  month that is not over
- `high_since` and `low_since`: the last month with an average at least (at most) as high and the `months` since;
  `record: true` when no earlier month comes close; `months` is the number of earlier months stored

`overview` has the cheapest and most expensive zone.

#### `GET /api/v2/local/year[?year=YYYY][&area=SE3|country=sv]`

Every zone's average of the year (default this year, CET), so far: the stored days of the year, tomorrow included
once it is published. For a look back at the year, and for how the year stands while it runs. Per zone:

- `avg` (all intervals of the year), `min` and `max` (single intervals), `days`, `first_day` and `last_day`
- `cheapest_day` and `priciest_day` (`date`, `avg`), `cheapest_month` and `priciest_month` (`month`, `avg`) and
  `months` with the average of every month of the year
- `negative_days`: days with a negative price in some interval
- `prev_year`: the average of the whole year before, `diff` and `pct`
- `prev_year_same_days`: the same days of the year before (1 January up to `last_day`), for a fair comparison of a
  year that is not over, with the `days` it has and its `negative_days`
- `high_since` and `low_since`: the last year with an average at least (at most) as high and the `years` since;
  `record: true` when no earlier year comes close
- `years`: the earlier years stored (`year`, `avg`, `days`). The first year of the history may not be a whole year:
  check `days` before calling a year the cheapest or most expensive since it

`overview` has the cheapest and most expensive zone. Years before the history starts and after this year give `400`.

#### Dry run

`POST /api/v2/news?dry_run=1` checks an item like a real push and answers with the `id`, `url`, whether it would
`replace` an existing item, whether it would be indexed, the stored row and the text as rendered per language, without
storing anything.
