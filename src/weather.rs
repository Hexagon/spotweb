//! Weather per bidding zone, from MET Norway's Locationforecast 2.0 (api.met.no, CC BY 4.0): how
//! cold, windy and wet the coming days are expected to be where the people of a zone live. Cold
//! raises the demand for electricity in most of Europe, and the forecast reaches about nine
//! days ahead, well past tomorrow's prices.
//!
//! A zone is the weighted average of a few points, its largest towns ([`points`]). The job
//! `weather` asks for every point, stores the hours in `weather` and a summary per local day in
//! `weather_day`. Hours that have passed keep the last forecast made for them, which is a few
//! hours old at most: close to what the weather was, but not an observation.
//!
//! The terms of api.met.no (<https://api.met.no/doc/TermsOfService>) ask for a User-Agent that
//! says who is asking, for no request before the previous answer has expired, and for
//! `If-Modified-Since`. [`Client`] does all three, and there is no job without a contact.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use parking_lot::Mutex;
use serde_json::Value;

use crate::timeutil::{local_date, local_midnight, now_ms, HOUR_MS};

/// The smallest of MET Norway's forecast products: temperature, wind, cloud cover and
/// precipitation (`SPOTWEB_WEATHER_ENDPOINT`)
pub const ENDPOINT: &str = "https://api.met.no/weatherapi/locationforecast/2.0/compact";
/// Named with everything built on the data, as the licence asks
pub const SOURCE: &str = "MET Norway (api.met.no), Locationforecast 2.0";
pub const LICENSE: &str = "CC BY 4.0";

/// A place the weather of a zone is read at
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub name: &'static str,
    /// Degrees with two decimals (api.met.no refuses more than four)
    pub lat: f64,
    pub lon: f64,
    /// Share of the zone's average, relative to its other points (roughly by population)
    pub weight: f64,
}

const fn p(name: &'static str, lat: f64, lon: f64, weight: f64) -> Point {
    Point {
        name,
        lat,
        lon,
        weight,
    }
}

/// The points of every zone: its largest towns, where most of the electricity for heating and
/// cooling is used
static POINTS: &[(&str, &[Point])] = &[
    (
        "SE1",
        &[
            p("Luleå", 65.58, 22.15, 2.0),
            p("Kiruna", 67.86, 20.23, 1.0),
        ],
    ),
    (
        "SE2",
        &[
            p("Sundsvall", 62.39, 17.31, 2.0),
            p("Östersund", 63.18, 14.64, 1.0),
        ],
    ),
    (
        "SE3",
        &[
            p("Stockholm", 59.33, 18.07, 3.0),
            p("Göteborg", 57.71, 11.97, 2.0),
        ],
    ),
    (
        "SE4",
        &[p("Malmö", 55.61, 13.0, 2.0), p("Växjö", 56.88, 14.81, 1.0)],
    ),
    ("NO1", &[p("Oslo", 59.91, 10.75, 1.0)]),
    (
        "NO2",
        &[
            p("Kristiansand", 58.15, 8.0, 1.0),
            p("Stavanger", 58.97, 5.73, 1.0),
        ],
    ),
    ("NO3", &[p("Trondheim", 63.43, 10.4, 1.0)]),
    (
        "NO4",
        &[p("Tromsø", 69.65, 18.96, 1.0), p("Bodø", 67.28, 14.4, 1.0)],
    ),
    ("NO5", &[p("Bergen", 60.39, 5.32, 1.0)]),
    (
        "FI",
        &[
            p("Helsinki", 60.17, 24.94, 3.0),
            p("Tampere", 61.5, 23.76, 1.0),
            p("Oulu", 65.01, 25.47, 1.0),
        ],
    ),
    (
        "DK1",
        &[
            p("Aarhus", 56.16, 10.2, 2.0),
            p("Esbjerg", 55.48, 8.45, 1.0),
        ],
    ),
    ("DK2", &[p("København", 55.68, 12.57, 1.0)]),
    ("EE", &[p("Tallinn", 59.44, 24.75, 1.0)]),
    ("LV", &[p("Rīga", 56.95, 24.11, 1.0)]),
    (
        "LT",
        &[
            p("Vilnius", 54.69, 25.28, 1.0),
            p("Kaunas", 54.9, 23.9, 1.0),
        ],
    ),
    (
        "DE-LU",
        &[
            p("Berlin", 52.52, 13.4, 1.0),
            p("Hamburg", 53.55, 9.99, 1.0),
            p("Köln", 50.94, 6.96, 1.0),
            p("Frankfurt am Main", 50.11, 8.68, 1.0),
            p("München", 48.14, 11.58, 1.0),
        ],
    ),
    (
        "AT",
        &[
            p("Wien", 48.21, 16.37, 2.0),
            p("Linz", 48.31, 14.29, 1.0),
            p("Innsbruck", 47.27, 11.39, 1.0),
        ],
    ),
    ("BE", &[p("Bruxelles", 50.85, 4.35, 1.0)]),
    ("NL", &[p("Utrecht", 52.09, 5.12, 1.0)]),
    (
        "CH",
        &[
            p("Zürich", 47.38, 8.54, 2.0),
            p("Bern", 46.95, 7.45, 1.0),
            p("Genève", 46.2, 6.14, 1.0),
        ],
    ),
    (
        "CZ",
        &[p("Praha", 50.08, 14.44, 2.0), p("Brno", 49.2, 16.61, 1.0)],
    ),
    (
        "ES",
        &[
            p("Madrid", 40.42, -3.7, 3.0),
            p("Barcelona", 41.39, 2.17, 2.0),
            p("Sevilla", 37.39, -5.98, 1.0),
            p("Valencia", 39.47, -0.38, 1.0),
            p("Bilbao", 43.26, -2.93, 1.0),
        ],
    ),
    (
        "FR",
        &[
            p("Paris", 48.86, 2.35, 3.0),
            p("Lyon", 45.76, 4.84, 1.0),
            p("Marseille", 43.3, 5.37, 1.0),
            p("Toulouse", 43.6, 1.44, 1.0),
            p("Lille", 50.63, 3.06, 1.0),
            p("Nantes", 47.22, -1.55, 1.0),
        ],
    ),
    (
        "PL",
        &[
            p("Warszawa", 52.23, 21.01, 2.0),
            p("Kraków", 50.06, 19.94, 1.0),
            p("Gdańsk", 54.35, 18.65, 1.0),
            p("Wrocław", 51.11, 17.04, 1.0),
        ],
    ),
    (
        "PT",
        &[
            p("Lisboa", 38.72, -9.14, 2.0),
            p("Porto", 41.15, -8.61, 1.0),
        ],
    ),
    (
        "IT-NORD",
        &[
            p("Milano", 45.46, 9.19, 2.0),
            p("Torino", 45.07, 7.69, 1.0),
            p("Bologna", 44.49, 11.34, 1.0),
        ],
    ),
    ("IT-CNOR", &[p("Firenze", 43.77, 11.26, 1.0)]),
    (
        "IT-CSUD",
        &[p("Roma", 41.9, 12.5, 2.0), p("Napoli", 40.85, 14.27, 1.0)],
    ),
    ("IT-SUD", &[p("Bari", 41.12, 16.87, 1.0)]),
    ("IT-CALA", &[p("Cosenza", 39.3, 16.25, 1.0)]),
    (
        "IT-SICI",
        &[
            p("Palermo", 38.12, 13.36, 1.0),
            p("Catania", 37.5, 15.09, 1.0),
        ],
    ),
    ("IT-SARD", &[p("Cagliari", 39.22, 9.12, 1.0)]),
    (
        "SK",
        &[
            p("Bratislava", 48.15, 17.11, 1.0),
            p("Košice", 48.72, 21.26, 1.0),
        ],
    ),
    ("HU", &[p("Budapest", 47.5, 19.04, 1.0)]),
    ("SI", &[p("Ljubljana", 46.05, 14.51, 1.0)]),
    (
        "HR",
        &[
            p("Zagreb", 45.81, 15.98, 2.0),
            p("Split", 43.51, 16.44, 1.0),
        ],
    ),
    (
        "RO",
        &[
            p("București", 44.43, 26.1, 2.0),
            p("Cluj-Napoca", 46.77, 23.6, 1.0),
        ],
    ),
    (
        "BG",
        &[p("Sofia", 42.7, 23.32, 2.0), p("Varna", 43.21, 27.91, 1.0)],
    ),
    (
        "GR",
        &[
            p("Athina", 37.98, 23.73, 3.0),
            p("Thessaloniki", 40.64, 22.94, 1.0),
        ],
    ),
];

/// The points of a zone, empty for a zone that is not listed
pub fn points(area: &str) -> &'static [Point] {
    POINTS
        .iter()
        .find(|(name, _)| *name == area)
        .map_or(&[], |(_, points)| points)
}

/// The weather from `start` (ms) and `hours` on. Temperature, wind and cloud cover are those of
/// `start`, the precipitation is the sum of the step.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Step {
    pub start: i64,
    /// 1 for the first two or three days, then 6
    pub hours: i64,
    /// Air temperature two metres above the ground, °C
    pub temperature: f64,
    /// Wind speed ten metres above the ground, m/s
    pub wind: Option<f64>,
    /// mm, `None` when the forecast does not give it for a step of this length
    pub precipitation: Option<f64>,
    /// mm in the six hours from `start`, which an hourly step often has too. Not stored: it
    /// is what [`combine`] uses where one point has hours and another steps of six.
    pub six_hours: Option<f64>,
    /// Cloud cover, %
    pub cloud: Option<f64>,
}

/// The steps of a Locationforecast answer, oldest first. Entries without a time or a
/// temperature are left out.
pub fn parse(body: &str) -> anyhow::Result<Vec<Step>> {
    let doc: Value = serde_json::from_str(body).context("the weather forecast is not JSON")?;
    let series = doc
        .pointer("/properties/timeseries")
        .and_then(Value::as_array)
        .context("the weather forecast has no timeseries")?;
    // (start, temperature, wind, cloud, precipitation of the next hour, of the next six hours)
    let mut entries = Vec::with_capacity(series.len());
    for e in series {
        let num = |path: &str| {
            e.pointer(path)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        };
        let start = e
            .get("time")
            .and_then(Value::as_str)
            .and_then(|t| t.parse::<jiff::Timestamp>().ok());
        let (Some(start), Some(temperature)) =
            (start, num("/data/instant/details/air_temperature"))
        else {
            continue;
        };
        entries.push((
            start.as_millisecond(),
            temperature,
            num("/data/instant/details/wind_speed"),
            num("/data/instant/details/cloud_area_fraction"),
            num("/data/next_1_hours/details/precipitation_amount"),
            num("/data/next_6_hours/details/precipitation_amount"),
        ));
    }
    entries.sort_by_key(|e| e.0);
    entries.dedup_by_key(|e| e.0);
    anyhow::ensure!(!entries.is_empty(), "the weather forecast is empty");
    let mut out: Vec<Step> = Vec::with_capacity(entries.len());
    for (i, e) in entries.iter().enumerate() {
        // A step lasts until the next one; the last one is as long as the one before it
        let hours = match entries.get(i + 1) {
            Some(next) => ((next.0 - e.0) / HOUR_MS).clamp(1, 12),
            None => out.last().map_or(1, |s| s.hours),
        };
        out.push(Step {
            start: e.0,
            hours,
            temperature: e.1,
            wind: e.2,
            cloud: e.3,
            precipitation: match hours {
                1 => e.4,
                6 => e.5,
                _ => None,
            },
            six_hours: e.5,
        });
    }
    Ok(out)
}

/// The weighted average of the forecasts of several points `(weight, steps)`, for the times
/// all of them have. The points of a zone change from hours to steps of six hours at different
/// times (Stockholm half a day before Madrid): there the longer step counts, with the
/// precipitation of six hours from every point that gives it.
pub fn combine(parts: &[(f64, Arc<Vec<Step>>)]) -> Vec<Step> {
    let total: f64 = parts.iter().map(|p| p.0).sum();
    let Some((_, first)) = parts.first() else {
        return vec![];
    };
    if total <= 0.0 {
        return vec![];
    }
    let by_start: Vec<HashMap<i64, &Step>> = parts
        .iter()
        .map(|(_, steps)| steps.iter().map(|s| (s.start, s)).collect())
        .collect();
    first
        .iter()
        .filter_map(|s| {
            let at: Vec<(f64, &Step)> = parts
                .iter()
                .zip(&by_start)
                .map(|((w, _), m)| m.get(&s.start).map(|x| (*w, *x)))
                .collect::<Option<_>>()?;
            let hours = at.iter().map(|x| x.1.hours).max()?;
            let same_step = at.iter().all(|x| x.1.hours == hours);
            let mean = |f: fn(&Step) -> Option<f64>| -> Option<f64> {
                at.iter()
                    .map(|(w, s)| f(s).map(|v| v * w))
                    .sum::<Option<f64>>()
                    .map(|v| v / total)
            };
            Some(Step {
                start: s.start,
                hours,
                temperature: mean(|s| Some(s.temperature))?,
                wind: mean(|s| s.wind),
                precipitation: match (same_step, hours) {
                    (true, _) => mean(|s| s.precipitation),
                    (false, 6) => mean(|s| s.six_hours),
                    _ => None,
                },
                cloud: mean(|s| s.cloud),
                six_hours: mean(|s| s.six_hours),
            })
        })
        .collect()
}

/// The weather of one local day of a zone
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: Date,
    /// Hours of the day the steps cover
    pub hours: i64,
    /// Whether the whole day is covered (an hour may be missing)
    pub complete: bool,
    /// Longest step of the day in hours: 1, or 6 further ahead, where the lowest and highest
    /// temperatures are those of four times of the day only
    pub resolution: i64,
    /// Average, lowest and highest temperature, °C
    pub temp_avg: f64,
    pub temp_min: f64,
    pub temp_max: f64,
    /// Average and highest wind speed, m/s
    pub wind_avg: Option<f64>,
    pub wind_max: Option<f64>,
    /// Sum of the day, mm; `None` when a step of the day has none
    pub precipitation: Option<f64>,
    /// Average cloud cover, %
    pub cloud: Option<f64>,
}

/// Average of `(value, hours)` weighted by the hours, `None` when a value is missing
fn weighted(values: impl Iterator<Item = (Option<f64>, i64)>) -> Option<f64> {
    let (mut sum, mut hours) = (0.0, 0);
    for (v, h) in values {
        sum += v? * h as f64;
        hours += h;
    }
    (hours > 0).then_some(sum / hours as f64)
}

/// The local days of `tz` that `steps` (sorted) have something for, oldest first. A step counts
/// for the day it starts in.
pub fn days(tz: &TimeZone, steps: &[Step]) -> Vec<Day> {
    let mut by_day: BTreeMap<Date, Vec<&Step>> = BTreeMap::new();
    for s in steps {
        by_day.entry(local_date(tz, s.start)).or_default().push(s);
    }
    by_day
        .into_iter()
        .map(|(date, steps)| {
            let start = local_midnight(tz, date).timestamp().as_millisecond();
            let end = local_midnight(tz, date.tomorrow().unwrap_or(date))
                .timestamp()
                .as_millisecond();
            let length = (end - start) / HOUR_MS;
            let hours: i64 = steps.iter().map(|s| s.hours).sum::<i64>().min(length);
            let fold = |f: fn(f64, f64) -> f64, v: &mut dyn Iterator<Item = f64>| v.reduce(f);
            let temps = || steps.iter().map(|s| s.temperature);
            Day {
                date,
                hours,
                complete: hours >= length - 1,
                resolution: steps.iter().map(|s| s.hours).max().unwrap_or(1),
                temp_avg: weighted(steps.iter().map(|s| (Some(s.temperature), s.hours)))
                    .unwrap_or_default(),
                temp_min: fold(f64::min, &mut temps()).unwrap_or_default(),
                temp_max: fold(f64::max, &mut temps()).unwrap_or_default(),
                wind_avg: weighted(steps.iter().map(|s| (s.wind, s.hours))),
                wind_max: steps
                    .iter()
                    .map(|s| s.wind)
                    .collect::<Option<Vec<f64>>>()
                    .and_then(|v| v.into_iter().reduce(f64::max)),
                precipitation: steps.iter().map(|s| s.precipitation).sum(),
                cloud: weighted(steps.iter().map(|s| (s.cloud, s.hours))),
            }
        })
        .collect()
}

/// A request to api.met.no that failed
#[derive(Debug)]
pub enum RequestError {
    Timeout,
    Connection(String),
    /// HTTP 429: too many requests
    RateLimited,
    /// HTTP 403: the User-Agent is missing or banned
    Forbidden,
    Http(u16),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => write!(f, "MET Norway: no response in time"),
            Self::Connection(e) => write!(f, "MET Norway: connection failed: {e}"),
            Self::RateLimited => write!(f, "MET Norway: 429 rate limited"),
            Self::Forbidden => write!(
                f,
                "MET Norway: 403 Forbidden, the User-Agent must say who is asking \
                 (SPOTWEB_WEATHER_CONTACT)"
            ),
            Self::Http(code) => write!(f, "MET Norway: HTTP {code}"),
        }
    }
}

impl std::error::Error for RequestError {}

/// How long to wait before the request is worth another try (relative to `base`), `None` for
/// errors that will not go away
pub fn retry_delay(e: &anyhow::Error, base: Duration) -> Option<Duration> {
    match e.downcast_ref::<RequestError>()? {
        RequestError::RateLimited | RequestError::Http(503) => Some(base * 4),
        RequestError::Timeout | RequestError::Connection(_) => Some(base),
        RequestError::Http(c) if *c >= 500 => Some(base),
        _ => None,
    }
}

/// Who is asking, for the User-Agent: `SPOTWEB_WEATHER_CONTACT` (a url or an e-mail address),
/// or else the public url of the site. `None` turns the weather off: without either, and with
/// `SPOTWEB_WEATHER_CONTACT=off`.
pub fn contact(public_url: Option<&str>) -> Option<String> {
    let set = std::env::var("SPOTWEB_WEATHER_CONTACT")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    match set {
        Some(v)
            if matches!(
                v.to_ascii_lowercase().as_str(),
                "off" | "0" | "no" | "false"
            ) =>
        {
            None
        }
        Some(v) => Some(v),
        None => public_url.map(str::to_string),
    }
}

/// What a point answered last
struct Answer {
    /// Not to be asked again before this (ms), from `Expires`
    expires: i64,
    /// `Last-Modified` as it was sent, for `If-Modified-Since`
    last_modified: Option<String>,
    steps: Arc<Vec<Step>>,
}

/// Client for Locationforecast that remembers the last answer of every point
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    endpoint: String,
    answers: Arc<Mutex<HashMap<String, Answer>>>,
}

/// Asked again after this when an answer has no usable `Expires`
const DEFAULT_EXPIRY_MS: i64 = HOUR_MS / 2;

fn http_date(v: Option<&reqwest::header::HeaderValue>) -> Option<i64> {
    let z = jiff::fmt::rfc2822::parse(v?.to_str().ok()?).ok()?;
    Some(z.timestamp().as_millisecond())
}

impl Client {
    /// `contact` says who is asking: a url or an e-mail address, see [`contact`]
    pub fn new(contact: &str) -> anyhow::Result<Self> {
        let endpoint = std::env::var("SPOTWEB_WEATHER_ENDPOINT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| ENDPOINT.to_string());
        Self::with_endpoint(contact, endpoint, Duration::from_secs(30))
    }

    pub fn with_endpoint(
        contact: &str,
        endpoint: String,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let agent = format!("spotweb/{} {}", env!("CARGO_PKG_VERSION"), contact.trim());
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(agent)
                .timeout(timeout)
                .build()?,
            endpoint,
            answers: Default::default(),
        })
    }

    /// The last answer for a point while it has not expired: no request is to be made then
    pub fn unexpired(&self, p: &Point) -> Option<Arc<Vec<Step>>> {
        let answers = self.answers.lock();
        let a = answers.get(&key(p))?;
        (now_ms() < a.expires).then(|| a.steps.clone())
    }

    /// The forecast for a point, and whether it is new since it was last asked for
    pub async fn forecast(&self, p: &Point) -> anyhow::Result<(Arc<Vec<Step>>, bool)> {
        if let Some(steps) = self.unexpired(p) {
            return Ok((steps, false));
        }
        let key = key(p);
        let known = self
            .answers
            .lock()
            .get(&key)
            .map(|a| (a.last_modified.clone(), a.steps.clone()));
        let mut req = self.http.get(&self.endpoint).query(&[
            ("lat", format!("{:.2}", p.lat)),
            ("lon", format!("{:.2}", p.lon)),
        ]);
        if let Some((Some(since), _)) = &known {
            req = req.header(reqwest::header::IF_MODIFIED_SINCE, since);
        }
        let res = req.send().await.map_err(|e| {
            if e.is_timeout() {
                RequestError::Timeout
            } else {
                RequestError::Connection(e.without_url().to_string())
            }
        })?;
        let expires = http_date(res.headers().get(reqwest::header::EXPIRES))
            .filter(|e| *e > now_ms())
            .unwrap_or_else(|| now_ms() + DEFAULT_EXPIRY_MS);
        let last_modified = res
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        match (res.status().as_u16(), known) {
            (304, Some((since, steps))) => {
                self.answers.lock().insert(
                    key,
                    Answer {
                        expires,
                        last_modified: last_modified.or(since),
                        steps: steps.clone(),
                    },
                );
                Ok((steps, false))
            }
            // 203: the product version is about to be withdrawn, the answer is still good
            (200 | 203, _) => {
                if res.status().as_u16() == 203 {
                    tracing::warn!("MET Norway: this version of Locationforecast is deprecated");
                }
                let body = res
                    .text()
                    .await
                    .map_err(|e| RequestError::Connection(e.without_url().to_string()))?;
                let steps = Arc::new(parse(&body)?);
                self.answers.lock().insert(
                    key,
                    Answer {
                        expires,
                        last_modified,
                        steps: steps.clone(),
                    },
                );
                Ok((steps, true))
            }
            (403, _) => Err(RequestError::Forbidden.into()),
            (429, _) => Err(RequestError::RateLimited.into()),
            (code, _) => Err(RequestError::Http(code).into()),
        }
    }
}

fn key(p: &Point) -> String {
    format!("{:.2},{:.2}", p.lat, p.lon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::countries::COUNTRIES;
    use crate::timeutil::stockholm;

    const FIXTURE: &str = include_str!("../tests/fixtures/met/locationforecast-compact.json");

    #[test]
    fn every_zone_has_points() {
        for c in COUNTRIES {
            for a in c.areas {
                let pts = points(a.name);
                assert!(!pts.is_empty(), "{} has no weather points", a.name);
                for p in pts {
                    assert!(p.weight > 0.0, "{}", p.name);
                    assert!((34.0..72.0).contains(&p.lat), "{}", p.name);
                    assert!((-10.0..32.0).contains(&p.lon), "{}", p.name);
                    // api.met.no answers 403 to coordinates with more than four decimals
                    for v in [p.lat, p.lon] {
                        assert_eq!((v * 100.0).round() / 100.0, v, "{}", p.name);
                    }
                }
            }
        }
        assert!(points("XX").is_empty());
    }

    #[test]
    fn parses_hours_and_six_hours() {
        let steps = parse(FIXTURE).unwrap();
        // Five hourly steps, then steps of six hours
        assert_eq!(
            steps.iter().map(|s| s.hours).collect::<Vec<_>>(),
            [1, 1, 1, 1, 1, 6, 6, 6, 6]
        );
        let first = &steps[0];
        assert_eq!(
            first.start,
            "2026-12-24T01:00:00Z"
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond()
        );
        assert_eq!(first.temperature, 3.9);
        assert_eq!(first.wind, Some(2.7));
        assert_eq!(first.cloud, Some(96.0));
        // An hourly step has the precipitation of its hour, and that of six hours beside it
        assert_eq!(
            (first.precipitation, first.six_hours),
            (Some(0.2), Some(1.3))
        );
        // The last hours before the change have no sum of six hours
        assert_eq!(
            (steps[4].precipitation, steps[4].six_hours),
            (Some(0.1), None)
        );
        // A step of six hours has the precipitation of all of them
        assert_eq!(steps[5].precipitation, Some(2.4));
        // The last entry has nothing after it: as long as the one before, without precipitation
        assert_eq!(steps[8].hours, 6);
        assert_eq!(steps[8].precipitation, None);
    }

    #[test]
    fn rejects_what_is_not_a_forecast() {
        assert!(parse("<html>").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"properties":{"timeseries":[]}}"#).is_err());
        // An entry without a temperature is left out
        let doc = r#"{"properties":{"timeseries":[
            {"time":"2026-12-24T15:00:00Z","data":{"instant":{"details":{"wind_speed":3.0}}}},
            {"time":"2026-12-24T16:00:00Z","data":{"instant":{"details":{"air_temperature":1.5}}}}
        ]}}"#;
        let steps = parse(doc).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].temperature, 1.5);
        assert_eq!(steps[0].wind, None);
    }

    fn step(start_h: i64, hours: i64, temperature: f64) -> Step {
        Step {
            start: start_h * HOUR_MS,
            hours,
            temperature,
            wind: Some(temperature.abs()),
            precipitation: Some(1.0),
            cloud: Some(50.0),
            six_hours: Some(3.0),
        }
    }

    #[test]
    fn combines_points_by_weight() {
        let a = Arc::new(vec![step(0, 1, 0.0), step(1, 1, 2.0), step(2, 1, 4.0)]);
        let b = Arc::new(vec![step(0, 1, 4.0), step(1, 6, 6.0)]);
        let c = combine(&[(3.0, a.clone()), (1.0, b)]);
        // Hour 2 is missing in the second point
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].temperature, 1.0);
        assert_eq!(c[0].precipitation, Some(1.0));
        // Steps of different lengths: the longer one, with the precipitation of six hours
        assert_eq!((c[1].hours, c[1].temperature), (6, 3.0));
        assert_eq!(c[1].precipitation, Some(3.0));
        assert_eq!(combine(&[(1.0, a.clone())]), *a);
        assert!(combine(&[]).is_empty());
        assert!(combine(&[(0.0, a)]).is_empty());
    }

    #[test]
    fn summarises_local_days() {
        let tz = stockholm();
        let midnight = |d: Date| local_midnight(&tz, d).timestamp().as_millisecond();
        let d = jiff::civil::date(2026, 12, 25);
        let mut steps = vec![];
        // The 25th hour by hour: -10 at night, -2 in the afternoon
        for h in 0..24 {
            steps.push(Step {
                start: midnight(d) + h * HOUR_MS,
                hours: 1,
                temperature: if (12..18).contains(&h) { -2.0 } else { -10.0 },
                wind: Some(h as f64),
                precipitation: Some(0.5),
                cloud: Some(100.0),
                six_hours: None,
            });
        }
        // The 26th in steps of six hours (00, 06, 12 and 18 UTC), the 27th only begun
        let utc = "2026-12-26T00:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        for i in 0..5 {
            steps.push(Step {
                start: utc + i * 6 * HOUR_MS,
                hours: 6,
                temperature: i as f64,
                wind: None,
                precipitation: (i < 4).then_some(1.0),
                cloud: Some(0.0),
                six_hours: None,
            });
        }
        let days = days(&tz, &steps);
        assert_eq!(days.len(), 3);
        let a = &days[0];
        assert_eq!(
            (a.date, a.hours, a.complete, a.resolution),
            (d, 24, true, 1)
        );
        assert_eq!(a.temp_avg, -8.0);
        assert_eq!((a.temp_min, a.temp_max), (-10.0, -2.0));
        assert_eq!((a.wind_avg, a.wind_max), (Some(11.5), Some(23.0)));
        assert_eq!(a.precipitation, Some(12.0));
        assert_eq!(a.cloud, Some(100.0));
        let b = &days[1];
        assert_eq!((b.hours, b.complete, b.resolution), (24, true, 6));
        assert_eq!(b.temp_avg, 1.5);
        assert_eq!((b.wind_avg, b.wind_max), (None, None));
        assert_eq!(b.precipitation, Some(4.0));
        let c = &days[2];
        assert_eq!((c.hours, c.complete), (6, false));
        assert_eq!(c.precipitation, None);
    }

    #[test]
    fn contact_comes_from_the_public_url() {
        // SPOTWEB_WEATHER_CONTACT is not set in the tests
        assert_eq!(
            contact(Some("https://example.test")).as_deref(),
            Some("https://example.test")
        );
        assert_eq!(contact(None), None);
    }

    #[test]
    fn http_dates() {
        let v = reqwest::header::HeaderValue::from_static("Thu, 24 Dec 2026 15:31:07 GMT");
        assert_eq!(
            http_date(Some(&v)),
            Some(
                "2026-12-24T15:31:07Z"
                    .parse::<jiff::Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        let bad = reqwest::header::HeaderValue::from_static("soon");
        assert_eq!(http_date(Some(&bad)), None);
        assert_eq!(http_date(None), None);
    }
}
