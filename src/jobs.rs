//! Data update jobs and the built in scheduler (replaces the Pup cron processes of 1.x).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan, ZonedDateTime};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

use crate::countries::{Area, Country, COUNTRIES};
use crate::db::queries::{self, AreaFailure, RunStatus};
use crate::timeutil::{
    add_days, day_ahead_end, interval_ms, local_date, local_midnight, market_tz, now_ms, stockholm,
    today, HOUR_MS,
};
use crate::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum)]
pub enum Job {
    Prices,
    Currency,
    Outages,
    Load,
    Production,
    Flows,
    Reservoirs,
    Schedules,
    Forecasts,
    Installed,
    Weather,
    Transmission,
}

impl Job {
    pub const ALL: [Job; 12] = [
        Job::Currency,
        Job::Prices,
        Job::Load,
        Job::Production,
        Job::Flows,
        Job::Outages,
        Job::Reservoirs,
        Job::Schedules,
        Job::Forecasts,
        Job::Installed,
        Job::Weather,
        Job::Transmission,
    ];

    pub fn name(&self) -> &'static str {
        match self {
            Job::Prices => "prices",
            Job::Currency => "currency",
            Job::Outages => "outages",
            Job::Load => "load",
            Job::Production => "production",
            Job::Flows => "flows",
            Job::Reservoirs => "reservoirs",
            Job::Schedules => "schedules",
            Job::Forecasts => "forecasts",
            Job::Installed => "installed",
            Job::Weather => "weather",
            Job::Transmission => "transmission",
        }
    }

    /// Cron expressions (with seconds) in the scheduler time zone. Same timing as 1.x pup.jsonc,
    /// plus a currency run after ECB publishes (around 16:00 CET).
    pub fn schedules(&self) -> &'static [Schedule] {
        const fn every_hour(minutes: &'static [i8]) -> Schedule {
            Schedule {
                minutes,
                hours: None,
            }
        }
        const fn at(hours: &'static [i8], minutes: &'static [i8]) -> Schedule {
            Schedule {
                minutes,
                hours: Some(hours),
            }
        }
        const PRICES: &[Schedule] = &[every_hour(&[0]), at(&[12], &[45]), at(&[13], &[15, 30, 45])];
        const CURRENCY: &[Schedule] = &[at(&[9], &[5]), at(&[16], &[20])];
        // In the afternoon again, for the news writer at 15:16: after the longest schedules run
        // from 13:10 (3600 s), and over before then even if this one takes its 3600 s
        const OUTAGES: &[Schedule] = &[at(&[8], &[5]), at(&[14], &[10])];
        const LOAD: &[Schedule] = &[every_hour(&[5])];
        const PRODUCTION: &[Schedule] = &[every_hour(&[50])];
        const FLOWS: &[Schedule] = &[every_hour(&[25])];
        // Weekly data, published some days after the week; one cheap request per zone a day
        const RESERVOIRS: &[Schedule] = &[at(&[10], &[35])];
        // After the day-ahead auction (results from about 12:45), and again for late publications
        const SCHEDULES: &[Schedule] = &[at(&[13, 15], &[10])];
        // The load forecast is published before the auction (by about 10:00), wind and solar
        // around 18:00; only what is missing is asked for again
        const FORECASTS: &[Schedule] = &[at(&[10, 18, 20], &[20])];
        // Yearly data: a request per zone only while this year is missing, and on Mondays
        const INSTALLED: &[Schedule] = &[at(&[4], &[40])];
        // MET Norway has a new forecast about every hour. Every third hour keeps the hours that
        // pass close to what the weather was, and is fresh for the news writer (15:16, 20:43)
        const WEATHER: &[Schedule] = &[at(&[2, 5, 8, 11, 14, 17, 20, 23], &[35])];
        // Slow, a request per direction of every border: in the morning, when little else
        // runs, and again before the prices of tomorrow and the news writer (15:16)
        const TRANSMISSION: &[Schedule] = &[at(&[6, 11], &[15])];
        match self {
            Job::Prices => PRICES,
            Job::Currency => CURRENCY,
            Job::Outages => OUTAGES,
            Job::Load => LOAD,
            Job::Production => PRODUCTION,
            Job::Flows => FLOWS,
            Job::Reservoirs => RESERVOIRS,
            Job::Schedules => SCHEDULES,
            Job::Forecasts => FORECASTS,
            Job::Installed => INSTALLED,
            Job::Weather => WEATHER,
            Job::Transmission => TRANSMISSION,
        }
    }

    fn timeout(&self) -> Duration {
        match self {
            Job::Currency => Duration::from_secs(180),
            Job::Outages => Duration::from_secs(3600),
            // The first run fetches the history since 2015, a year per request
            Job::Reservoirs => Duration::from_secs(1800),
            // Two kinds for each direction of every border; a run takes 900-1 750 s when
            // ENTSO-e is slow, and the next run is two hours later
            Job::Schedules => Duration::from_secs(3600),
            // A first run back-fills all history since 2021
            Job::Prices => Duration::from_secs(4 * 3600),
            // Two requests per border
            Job::Flows => Duration::from_secs(1800),
            // A request per direction of every border, 15-40 s each
            Job::Transmission => Duration::from_secs(3600),
            _ => Duration::from_secs(900),
        }
    }

    fn cache_realms(&self) -> &'static [&'static str] {
        match self {
            Job::Prices => &["spotprice"],
            Job::Currency => &["exrate", "spotprice", "spothist"],
            Job::Outages => &["outage"],
            Job::Load | Job::Production => &["load", "generation"],
            Job::Flows => &["flow"],
            Job::Reservoirs => &["reservoir"],
            Job::Schedules => &["plan"],
            Job::Forecasts => &["forecast"],
            Job::Installed => &["installed"],
            // Only read by the local API, which does not cache them
            Job::Weather | Job::Transmission => &[],
        }
    }
}

fn env_num<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

/// Pause after each ENTSO-e request, per worker (`SPOTWEB_REQUEST_DELAY_MS`, default 2000)
fn pause() -> Duration {
    static P: OnceLock<Duration> = OnceLock::new();
    if cfg!(test) {
        return Duration::ZERO;
    }
    *P.get_or_init(|| Duration::from_millis(env_num("SPOTWEB_REQUEST_DELAY_MS").unwrap_or(2000)))
}

/// Number of areas fetched at the same time (`SPOTWEB_ENTSOE_CONCURRENCY`, default 3).
/// ENTSO-e allows 400 requests per minute, the requests themselves take 20-30 s.
fn concurrency() -> usize {
    static C: OnceLock<usize> = OnceLock::new();
    *C.get_or_init(|| {
        env_num::<usize>("SPOTWEB_ENTSOE_CONCURRENCY")
            .unwrap_or(3)
            .clamp(1, 10)
    })
}

/// Retries of the whole job when it fails completely
const RETRIES: usize = 2;
const RETRY_DELAY: Duration = Duration::from_secs(120);
/// Retries of a single ENTSO-e request (timeouts, 5xx, 599, 429)
const AREA_RETRIES: usize = 2;
/// Wait before retrying a request; rate limiting (429/503) waits four times as long
fn area_retry_delay() -> Duration {
    if cfg!(test) {
        Duration::from_millis(10)
    } else {
        Duration::from_secs(15)
    }
}

#[derive(Default)]
pub struct JobLocks(HashMap<Job, Arc<Mutex<()>>>);

impl JobLocks {
    pub fn new() -> Self {
        Self(
            Job::ALL
                .iter()
                .map(|j| (*j, Arc::new(Mutex::new(()))))
                .collect(),
        )
    }
}

/// Result of a job that finished. Areas that failed make it `partial`.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Shown as it is in the public status: counts and words of our own, never the text of an
    /// error or anything else from outside (use [`crate::secrets::error_class`] for the kind)
    pub message: String,
    pub failures: Vec<AreaFailure>,
    /// Whether any stored data changed. When nothing did, the cache is kept as it is.
    pub changed: bool,
}

impl Outcome {
    fn status(&self) -> RunStatus {
        if self.failures.is_empty() {
            RunStatus::Ok
        } else {
            RunStatus::Partial
        }
    }
}

/// Run a job with overlap protection, timeout, retries and bookkeeping.
///
/// `scheduled` runs (from the scheduler) are retried when they fail completely and may do part
/// of the work per run (flows: half of the borders); manual runs do everything once.
pub async fn run(app: &App, job: Job, scheduled: bool) -> anyhow::Result<String> {
    let lock = app.job_locks.0.get(&job).expect("lock").clone();
    let Ok(_guard) = lock.try_lock() else {
        tracing::info!(job = job.name(), "already running, skipping");
        return Ok("skipped, already running".into());
    };
    let attempts = if scheduled { RETRIES + 1 } else { 1 };
    let mut last_err = None;
    for attempt in 1..=attempts {
        let id = app
            .db
            .run(move |c| Ok(queries::job_started(c, job.name(), now_ms())?))
            .await?;
        tracing::info!(job = job.name(), attempt, "job started");
        let t0 = Instant::now();
        let app2 = app.clone();
        let result = isolated(job.timeout(), async move {
            run_inner(&app2, job, scheduled).await
        })
        .await;
        // A failed run may have written part of its data before failing
        let changed = result.as_ref().map(|o| o.changed).unwrap_or(true);
        if changed {
            for realm in job.cache_realms() {
                app.cache.invalidate(realm);
            }
            if job != Job::Currency && job != Job::Outages {
                // New rows can change the best query plans
                if let Err(e) = app.db.run(|c| crate::db::optimize(c, false)).await {
                    tracing::warn!(error = %format!("{e:#}"), "database optimize failed");
                }
            }
            crate::web::data::warm(app, job.cache_realms()).await;
        }
        let (status, msg, failures) = match &result {
            Ok(o) => (o.status(), o.message.clone(), o.failures.clone()),
            Err(e) => (RunStatus::Failed, format!("{e:#}"), vec![]),
        };
        let m2 = msg.clone();
        app.db
            .run(move |c| {
                Ok(queries::job_finished(
                    c,
                    id,
                    now_ms(),
                    status,
                    &m2,
                    &failures,
                )?)
            })
            .await?;
        let secs = t0.elapsed().as_secs();
        match result {
            Ok(o) if o.failures.is_empty() => {
                tracing::info!(job = job.name(), secs, result = %o.message, "job done");
                return Ok(o.message);
            }
            Ok(o) => {
                let areas: Vec<&str> = o.failures.iter().map(|f| f.area.as_str()).collect();
                tracing::warn!(job = job.name(), secs, result = %o.message, failed = %areas.join(","), "job partially done");
                return Ok(o.message);
            }
            Err(e) => {
                tracing::error!(job = job.name(), attempt, secs, error = %msg, "job failed");
                last_err = Some(e);
                if attempt < attempts {
                    tokio::time::sleep(RETRY_DELAY).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("job failed")))
}

/// Aborts the task when dropped: on a timeout, and when the run itself is cancelled
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run `work` in its own task with a timeout, so a panic fails the run instead of leaving it
/// `running` (and taking the caller down with it)
async fn isolated<T: Send + 'static>(
    limit: Duration,
    work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
) -> anyhow::Result<T> {
    let mut task = AbortOnDrop(tokio::spawn(work));
    match tokio::time::timeout(limit, &mut task.0).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if e.is_panic() => Err(anyhow::anyhow!(
            "panicked: {}",
            panic_message(e.into_panic().as_ref())
        )),
        Ok(Err(e)) => Err(anyhow::anyhow!("aborted: {e}")),
        Err(_) => Err(anyhow::anyhow!("timed out after {limit:?}")),
    }
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> &str {
    p.downcast_ref::<&str>()
        .copied()
        .or_else(|| p.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

/// Wait until no job is running, at most `limit`. Returns `false` if some job was still running.
pub async fn wait_until_idle(app: &App, limit: Duration) -> bool {
    let all = async {
        for lock in app.job_locks.0.values() {
            let _ = lock.lock().await;
        }
    };
    tokio::time::timeout(limit, all).await.is_ok()
}

async fn run_inner(app: &App, job: Job, scheduled: bool) -> anyhow::Result<Outcome> {
    if !matches!(job, Job::Currency | Job::Weather) && !app.entsoe.has_token() {
        return Ok(Outcome {
            message: "skipped, no ENTSO-e API token (API_TOKEN)".into(),
            ..Default::default()
        });
    }
    match job {
        Job::Prices => update_prices(app).await,
        Job::Currency => update_currency(app).await,
        Job::Outages => update_outages(app).await,
        Job::Load => update_load(app).await,
        Job::Production => update_production(app).await,
        Job::Flows => update_flows(app, scheduled).await,
        Job::Reservoirs => update_reservoirs(app).await,
        Job::Schedules => update_schedules(app).await,
        Job::Forecasts => update_forecasts(app).await,
        Job::Installed => update_installed(app).await,
        Job::Weather => update_weather(app).await,
        Job::Transmission => update_transmission(app).await,
    }
}

async fn update_currency(app: &App) -> anyhow::Result<Outcome> {
    // The whole history (since 1999) once, when the stored rates do not reach back to the start of the price
    // history; then the last 90 days, which also fills days when spotweb was not running
    // ECB's first rates are from 4 Jan 1999 (some currencies start later, so the check uses USD)
    let start = utc_midnight(app.cfg.history_start.max(jiff::civil::date(1999, 1, 4)))?;
    let complete = app
        .db
        .run(move |c| Ok(queries::has_exchange_rate_history_from(c, start)?))
        .await?;
    let mut notes = Vec::new();
    let mut days = None;
    let mut full = false;
    if !complete {
        match crate::ecb::fetch_history().await {
            Ok(d) => {
                days = Some(d);
                full = true;
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "fetching the ECB rate history failed");
                // The summary is public: the kind of error only, the text is in the log
                notes.push(format!(
                    "history not read ({})",
                    crate::secrets::error_class(&format!("{e:#}"))
                ));
            }
        }
    }
    let days = match days {
        Some(d) => d,
        None => crate::ecb::fetch().await.context("fetching ECB rates")?,
    };
    let (first, latest) = (
        days.first().map(|d| d.date.clone()).unwrap_or_default(),
        days.last().map(|d| d.date.clone()).unwrap_or_default(),
    );
    let rows = days
        .into_iter()
        .map(|d| {
            Ok((
                utc_midnight(d.date.parse::<Date>().context("bad ECB date")?)?,
                d,
            ))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let n_days = rows.len();
    let (changed, removed) = app
        .db
        .run(move |c| {
            let refs: Vec<_> = rows
                .iter()
                .map(|(p, d)| (d.date.as_str(), *p, &d.entries))
                .collect();
            let changed = queries::insert_exchange_rate_days(c, &refs)?;
            // 1.x stored the rates at local midnight under the fetch date. ECB's own dates replace them.
            let removed = match (full, rows.first()) {
                (true, Some((p, _))) => queries::remove_v1_exchange_rates(c, *p)?,
                _ => 0,
            };
            Ok((changed, removed))
        })
        .await?;
    let mut message = if full {
        format!(
            "read ECB history {first}..{latest} ({n_days} days), {changed} rates added or changed"
        )
    } else if changed == 0 {
        format!("rates up to {latest} already stored")
    } else {
        format!("{changed} rates added or changed, latest {latest}")
    };
    if removed > 0 {
        message.push_str(&format!(", replaced {removed} rates imported from 1.x"));
    }
    for n in notes {
        message.push_str(&format!("; {n}"));
    }
    Ok(Outcome {
        message,
        changed: changed + removed > 0,
        ..Default::default()
    })
}

/// Midnight UTC of `d` in ms, where the rate of an ECB date is stored
fn utc_midnight(d: Date) -> anyhow::Result<i64> {
    Ok(d.to_zoned_datetime(TimeZone::UTC)?
        .timestamp()
        .as_millisecond())
}

/// How long to wait before a failed request to ENTSO-e or MET Norway is tried again, `None`
/// for errors that are not worth another try
fn retry_delay(e: &anyhow::Error) -> Option<Duration> {
    let base = area_retry_delay();
    crate::entsoe::retry_delay(e, base).or_else(|| crate::weather::retry_delay(e, base))
}

/// One ENTSO-e request with retries for transient errors, followed by the configured pause.
async fn request<T, F, Fut>(area: &str, what: &str, f: F) -> anyhow::Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = anyhow::Result<T>>,
{
    let mut attempt = 0;
    let result = loop {
        attempt += 1;
        match f().await {
            Ok(v) => break Ok(v),
            Err(e) => match retry_delay(&e) {
                Some(delay) if attempt <= AREA_RETRIES => {
                    tracing::warn!(
                        area,
                        attempt,
                        retry_in_s = delay.as_secs(),
                        error = %format!("{e:#}"),
                        "{what} request failed, retrying"
                    );
                    tokio::time::sleep(delay).await;
                }
                _ => break Err(e),
            },
        }
    };
    tokio::time::sleep(pause()).await;
    result
}

/// Run `f` for every bidding zone, at most [`concurrency`] at a time. Results are returned in
/// [`COUNTRIES`] order. Each area is logged at info level (or as a warning when it fails).
async fn for_each_area<T, F, Fut>(
    job: Job,
    f: F,
) -> Vec<(&'static Country, &'static Area, anyhow::Result<T>)>
where
    T: std::fmt::Display + Send + 'static,
    F: Fn(&'static Country, &'static Area) -> Fut,
    Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
{
    let sem = Arc::new(Semaphore::new(concurrency()));
    let mut set = JoinSet::new();
    let mut index = 0usize;
    for country in COUNTRIES {
        for area in country.areas {
            let fut = f(country, area);
            let sem = sem.clone();
            let i = index;
            index += 1;
            set.spawn(async move {
                let _permit = sem.acquire_owned().await.expect("semaphore");
                let t0 = Instant::now();
                let r = fut.await;
                let ms = t0.elapsed().as_millis() as u64;
                match &r {
                    Ok(v) => tracing::info!(job = job.name(), area = area.name, ms, "{v}"),
                    Err(e) => tracing::warn!(job = job.name(), area = area.name, ms, error = %format!("{e:#}"), "area failed"),
                }
                (i, country, area, r)
            });
        }
    }
    let mut out = Vec::with_capacity(index);
    while let Some(res) = set.join_next().await {
        match res {
            Ok(r) => out.push(r),
            Err(e) => tracing::error!(job = job.name(), error = %e, "area task panicked"),
        }
    }
    out.sort_by_key(|r| r.0);
    out.into_iter().map(|(_, c, a, r)| (c, a, r)).collect()
}

/// Sum the per-area results into an [`Outcome`]. Fails only when every area failed.
fn summarize<T>(
    results: &[(&'static Country, &'static Area, anyhow::Result<T>)],
    rows: impl Fn(&T) -> usize,
    what: &str,
) -> anyhow::Result<Outcome> {
    let mut total = 0;
    let mut failures = vec![];
    for (_, area, r) in results {
        match r {
            Ok(v) => total += rows(v),
            Err(e) => failures.push(AreaFailure {
                area: area.name.to_string(),
                error: format!("{e:#}"),
            }),
        }
    }
    if !results.is_empty() && failures.len() == results.len() {
        let list: Vec<String> = failures
            .iter()
            .map(|f| format!("{}: {}", f.area, f.error))
            .collect();
        anyhow::bail!("all {what} requests failed: {}", list.join("; "));
    }
    let mut message = format!("stored {total} {what} rows");
    if !failures.is_empty() {
        message.push_str(&format!(", {} areas failed", failures.len()));
    }
    Ok(Outcome {
        message,
        failures,
        changed: total > 0,
    })
}

/// Where to start fetching prices for an area so that everything up to `end` is stored.
/// `None` when the last stored interval already reaches the end (nothing to fetch).
/// A day whose last hour is stored counts as complete here; holes before the latest interval
/// are found by the completeness check in `area_prices`.
fn price_fetch_start(
    tz: &TimeZone,
    max_stored: Option<i64>,
    history_start: Date,
    end: &ZonedDateTime,
) -> Option<Date> {
    let Some(max) = max_stored else {
        return Some(history_start);
    };
    if max >= end.timestamp().as_millisecond() - HOUR_MS {
        return None;
    }
    let day = local_date(tz, max);
    let next = day.tomorrow().ok()?;
    if max >= local_midnight(tz, next).timestamp().as_millisecond() - HOUR_MS {
        Some(next)
    } else {
        Some(day)
    }
}

/// Time zone and hour of the earliest day-ahead auction (Switzerland's at 11:00 CET, the
/// European SDAC auction follows at 12:00 with results from about 12:45).
const AUCTION_EARLIEST_HOUR: i64 = 11;

/// Whether day-ahead prices for the local calendar day `day` can have been published at `now`.
/// They come from an auction the day before; asking ENTSO-e earlier only returns "no data".
fn day_ahead_published(day: Date, now: Timestamp) -> bool {
    let Ok(auction_day) = day.yesterday() else {
        return true;
    };
    let earliest = local_midnight(&market_tz(), auction_day).timestamp()
        + SignedDuration::from_hours(AUCTION_EARLIEST_HOUR);
    now >= earliest
}

struct PriceResult {
    rows: usize,
    requests: usize,
    /// Everything published so far is stored, the next day is not auctioned yet
    waiting: bool,
}

impl std::fmt::Display for PriceResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.waiting {
            write!(f, "prices up to date, next day not auctioned yet")
        } else if self.requests == 0 {
            write!(f, "prices up to date")
        } else {
            write!(
                f,
                "stored {} price rows ({} requests)",
                self.rows, self.requests
            )
        }
    }
}

/// Local days from `from` up to `end` (ms) that are not completely stored for `area`
async fn stored_incomplete_days(
    app: &App,
    area: &'static str,
    tz: &TimeZone,
    from: Date,
    end: i64,
) -> anyhow::Result<Vec<Date>> {
    let start = local_midnight(tz, from).timestamp().as_millisecond();
    let rows = app
        .db
        .run(move |c| Ok(queries::spot_rows(c, area, start, end - 1)?))
        .await?;
    let rows: Vec<(i64, i64)> = rows
        .iter()
        .map(|r| (r.time, interval_ms(&r.interval)))
        .collect();
    Ok(crate::price::incomplete_days(tz, &rows, from, end))
}

async fn area_prices(
    app: App,
    country: &'static Country,
    area: &'static Area,
    now: Timestamp,
) -> anyhow::Result<PriceResult> {
    let tz = country.timezone();
    // Up to and including tomorrow
    let end = day_ahead_end(&tz, now.as_millisecond(), 2);
    let name = area.name;
    let max = app
        .db
        .run(move |c| Ok(queries::max_spot_period(c, name)?))
        .await?;
    let mut res = PriceResult {
        rows: 0,
        requests: 0,
        waiting: false,
    };
    // Days up to the latest stored interval can have holes too (a day that failed while the next
    // one was stored, intervals dropped by 1.x, a first publication with only some of the day's
    // intervals); yesterday, today and tomorrow are fetched again while they are not complete.
    // `price_fetch_start` only looks at the latest interval, so a day-ahead publication with its
    // last hour but not every interval before it would otherwise wait until the day has begun.
    let recent = add_days(local_date(&tz, now.as_millisecond()), -1).max(app.cfg.history_start);
    let gap = stored_incomplete_days(&app, name, &tz, recent, end.timestamp().as_millisecond())
        .await?
        .first()
        .copied();
    let after_latest = price_fetch_start(&tz, max, app.cfg.history_start, &end);
    let Some(mut start_date) = [after_latest, gap].into_iter().flatten().min() else {
        return Ok(res);
    };
    if !day_ahead_published(start_date, now) {
        res.waiting = true;
        return Ok(res);
    }
    let end = end.timestamp();
    while local_midnight(&tz, start_date).timestamp() < end {
        let chunk_start = local_midnight(&tz, start_date).timestamp();
        let Ok(next) = start_date.checked_add(1.month()) else {
            break;
        };
        let chunk_end = local_midnight(&tz, next).timestamp().min(end);
        tracing::debug!(area = name, from = %chunk_start, to = %chunk_end, "fetching prices");
        res.requests += 1;
        let points = request(name, "price", || {
            app.entsoe
                .day_ahead_prices(area.eic, chunk_start, chunk_end)
        })
        .await?;
        if points.is_empty() {
            tracing::debug!(area = name, "no new prices");
            break;
        }
        let rows: Vec<(i64, String, f64)> = points
            .into_iter()
            .map(|p| (p.start, p.interval, p.value))
            .collect();
        let cid = country.id;
        res.rows += app
            .db
            .run(move |c| Ok(queries::upsert_spot(c, cid, name, &rows)?))
            .await?;
        start_date = next;
    }
    Ok(res)
}

async fn update_prices(app: &App) -> anyhow::Result<Outcome> {
    let results = for_each_area(Job::Prices, |country, area| {
        let app = app.clone();
        // The time when the area's turn comes, not when the job started
        async move { area_prices(app, country, area, Timestamp::now()).await }
    })
    .await;
    let skipped = results
        .iter()
        .filter(|r| matches!(&r.2, Ok(p) if p.requests == 0))
        .count();
    let mut o = summarize(&results, |p| p.rows, "price")?;
    if skipped > 0 {
        o.message
            .push_str(&format!(", {skipped} areas already complete"));
    }
    Ok(o)
}

/// Result of [`repair_prices`] for one area
#[derive(Default)]
struct Repair {
    skipped: bool,
    incomplete: usize,
    months: usize,
    rows: usize,
    remaining: Vec<Date>,
}

impl std::fmt::Display for Repair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.incomplete == 0 {
            return write!(f, "complete");
        }
        write!(
            f,
            "{} incomplete days, fetched {} months, stored {} price rows, {} still incomplete",
            self.incomplete,
            self.months,
            self.rows,
            self.remaining.len()
        )?;
        if !self.remaining.is_empty() {
            let shown: Vec<String> = self
                .remaining
                .iter()
                .take(5)
                .map(|d| d.to_string())
                .collect();
            let more = if self.remaining.len() > 5 {
                ", …"
            } else {
                ""
            };
            write!(f, " ({}{more})", shown.join(", "))?;
        }
        Ok(())
    }
}

/// Fetch again every month that has an incomplete day between the first stored day (or `from`)
/// and the end of today. The price job only looks at the last two days; this repairs older
/// holes, such as intervals with a price of exactly zero that 1.x did not store.
async fn area_repair(
    app: App,
    country: &'static Country,
    area: &'static Area,
    from: Date,
) -> anyhow::Result<Repair> {
    let tz = country.timezone();
    let end = day_ahead_end(&tz, now_ms(), 1).timestamp();
    let name = area.name;
    let start = local_midnight(&tz, from).timestamp().as_millisecond();
    let first = app
        .db
        .run(move |c| Ok(queries::min_spot_period(c, name, start)?))
        .await?;
    let Some(first) = first else {
        return Ok(Repair::default());
    };
    let first_day = local_date(&tz, first).max(from);
    let end_ms = end.as_millisecond();
    let days = stored_incomplete_days(&app, name, &tz, first_day, end_ms).await?;
    let months: std::collections::BTreeSet<Date> =
        days.iter().map(|d| d.first_of_month()).collect();
    let mut res = Repair {
        incomplete: days.len(),
        months: months.len(),
        ..Default::default()
    };
    for month in months {
        let chunk_start = local_midnight(&tz, month.max(first_day)).timestamp();
        let next = month.checked_add(1.month()).unwrap_or(month);
        let chunk_end = local_midnight(&tz, next).timestamp().min(end);
        let points = request(name, "price", || {
            app.entsoe
                .day_ahead_prices(area.eic, chunk_start, chunk_end)
        })
        .await?;
        let rows: Vec<(i64, String, f64)> = points
            .into_iter()
            .map(|p| (p.start, p.interval, p.value))
            .collect();
        let cid = country.id;
        res.rows += app
            .db
            .run(move |c| Ok(queries::upsert_spot(c, cid, name, &rows)?))
            .await?;
    }
    if res.incomplete > 0 {
        res.remaining = stored_incomplete_days(&app, name, &tz, first_day, end_ms).await?;
    }
    Ok(res)
}

/// `spotweb repair-prices`: fetch stored price history again where days are incomplete.
/// `areas` limits it to some areas (all when empty). Returns a report and whether an area failed.
pub async fn repair_prices(
    app: &App,
    from: Option<Date>,
    areas: &[String],
) -> anyhow::Result<(String, bool)> {
    if !app.entsoe.has_token() {
        anyhow::bail!("no ENTSO-e API token (API_TOKEN)");
    }
    let from = from.unwrap_or(app.cfg.history_start);
    let wanted: Vec<String> = areas.iter().map(|a| a.to_uppercase()).collect();
    if let Some(a) = wanted
        .iter()
        .find(|a| !COUNTRIES.iter().any(|c| c.area(a).is_some()))
    {
        anyhow::bail!("unknown area {a}");
    }
    let results = for_each_area(Job::Prices, |country, area| {
        let skip = !wanted.is_empty() && !wanted.iter().any(|a| a == area.name);
        let app = app.clone();
        async move {
            if skip {
                return Ok(Repair {
                    skipped: true,
                    ..Default::default()
                });
            }
            area_repair(app, country, area, from).await
        }
    })
    .await;
    let mut lines = Vec::new();
    let mut failed = false;
    let mut changed = false;
    for (_, area, r) in &results {
        match r {
            Ok(r) if r.skipped => {}
            Ok(r) => {
                changed |= r.rows > 0;
                lines.push(format!("{}: {r}", area.name));
            }
            Err(e) => {
                failed = true;
                lines.push(format!("{}: FAILED {e:#}", area.name));
            }
        }
    }
    if changed {
        app.cache.invalidate("spotprice");
    }
    Ok((lines.join("\n"), failed))
}

/// Yesterday and today (local time): the most that load, production and flows fetch.
fn recent_window(tz: &TimeZone) -> (Timestamp, Timestamp) {
    let t = today(tz);
    (
        local_midnight(tz, add_days(t, -1)).timestamp(),
        local_midnight(tz, add_days(t, 1)).timestamp(),
    )
}

/// Hours fetched again before the latest stored interval, for values that arrive late or
/// are revised shortly after.
const LOOKBACK_MS: i64 = 6 * HOUR_MS;
/// Local hour of the one run a day that fetches all of yesterday and today again, so values
/// that arrive or change later than [`LOOKBACK_MS`] are picked up as well.
const FULL_REFRESH_HOUR: i8 = 6;

fn local_hour(tz: &TimeZone, now: Timestamp) -> i8 {
    now.to_zoned_datetime(tz.clone()).hour()
}

/// Whether an hourly run at `now` is the daily full refresh
fn is_full_refresh(tz: &TimeZone, now: Timestamp) -> bool {
    local_hour(tz, now) == FULL_REFRESH_HOUR
}

/// What to fetch of the recent window, given the start of the latest stored interval.
/// Only the last few hours are fetched again, except when nothing is stored yet and on the
/// daily `full` refresh.
fn fetch_window(
    window: (Timestamp, Timestamp),
    latest: Option<i64>,
    now: Timestamp,
    full: bool,
) -> (Timestamp, Timestamp) {
    let (full_start, end) = window;
    let Some(latest) = latest else {
        return window;
    };
    if full {
        return window;
    }
    let floor_hour = |ms: i64| ms.div_euclid(HOUR_MS) * HOUR_MS;
    let start =
        floor_hour(latest.min(now.as_millisecond()) - LOOKBACK_MS).max(full_start.as_millisecond());
    match Timestamp::from_millisecond(start) {
        Ok(start) => (start, end),
        Err(_) => window,
    }
}

/// Recompute the country totals for every country where at least one area succeeded
async fn aggregate_countries<T>(
    app: &App,
    results: &[(&'static Country, &'static Area, anyhow::Result<T>)],
) -> anyhow::Result<()> {
    for country in COUNTRIES {
        if !results
            .iter()
            .any(|(c, _, r)| c.id == country.id && r.is_ok())
        {
            continue;
        }
        let since = recent_window(&country.timezone()).0.as_millisecond();
        let ids: Vec<&'static str> = country.areas.iter().map(|a| a.id).collect();
        app.db
            .run(move |c| Ok(queries::aggregate_country(c, country.cty, &ids, since)?))
            .await?;
    }
    Ok(())
}

/// Row count for the per-area log line
struct Rows(usize, &'static str);

impl std::fmt::Display for Rows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "stored {} {} rows", self.0, self.1)
    }
}

async fn update_production(app: &App) -> anyhow::Result<Outcome> {
    let results = for_each_area(Job::Production, |country, area| {
        let app = app.clone();
        async move {
            let tz = country.timezone();
            let id = area.id;
            let latest = app
                .db
                .run(move |c| Ok(queries::max_generation_period(c, id)?))
                .await?;
            let now = Timestamp::now();
            let (start, end) =
                fetch_window(recent_window(&tz), latest, now, is_full_refresh(&tz, now));
            let points = request(area.name, "generation", || {
                app.entsoe.generation(area.eic, start, end)
            })
            .await?;
            let rows: Vec<(i64, String, String, i64, f64)> = points
                .into_iter()
                .map(|p| (p.start, p.interval, p.psr, p.consumption as i64, p.value))
                .collect();
            let n = app
                .db
                .run(move |c| Ok(queries::upsert_generation(c, id, &rows)?))
                .await?;
            Ok(Rows(n, "generation"))
        }
    })
    .await;
    aggregate_countries(app, &results).await?;
    summarize(&results, |r| r.0, "generation")
}

async fn update_load(app: &App) -> anyhow::Result<Outcome> {
    let results = for_each_area(Job::Load, |country, area| {
        let app = app.clone();
        async move {
            let tz = country.timezone();
            let id = area.id;
            let latest = app
                .db
                .run(move |c| Ok(queries::max_load_period(c, id)?))
                .await?;
            let now = Timestamp::now();
            let (start, end) =
                fetch_window(recent_window(&tz), latest, now, is_full_refresh(&tz, now));
            let points =
                request(area.name, "load", || app.entsoe.load(area.eic, start, end)).await?;
            let rows: Vec<(i64, String, f64)> = points
                .into_iter()
                .map(|p| (p.start, p.interval, p.value))
                .collect();
            let n = app
                .db
                .run(move |c| Ok(queries::upsert_load(c, id, &rows)?))
                .await?;
            Ok(Rows(n, "load"))
        }
    })
    .await;
    aggregate_countries(app, &results).await?;
    summarize(&results, |r| r.0, "load")
}

async fn update_outages(app: &App) -> anyhow::Result<Outcome> {
    let start = Timestamp::now() - SignedDuration::from_hours(30 * 24);
    let end = Timestamp::now() + SignedDuration::from_hours(30 * 24);
    let results = for_each_area(Job::Outages, |country, area| {
        let app = app.clone();
        async move {
            let mut outages = request(area.name, "outage", || {
                app.entsoe.outages(area.eic, start, end)
            })
            .await?;
            for o in &mut outages {
                o.area = Some(area.name.to_string());
            }
            let cid = country.id;
            let n = app
                .db
                .run(move |c| Ok(queries::replace_outages(c, cid, &outages, now_ms())?))
                .await?;
            Ok(Rows(n, "outage"))
        }
    })
    .await;
    summarize(&results, |r| r.0, "outage")
}

/// First year fetched for a zone that has no reservoir data stored yet (ENTSO-e has it from 2015)
const RESERVOIR_HISTORY_YEAR: i16 = 2015;
/// Weeks fetched again on every run, for new and revised values
const RESERVOIR_RECENT_WEEKS: i64 = 8;

/// `(period, MWh)` of the weeks that have ended by `now`. A week is published after it ends,
/// so a value for the running week can only be the previous one repeated.
fn finished_weeks(points: Vec<crate::entsoe::Point>, now: i64) -> Vec<(i64, f64)> {
    const WEEK_MS: i64 = 7 * 24 * HOUR_MS;
    points
        .into_iter()
        .filter(|p| p.start + WEEK_MS <= now)
        .map(|p| (p.start, p.value))
        .collect()
}

/// Weekly reservoir filling per zone. Zones that do not report it answer "no data" and cost one
/// request a day. The first time a zone has data, its history is fetched a year at a time.
async fn update_reservoirs(app: &App) -> anyhow::Result<Outcome> {
    let results = for_each_area(Job::Reservoirs, |_country, area| {
        let app = app.clone();
        async move {
            let name = area.name;
            let stored = app
                .db
                .run(move |c| Ok(queries::max_reservoir_period(c, name)?))
                .await?;
            let now = Timestamp::now();
            let recent = now - SignedDuration::from_hours(RESERVOIR_RECENT_WEEKS * 7 * 24);
            let mut points = request(name, "reservoir", || {
                app.entsoe.reservoirs(area.eic, recent, now)
            })
            .await?;
            if stored.is_none() && !points.is_empty() {
                let mut year = RESERVOIR_HISTORY_YEAR;
                loop {
                    let start = jiff::civil::date(year, 1, 1)
                        .to_zoned_datetime(TimeZone::UTC)?
                        .timestamp();
                    if start >= recent {
                        break;
                    }
                    let end = jiff::civil::date(year + 1, 1, 1)
                        .to_zoned_datetime(TimeZone::UTC)?
                        .timestamp()
                        .min(recent);
                    points.extend(
                        request(name, "reservoir", || {
                            app.entsoe.reservoirs(area.eic, start, end)
                        })
                        .await?,
                    );
                    year += 1;
                }
            }
            let rows = finished_weeks(points, now.as_millisecond());
            // The recent weeks are asked for every time, so the answer replaces what is stored
            // for them (and removes weeks that earlier versions invented, see `finished_weeks`).
            // An empty answer (no data, or none yet) leaves the stored weeks alone.
            let replace_from = (!rows.is_empty()).then(|| recent.as_millisecond());
            let n = app
                .db
                .run(move |c| Ok(queries::replace_reservoir(c, name, replace_from, &rows)?))
                .await?;
            Ok(Rows(n, "reservoir"))
        }
    })
    .await;
    summarize(&results, |r| r.0, "reservoir")
}

/// Installed capacity per production type (A68) for this year, or last year while this year
/// is not published (early in the year). A zone with this year stored is asked again only on
/// Mondays, for corrections; zones that do not report it cost a request or two a day.
async fn update_installed(app: &App) -> anyhow::Result<Outcome> {
    let today = Timestamp::now().to_zoned_datetime(stockholm()).date();
    let monday = today.weekday() == jiff::civil::Weekday::Monday;
    let year = today.year();
    let results = for_each_area(Job::Installed, move |_country, area| {
        let app = app.clone();
        async move {
            let name = area.name;
            let stored = app
                .db
                .run(move |c| Ok(queries::installed_years(c, name)?))
                .await?;
            let mut n = 0;
            for y in [year, year - 1] {
                if stored.contains(&(y as i64)) && !(monday && y == year) {
                    // This year stored (and not Monday), or last year already there as fallback
                    break;
                }
                let rows = request(name, "installed", || {
                    app.entsoe.installed_capacity(area.eic, y)
                })
                .await?;
                if rows.is_empty() {
                    continue;
                }
                n += app
                    .db
                    .run(move |c| Ok(queries::upsert_installed(c, name, y as i64, &rows)?))
                    .await?;
                break;
            }
            Ok(Rows(n, "installed"))
        }
    })
    .await;
    summarize(&results, |r| r.0, "installed")
}

/// Planned values are kept this long, for looking back at how a day was planned
const PLAN_KEEP_DAYS: i64 = 90;

/// The hours of the weather are kept this long; the days (`weather_day`) are kept for good
const WEATHER_KEEP_DAYS: i64 = 45;

/// Weather forecasts from MET Norway for every zone: a request per point of the zone (see
/// [`crate::weather::points`]), none while the previous answer has not expired. A new forecast
/// replaces the stored hours from now on, and the zone's local days are summarised again from
/// yesterday on, so that a day that has ended gets its last value.
async fn update_weather(app: &App) -> anyhow::Result<Outcome> {
    use crate::weather::{combine, days, points};
    let Some(client) = app.weather.clone() else {
        return Ok(Outcome {
            message:
                "skipped, no contact for MET Norway (SPOTWEB_WEATHER_CONTACT or SPOTWEB_PUBLIC_URL)"
                    .into(),
            ..Default::default()
        });
    };
    // SQLite has one writer at a time: the zones take turns instead of waiting on each other
    let writing = Arc::new(Mutex::new(()));
    let results = for_each_area(Job::Weather, |country, area| {
        let (app, client, writing) = (app.clone(), client.clone(), writing.clone());
        async move {
            let name = area.name;
            let mut parts = vec![];
            let mut new = false;
            for p in points(name) {
                let (steps, fresh) = match client.unexpired(p) {
                    Some(steps) => (steps, false),
                    None => request(name, "weather", || client.forecast(p)).await?,
                };
                new |= fresh;
                parts.push((p.weight, steps));
            }
            if !new {
                return Ok(Rows(0, "weather"));
            }
            let steps = combine(&parts);
            let tz = country.timezone();
            let now = now_ms();
            let _turn = writing.lock().await;
            let n = app
                .db
                .run(move |c| {
                    let n = queries::replace_weather(c, name, &steps)?;
                    let from = local_midnight(&tz, add_days(local_date(&tz, now), -1))
                        .timestamp()
                        .as_millisecond();
                    let stored = queries::weather_steps(c, name, from, i64::MAX)?;
                    let days = days(&tz, &stored);
                    queries::upsert_weather_days(c, name, &days, now)?;
                    if let Some(last) = days.last() {
                        queries::remove_weather_days_after(c, name, &last.date.to_string())?;
                    }
                    Ok(n)
                })
                .await?;
            Ok(Rows(n, "weather"))
        }
    })
    .await;
    let mut outcome = summarize(&results, |r| r.0, "weather")?;
    let before = now_ms() - WEATHER_KEEP_DAYS * 24 * HOUR_MS;
    let pruned = app
        .db
        .run(move |c| Ok(queries::prune_weather(c, before)?))
        .await?;
    if pruned > 0 {
        outcome
            .message
            .push_str(&format!(", removed {pruned} old rows"));
    }
    Ok(outcome)
}

/// Day-ahead forecasts for today and tomorrow (local time of the zone): load (A65) and wind and
/// solar (A69), a request each. A forecast stored up to the end of tomorrow is not asked for again;
/// zones without one answer "no data" on every run.
async fn update_forecasts(app: &App) -> anyhow::Result<Outcome> {
    use crate::forecast::{psr_kind, LOAD, RENEWABLE};
    let results = for_each_area(Job::Forecasts, |country, area| {
        let app = app.clone();
        async move {
            let tz = country.timezone();
            let t = today(&tz);
            let start = local_midnight(&tz, t).timestamp();
            let end = local_midnight(&tz, add_days(t, 2)).timestamp();
            let done_from = end.as_millisecond() - HOUR_MS;
            let name = area.name;
            let (load_until, renewable_until) = app
                .db
                .run(move |c| {
                    Ok((
                        queries::max_forecast_period(c, name, &[LOAD])?,
                        queries::max_forecast_period(c, name, &RENEWABLE)?,
                    ))
                })
                .await?;
            let mut rows: Vec<(&'static str, i64, String, f64)> = vec![];
            if load_until.is_none_or(|l| l < done_from) {
                let points = request(name, "load forecast", || {
                    app.entsoe.load_forecast(area.eic, start, end)
                })
                .await?;
                rows.extend(
                    points
                        .into_iter()
                        .map(|p| (LOAD, p.start, p.interval, p.value)),
                );
            }
            if renewable_until.is_none_or(|l| l < done_from) {
                let points = request(name, "wind and solar forecast", || {
                    app.entsoe.wind_solar_forecast(area.eic, start, end)
                })
                .await?;
                rows.extend(
                    points
                        .into_iter()
                        .filter_map(|p| Some((psr_kind(&p.psr)?, p.start, p.interval, p.value))),
                );
            }
            let n = app
                .db
                .run(move |c| Ok(queries::upsert_forecast(c, name, &rows)?))
                .await?;
            Ok(Rows(n, "forecast"))
        }
    })
    .await;
    let mut outcome = summarize(&results, |r| r.0, "forecast")?;
    let before = Timestamp::now().as_millisecond() - PLAN_KEEP_DAYS * 24 * HOUR_MS;
    let pruned = app
        .db
        .run(move |c| Ok(queries::prune_forecast(c, before)?))
        .await?;
    if pruned > 0 {
        outcome
            .message
            .push_str(&format!(", removed {pruned} old rows"));
        outcome.changed = true;
    }
    Ok(outcome)
}

/// Day-ahead scheduled exchanges (A09) and transfer capacity (A61) for every direction of every
/// border, today and tomorrow (Stockholm time). A kind and direction that is stored up to the end
/// of tomorrow is not fetched again; capacity that a border does not publish (flow-based regions)
/// is asked for on every run, a request each.
async fn update_schedules(app: &App) -> anyhow::Result<Outcome> {
    use queries::PlanKind;
    let tz = stockholm();
    let t = today(&tz);
    let start = local_midnight(&tz, t).timestamp();
    let end = local_midnight(&tz, add_days(t, 2)).timestamp();
    let end_ms = end.as_millisecond();
    let sem = Arc::new(Semaphore::new(concurrency()));
    let mut set = JoinSet::new();
    for kind in [PlanKind::Schedule, PlanKind::Capacity] {
        for (from, to) in flow_borders(None) {
            let (Some(out_eic), Some(in_eic)) = (crate::flows::eic(from), crate::flows::eic(to))
            else {
                continue;
            };
            let app = app.clone();
            let sem = sem.clone();
            set.spawn(async move {
                let _permit = sem.acquire_owned().await.expect("semaphore");
                let name = format!("{}:{from}>{to}", kind.as_str());
                let r: anyhow::Result<Option<usize>> = async {
                    let latest = app
                        .db
                        .run(move |c| Ok(queries::max_plan_period(c, kind, from, to)?))
                        .await?;
                    if latest.is_some_and(|l| l >= end_ms - HOUR_MS) {
                        return Ok(None);
                    }
                    let points = request(&name, kind.as_str(), || async {
                        match kind {
                            PlanKind::Schedule => {
                                app.entsoe
                                    .scheduled_exchanges(out_eic, in_eic, start, end)
                                    .await
                            }
                            PlanKind::Capacity => {
                                app.entsoe
                                    .day_ahead_capacity(out_eic, in_eic, start, end)
                                    .await
                            }
                        }
                    })
                    .await?;
                    let rows: Vec<(i64, String, f64)> = points
                        .into_iter()
                        .map(|p| (p.start, p.interval, p.value))
                        .collect();
                    Ok(Some(
                        app.db
                            .run(move |c| Ok(queries::upsert_plan(c, kind, from, to, &rows)?))
                            .await?,
                    ))
                }
                .await;
                match &r {
                    Ok(Some(n)) => tracing::debug!(job = "schedules", what = %name, "stored {n} rows"),
                    Ok(None) => {}
                    Err(e) => tracing::warn!(job = "schedules", what = %name, error = %format!("{e:#}"), "request failed"),
                }
                (name, r)
            });
        }
    }
    let (mut total, mut skipped, mut requests) = (0, 0, 0);
    let mut failures = vec![];
    while let Some(res) = set.join_next().await {
        match res {
            Ok((_, Ok(Some(n)))) => {
                total += n;
                requests += 1;
            }
            Ok((_, Ok(None))) => skipped += 1,
            Ok((name, Err(e))) => {
                requests += 1;
                failures.push(AreaFailure {
                    area: name,
                    error: format!("{e:#}"),
                })
            }
            Err(e) => tracing::error!(job = "schedules", error = %e, "task panicked"),
        }
    }
    failures.sort_by(|a, b| a.area.cmp(&b.area));
    if requests > 0 && failures.len() == requests {
        anyhow::bail!(
            "all schedule requests failed: {}",
            failures.first().map(|f| f.error.as_str()).unwrap_or("")
        );
    }
    let before = Timestamp::now().as_millisecond() - PLAN_KEEP_DAYS * 24 * HOUR_MS;
    let pruned = app
        .db
        .run(move |c| Ok(queries::prune_plan(c, before)?))
        .await?;
    let mut message =
        format!("stored {total} planned rows ({requests} requests, {skipped} complete)");
    if !failures.is_empty() {
        message.push_str(&format!(", {} requests failed", failures.len()));
    }
    if pruned > 0 {
        message.push_str(&format!(", removed {pruned} old rows"));
    }
    Ok(Outcome {
        message,
        failures,
        changed: total > 0 || pruned > 0,
    })
}

/// Notices are asked for from yesterday to this many days ahead (Stockholm time)
const TRANSMISSION_AHEAD_DAYS: i64 = 15;
/// Notices that ended longer ago than this are removed
const TRANSMISSION_KEEP_DAYS: i64 = 120;

/// Unavailability of transmission infrastructure (A78) for every direction of every border,
/// from yesterday to [`TRANSMISSION_AHEAD_DAYS`] days ahead. What a direction answers replaces
/// its stored notices in that time (see [`queries::replace_transmission`]); a direction that
/// fails keeps what it had.
async fn update_transmission(app: &App) -> anyhow::Result<Outcome> {
    let tz = stockholm();
    let t = today(&tz);
    let start = local_midnight(&tz, add_days(t, -1)).timestamp();
    let end = local_midnight(&tz, add_days(t, TRANSMISSION_AHEAD_DAYS + 1)).timestamp();
    let sem = Arc::new(Semaphore::new(concurrency()));
    let mut set = JoinSet::new();
    for (from, to) in flow_borders(None) {
        let (Some(out_eic), Some(in_eic)) = (crate::flows::eic(from), crate::flows::eic(to)) else {
            continue;
        };
        let app = app.clone();
        let sem = sem.clone();
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore");
            let name = format!("{from}>{to}");
            let t0 = Instant::now();
            let r = request(&name, "transmission", || {
                app.entsoe.transmission_outages(out_eic, in_eic, start, end)
            })
            .await;
            let ms = t0.elapsed().as_millis() as u64;
            match &r {
                Ok(n) => tracing::info!(job = "transmission", border = %name, ms, "{} notices", n.len()),
                Err(e) => tracing::warn!(job = "transmission", border = %name, ms, error = %format!("{e:#}"), "border failed"),
            }
            (from, to, r)
        });
    }
    // The answers are stored here, one at a time, as they arrive
    let (mut directions, mut stored, mut inactive) = (0, 0, 0);
    let mut failures = vec![];
    let window_start = start.as_millisecond();
    while let Some(res) = set.join_next().await {
        match res {
            Ok((from, to, Ok(notices))) => {
                directions += 1;
                inactive += notices.iter().filter(|n| !n.active).count();
                stored += app
                    .db
                    .run(move |c| {
                        Ok(queries::replace_transmission(
                            c,
                            from,
                            to,
                            window_start,
                            &notices,
                            now_ms(),
                        )?)
                    })
                    .await?;
            }
            Ok((from, to, Err(e))) => failures.push(AreaFailure {
                area: format!("{from}>{to}"),
                error: format!("{e:#}"),
            }),
            Err(e) => tracing::error!(job = "transmission", error = %e, "task panicked"),
        }
    }
    failures.sort_by(|a, b| a.area.cmp(&b.area));
    if directions == 0 && !failures.is_empty() {
        anyhow::bail!(
            "all transmission requests failed: {}",
            failures.first().map(|f| f.error.as_str()).unwrap_or("")
        );
    }
    let before = now_ms() - TRANSMISSION_KEEP_DAYS * 24 * HOUR_MS;
    let pruned = app
        .db
        .run(move |c| Ok(queries::prune_transmission(c, before)?))
        .await?;
    let mut message = format!("stored {stored} notices from {directions} directions");
    if inactive > 0 {
        message.push_str(&format!(", {inactive} cancelled left out"));
    }
    if !failures.is_empty() {
        message.push_str(&format!(", {} directions failed", failures.len()));
    }
    if pruned > 0 {
        message.push_str(&format!(", removed {pruned} old notices"));
    }
    Ok(Outcome {
        message,
        failures,
        changed: stored > 0 || pruned > 0,
    })
}

/// Flows older than this are kept as hourly averages only (see [`queries::compact_flows`])
const FLOW_FULL_RESOLUTION_DAYS: i64 = 90;

/// Scheduled flow runs fetch every other border, alternating by hour, so each border is fetched
/// every second hour and the requests are spread evenly over the hourly runs.
const FLOW_GROUPS: usize = 2;

/// The borders a run fetches: all of them, or (scheduled) the group whose turn it is this hour.
/// Both directions of a border are always fetched together, so their net flow is consistent.
fn flow_borders(group: Option<usize>) -> impl Iterator<Item = (&'static str, &'static str)> {
    crate::flows::BORDERS
        .iter()
        .enumerate()
        .filter(move |(i, _)| group.is_none_or(|g| i % FLOW_GROUPS == g))
        .flat_map(|(_, &(a, b))| [(a, b), (b, a)])
}

/// Physical flows per border direction, at most yesterday and today (Stockholm time,
/// see [`fetch_window`]), at most [`concurrency`] requests at a time. Scheduled runs fetch
/// one [`FLOW_GROUPS`] group of borders per hour.
async fn update_flows(app: &App, scheduled: bool) -> anyhow::Result<Outcome> {
    let tz = stockholm();
    let window = recent_window(&tz);
    let now = Timestamp::now();
    let hour = local_hour(&tz, now) as usize;
    let group = scheduled.then_some(hour % FLOW_GROUPS);
    // Every group gets its daily full refresh in the hours starting at FULL_REFRESH_HOUR
    let full = hour / FLOW_GROUPS == FULL_REFRESH_HOUR as usize / FLOW_GROUPS;
    let sem = Arc::new(Semaphore::new(concurrency()));
    let mut set = JoinSet::new();
    for (from, to) in flow_borders(group) {
        let (Some(out_eic), Some(in_eic)) = (crate::flows::eic(from), crate::flows::eic(to)) else {
            continue;
        };
        let app = app.clone();
        let sem = sem.clone();
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore");
            let name = format!("{from}>{to}");
            let t0 = Instant::now();
            let r: anyhow::Result<usize> = async {
                let latest = app
                    .db
                    .run(move |c| Ok(queries::max_flow_period(c, from, to)?))
                    .await?;
                let (start, end) = fetch_window(window, latest, now, full);
                let points = request(&name, "flow", || {
                    app.entsoe.physical_flows(out_eic, in_eic, start, end)
                })
                .await?;
                let rows: Vec<(i64, String, f64)> = points
                    .into_iter()
                    .map(|p| (p.start, p.interval, p.value))
                    .collect();
                app.db
                    .run(move |c| Ok(queries::upsert_flows(c, from, to, &rows)?))
                    .await
            }
            .await;
            let ms = t0.elapsed().as_millis() as u64;
            match &r {
                Ok(n) => tracing::info!(job = "flows", border = %name, ms, "stored {n} flow rows"),
                Err(e) => tracing::warn!(job = "flows", border = %name, ms, error = %format!("{e:#}"), "border failed"),
            }
            (name, r)
        });
    }
    let mut results = vec![];
    while let Some(res) = set.join_next().await {
        match res {
            Ok(r) => results.push(r),
            Err(e) => tracing::error!(job = "flows", error = %e, "flow task panicked"),
        }
    }
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let mut total = 0;
    let mut failures = vec![];
    for (name, r) in &results {
        match r {
            Ok(n) => total += n,
            Err(e) => failures.push(AreaFailure {
                area: name.clone(),
                error: format!("{e:#}"),
            }),
        }
    }
    if !results.is_empty() && failures.len() == results.len() {
        anyhow::bail!(
            "all flow requests failed: {}",
            failures.first().map(|f| f.error.as_str()).unwrap_or("")
        );
    }
    let mut message = format!("stored {total} flow rows");
    if !failures.is_empty() {
        message.push_str(&format!(", {} directions failed", failures.len()));
    }
    // Once a day: keep full resolution for FLOW_FULL_RESOLUTION_DAYS, hourly averages after that
    if full {
        let before = now.as_millisecond() - FLOW_FULL_RESOLUTION_DAYS * 24 * 3_600_000;
        let removed = app
            .db
            .run(move |c| Ok(queries::compact_flows(c, before)?))
            .await?;
        if removed > 0 {
            message.push_str(&format!(", compacted {removed} old rows to hours"));
        }
    }
    Ok(Outcome {
        message,
        failures,
        changed: total > 0,
    })
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

/// When a job runs, in the scheduler time zone (`SPOTWEB_SCHEDULE_TZ`): at these minutes past
/// each of these hours, `None` meaning every hour.
#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    pub minutes: &'static [i8],
    pub hours: Option<&'static [i8]>,
}

impl Schedule {
    fn matches(&self, t: &ZonedDateTime) -> bool {
        self.minutes.contains(&t.minute()) && self.hours.is_none_or(|h| h.contains(&t.hour()))
    }
}

/// The first whole minute after `after` that matches one of `schedules` in `tz`. Minutes are
/// walked in real time, so on the DST change in autumn the repeated hour runs hourly jobs twice
/// (once per real hour) and in spring the skipped hour is skipped. Daily jobs are not in that hour.
pub fn next_run(schedules: &[Schedule], tz: &TimeZone, after: Timestamp) -> Option<Timestamp> {
    let minute = SignedDuration::from_mins(1);
    let start = after.as_second().div_euclid(60) * 60 + 60;
    let mut t = Timestamp::from_second(start).ok()?;
    // Every schedule repeats at least daily; two days covers a DST change
    for _ in 0..2 * 25 * 60 {
        let z = t.to_zoned_datetime(tz.clone());
        if schedules.iter().any(|s| s.matches(&z)) {
            return Some(t);
        }
        t = t.checked_add(minute).ok()?;
    }
    None
}

/// The running scheduler: one task per job
pub struct Scheduler {
    tasks: JoinSet<()>,
}

impl Scheduler {
    pub async fn shutdown(mut self) {
        self.tasks.shutdown().await;
    }
}

/// Wait until `t`. Sleeps in short steps so that a wall clock change (suspend, NTP) is noticed.
async fn sleep_until(t: Timestamp) {
    loop {
        let left = t.duration_since(Timestamp::now());
        if left <= SignedDuration::ZERO {
            return;
        }
        let step = left.min(SignedDuration::from_secs(30));
        tokio::time::sleep(step.unsigned_abs()).await;
    }
}

/// Start the scheduler, plus a catch-up run of currency and prices right away
pub async fn start_scheduler(app: App) -> anyhow::Result<Scheduler> {
    let tz = app.cfg.schedule_tz.clone();
    let mut tasks = JoinSet::new();
    for job in Job::ALL {
        let app = app.clone();
        let tz = tz.clone();
        tasks.spawn(async move {
            let mut after = Timestamp::now();
            while let Some(at) = next_run(job.schedules(), &tz, after) {
                sleep_until(at).await;
                // Runs are spawned so a long run does not delay the next tick; overlapping runs
                // of the same job are refused by its lock
                let app = app.clone();
                tokio::spawn(async move {
                    let _ = run(&app, job, true).await;
                });
                after = at;
            }
            tracing::error!(job = job.name(), "no next run time, job not scheduled");
        });
    }
    tracing::info!(tz = %tz.iana_name().unwrap_or("UTC"), "scheduler started");

    // Catch up right away instead of waiting for the next tick
    let app3 = app.clone();
    tasks.spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        // Detached like the scheduled runs, so stopping the scheduler does not cancel it mid-run
        tokio::spawn(async move {
            let _ = run(&app3, Job::Currency, false).await;
            let _ = run(&app3, Job::Prices, false).await;
        });
    });
    Ok(Scheduler { tasks })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Query, State};
    use axum::http::StatusCode;

    use super::*;
    use crate::countries::COUNTRIES;
    use crate::db::Db;

    use jiff::civil::date;

    /// `h` hours and `m` minutes (real time) after local midnight of `d`
    fn after_midnight(tz: &TimeZone, d: Date, h: i64, m: i64) -> Timestamp {
        local_midnight(tz, d).timestamp() + SignedDuration::from_mins(h * 60 + m)
    }

    #[test]
    fn only_finished_reservoir_weeks() {
        let week = 7 * 24 * HOUR_MS;
        let p = |start: i64| crate::entsoe::Point {
            start,
            interval: "P7D".into(),
            value: start as f64,
        };
        let now = 10 * week;
        let got = finished_weeks(vec![p(8 * week), p(9 * week), p(9 * week + 1)], now);
        assert_eq!(
            got,
            vec![(8 * week, 8.0 * week as f64), (9 * week, 9.0 * week as f64)]
        );
    }

    #[test]
    fn fetch_start_skips_complete_days() {
        let tz = stockholm();
        let hist = date(2021, 1, 1);
        // Today is 21 Nov, so everything up to the end of 22 Nov is wanted
        let end = &local_midnight(&tz, date(2026, 11, 23));
        let ms = |d: Date, h: i64, m: i64| after_midnight(&tz, d, h, m).as_millisecond();
        assert_eq!(price_fetch_start(&tz, None, hist, end), Some(hist));
        // Tomorrow fully stored at 15 minutes or 60 minutes: nothing to fetch
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 11, 22), 23, 45)), hist, end),
            None
        );
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 11, 22), 23, 0)), hist, end),
            None
        );
        // Today complete, tomorrow not published: only tomorrow is fetched
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 11, 21), 23, 45)), hist, end),
            Some(date(2026, 11, 22))
        );
        // Tomorrow partially stored: fetch it again
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 11, 22), 12, 0)), hist, end),
            Some(date(2026, 11, 22))
        );
        // DST change (25 hour day): last hour still starts at 23:00 local
        let end = &local_midnight(&tz, date(2026, 10, 26));
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 10, 25), 24, 0)), hist, end),
            None
        );
        assert_eq!(
            price_fetch_start(&tz, Some(ms(date(2026, 10, 25), 23, 0)), hist, end),
            Some(date(2026, 10, 25))
        );
    }

    #[test]
    fn day_ahead_waits_for_auction() {
        let brussels = |d: Date, h: i64, m: i64| after_midnight(&market_tz(), d, h, m);
        let tomorrow = date(2026, 11, 22);
        // Not auctioned yet in the morning
        assert!(!day_ahead_published(
            tomorrow,
            brussels(date(2026, 11, 21), 0, 0)
        ));
        assert!(!day_ahead_published(
            tomorrow,
            brussels(date(2026, 11, 21), 10, 59)
        ));
        // From the earliest auction on
        assert!(day_ahead_published(
            tomorrow,
            brussels(date(2026, 11, 21), 11, 0)
        ));
        assert!(day_ahead_published(
            tomorrow,
            brussels(date(2026, 11, 21), 13, 15)
        ));
        // Today and history are always published
        assert!(day_ahead_published(
            date(2026, 11, 21),
            brussels(date(2026, 11, 21), 0, 0)
        ));
        assert!(day_ahead_published(
            date(2021, 1, 1),
            brussels(date(2026, 11, 21), 0, 0)
        ));
        // Finland: 00:30 local is still the day before in Brussels, the day after tomorrow
        // (Finnish time) is not auctioned until 11:00 CET
        let helsinki = crate::timeutil::tz("Europe/Helsinki");
        let now = after_midnight(&helsinki, date(2026, 11, 22), 0, 30);
        assert!(!day_ahead_published(date(2026, 11, 23), now));
        assert!(day_ahead_published(date(2026, 11, 22), now));
    }

    #[test]
    fn fetch_window_refetches_only_recent_hours() {
        let tz = stockholm();
        let at = |d: Date, h: i64, m: i64| after_midnight(&tz, d, h, m);
        let window = (at(date(2026, 11, 20), 0, 0), at(date(2026, 11, 22), 0, 0));
        let now = at(date(2026, 11, 21), 14, 5);
        // Nothing stored: the whole window
        assert_eq!(fetch_window(window, None, now, false), window);
        // Latest at 12:45: from six hours before, rounded down to the hour
        let latest = at(date(2026, 11, 21), 12, 45).as_millisecond();
        assert_eq!(
            fetch_window(window, Some(latest), now, false),
            (at(date(2026, 11, 21), 6, 0), window.1)
        );
        // Latest long ago: never before the start of the window
        let old = at(date(2026, 11, 1), 0, 0).as_millisecond();
        assert_eq!(fetch_window(window, Some(old), now, false), window);
        // Latest in the future (bad data): based on now instead
        let future = at(date(2026, 11, 21), 23, 0).as_millisecond();
        assert_eq!(
            fetch_window(window, Some(future), now, false),
            (at(date(2026, 11, 21), 8, 0), window.1)
        );
        // The daily full refresh fetches the whole window again
        let six = at(date(2026, 11, 21), 6, 5);
        assert!(is_full_refresh(&tz, six));
        assert!(!is_full_refresh(&tz, now));
        assert_eq!(fetch_window(window, Some(latest), six, true), window);
    }

    #[test]
    fn schedule_next_runs() {
        let tz = stockholm();
        let local = |d: Date, h: i8, m: i8| {
            d.at(h, m, 0, 0)
                .to_zoned_datetime(tz.clone())
                .unwrap()
                .timestamp()
        };
        let d = date(2026, 11, 21);
        // Hourly at :05, strictly after the given time
        let s = Job::Load.schedules();
        assert_eq!(next_run(s, &tz, local(d, 10, 4)), Some(local(d, 10, 5)));
        assert_eq!(next_run(s, &tz, local(d, 10, 5)), Some(local(d, 11, 5)));
        // Prices: every hour, plus 12:45 and 13:15/13:30/13:45
        let s = Job::Prices.schedules();
        let mut t = local(d, 12, 1);
        let mut seen = vec![];
        for _ in 0..6 {
            t = next_run(s, &tz, t).unwrap();
            seen.push(t.to_zoned_datetime(tz.clone()).time().to_string());
        }
        assert_eq!(
            seen,
            ["12:45:00", "13:00:00", "13:15:00", "13:30:00", "13:45:00", "14:00:00"]
        );
        // Outages: 08:05 and 14:10
        let s = Job::Outages.schedules();
        assert_eq!(next_run(s, &tz, local(d, 8, 5)), Some(local(d, 14, 10)));
        assert_eq!(
            next_run(s, &tz, local(d, 14, 10)),
            Some(local(date(2026, 11, 22), 8, 5))
        );
        // Transmission outages: 06:15 and 11:15
        let s = Job::Transmission.schedules();
        assert_eq!(next_run(s, &tz, local(d, 6, 15)), Some(local(d, 11, 15)));
        assert_eq!(
            next_run(s, &tz, local(d, 11, 15)),
            Some(local(date(2026, 11, 22), 6, 15))
        );
        // Daily: currency at 09:05 and 16:20, local time on both sides of DST
        let s = Job::Currency.schedules();
        assert_eq!(
            next_run(s, &tz, local(d, 16, 20)),
            Some(local(date(2026, 11, 22), 9, 5))
        );
        let summer = date(2026, 7, 1);
        assert_eq!(
            next_run(s, &tz, local(summer, 10, 0)),
            Some(local(summer, 16, 20))
        );
        // Spring forward (29 Mar 2026, 02:00 -> 03:00): an hourly job runs every real hour
        let s = Job::Production.schedules();
        let before = local(date(2026, 3, 29), 1, 50);
        let next = next_run(s, &tz, before).unwrap();
        assert_eq!(next.duration_since(before).as_hours(), 1);
        assert_eq!(next.to_zoned_datetime(tz.clone()).hour(), 3);
        // Fall back (25 Oct 2026, 03:00 -> 02:00): 02:50 happens twice, both run
        let first = local(date(2026, 10, 25), 1, 50);
        let a = next_run(s, &tz, first).unwrap();
        let b = next_run(s, &tz, a).unwrap();
        assert_eq!(a.to_zoned_datetime(tz.clone()).hour(), 2);
        assert_eq!(b.to_zoned_datetime(tz.clone()).hour(), 2);
        assert_eq!(b.duration_since(a).as_hours(), 1);
    }

    #[test]
    fn flow_borders_alternate_between_two_groups() {
        use std::collections::HashSet;
        let all: Vec<_> = flow_borders(None).collect();
        assert_eq!(all.len(), crate::flows::directions().count());
        let a: HashSet<_> = flow_borders(Some(0)).collect();
        let b: HashSet<_> = flow_borders(Some(1)).collect();
        // Every direction in exactly one group, groups about the same size
        assert!(a.is_disjoint(&b));
        assert_eq!(a.len() + b.len(), all.len());
        assert!(a.len().abs_diff(b.len()) <= 2);
        // Both directions of a border in the same group
        for &(x, y) in &a {
            assert!(a.contains(&(y, x)));
        }
    }

    #[tokio::test]
    async fn isolated_catches_panic_and_timeout() {
        let r = isolated(Duration::from_secs(5), async { Ok(1) }).await;
        assert_eq!(r.unwrap(), 1);
        let r: anyhow::Result<()> = isolated(Duration::from_secs(5), async {
            panic!("boom {}", 42);
        })
        .await;
        assert_eq!(r.unwrap_err().to_string(), "panicked: boom 42");
        let r: anyhow::Result<()> = isolated(Duration::from_millis(10), async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(())
        })
        .await;
        assert!(r.unwrap_err().to_string().starts_with("timed out"));
    }

    #[test]
    fn retry_policy() {
        use crate::entsoe::RequestError as E;
        let base = Duration::from_secs(15);
        assert_eq!(E::UpstreamTimeout.retry_delay(base), Some(base));
        assert_eq!(E::Timeout(base).retry_delay(base), Some(base));
        assert_eq!(E::Http(502).retry_delay(base), Some(base));
        assert_eq!(E::RateLimited.retry_delay(base), Some(base * 4));
        assert_eq!(E::Http(503).retry_delay(base), Some(base * 4));
        assert_eq!(E::Unauthorized.retry_delay(base), None);
        assert_eq!(E::Http(400).retry_delay(base), None);
        assert!(E::UpstreamTimeout
            .to_string()
            .contains("upstream timeout (HTTP 599"));
        assert_eq!(
            crate::entsoe::retry_delay(&anyhow::anyhow!("bad xml"), base),
            None
        );
    }

    fn eic(name: &str) -> &'static str {
        COUNTRIES
            .iter()
            .flat_map(|c| c.areas)
            .find(|a| a.name == name)
            .unwrap()
            .eic
    }

    /// Prices for today and tomorrow (Stockholm), hourly
    fn price_doc() -> String {
        let tz = stockholm();
        let start = local_midnight(&tz, today(&tz)).timestamp();
        let end = local_midnight(&tz, add_days(today(&tz), 2)).timestamp();
        let hours = end.duration_since(start).as_hours();
        let points: String = (1..=hours)
            .map(|p| {
                format!("<Point><position>{p}</position><price.amount>{p}.5</price.amount></Point>")
            })
            .collect();
        format!(
            "<Publication_MarketDocument><TimeSeries><curveType>A01</curveType><Period>\
             <timeInterval><start>{}</start><end>{}</end></timeInterval><resolution>PT60M</resolution>{points}\
             </Period></TimeSeries></Publication_MarketDocument>",
            start.strftime("%Y-%m-%dT%H:%MZ"),
            end.strftime("%Y-%m-%dT%H:%MZ")
        )
    }

    #[derive(Clone, Default)]
    struct Mock {
        calls: Arc<parking_lot::Mutex<HashMap<String, usize>>>,
        total: Arc<AtomicUsize>,
    }

    /// SE1: 599 once, then prices. SE2: always 599. SE3: slower than the client timeout.
    /// SE4: 401. Everything else: no data.
    async fn entsoe_mock(
        State(m): State<Mock>,
        Query(q): Query<HashMap<String, String>>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        if q.get("documentType").is_some_and(|t| t == "A78") {
            return transmission_mock(&m, &q);
        }
        entsoe_area_mock(m, q).await.into_response()
    }

    async fn entsoe_area_mock(m: Mock, q: HashMap<String, String>) -> (StatusCode, String) {
        m.total.fetch_add(1, Ordering::Relaxed);
        let area = q.get("in_Domain").cloned().unwrap_or_default();
        let n = {
            let mut calls = m.calls.lock();
            let n = calls.entry(area.clone()).or_default();
            *n += 1;
            *n
        };
        let no_data = "<Acknowledgement_MarketDocument><Reason><code>999</code><text>No matching data found</text></Reason></Acknowledgement_MarketDocument>";
        let upstream_timeout = StatusCode::from_u16(599).unwrap();
        if area == eic("SE1") {
            if n == 1 {
                return (upstream_timeout, String::new());
            }
            return (StatusCode::OK, price_doc());
        }
        if area == eic("SE2") {
            return (upstream_timeout, String::new());
        }
        if area == eic("SE3") {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            return (StatusCode::OK, no_data.into());
        }
        if area == eic("SE4") {
            return (StatusCode::UNAUTHORIZED, String::new());
        }
        (StatusCode::OK, no_data.into())
    }

    const NO_DATA: &str = "<Acknowledgement_MarketDocument><Reason><code>999</code><text>No matching data found</text></Reason></Acknowledgement_MarketDocument>";

    /// An A78 document for NO2 -> DE-LU, `hours` from midnight UTC `days` days from today
    fn transmission_doc(mrid: &str, status: &str, days: i64, hours: (i64, i64), mw: f64) -> String {
        let midnight = now_ms() / (24 * HOUR_MS) * 24 * HOUR_MS + days * 24 * HOUR_MS;
        let time = |h: i64| crate::timeutil::ts(midnight + h * HOUR_MS).strftime("%Y-%m-%dT%H:%MZ");
        format!(
            "<Unavailability_MarketDocument><mRID>{mrid}</mRID><revisionNumber>2</revisionNumber><type>A78</type>\
             <createdDateTime>2026-12-23T19:23:25Z</createdDateTime>{status}\
             <unavailability_Time_Period.timeInterval><start>{from}</start><end>{to}</end></unavailability_Time_Period.timeInterval>\
             <TimeSeries><mRID>1</mRID><businessType>A53</businessType>\
             <in_Domain.mRID>{de}</in_Domain.mRID><out_Domain.mRID>{no2}</out_Domain.mRID><curveType>A03</curveType>\
             <Asset_RegisteredResource><name>Line 1</name><asset_PSRType.psrType>B21</asset_PSRType.psrType></Asset_RegisteredResource>\
             <Available_Period><timeInterval><start>{from}</start><end>{to}</end></timeInterval><resolution>PT1M</resolution>\
             <Point><position>1</position><quantity>{mw}</quantity></Point></Available_Period></TimeSeries>\
             <Reason><code>B19</code><text></text></Reason></Unavailability_MarketDocument>",
            from = time(hours.0),
            to = time(hours.1),
            de = crate::flows::eic("DE-LU").unwrap(),
            no2 = eic("NO2"),
        )
    }

    /// Transmission outages. NO2 > DE-LU: a zip with two active documents and a cancelled one.
    /// DE-LU > NO2: 599 once, then nothing. SE4 > DE-LU: 401. FI > SE3: a document about
    /// another border. Everything else: no data.
    fn transmission_mock(m: &Mock, q: &HashMap<String, String>) -> axum::response::Response {
        use axum::response::IntoResponse;
        use std::io::Write;
        m.total.fetch_add(1, Ordering::Relaxed);
        let (out, into) = (q["out_Domain"].as_str(), q["in_Domain"].as_str());
        let n = {
            let mut calls = m.calls.lock();
            let n = calls.entry(format!("{out}>{into}")).or_default();
            *n += 1;
            *n
        };
        let de = crate::flows::eic("DE-LU").unwrap();
        if (out, into) == (eic("NO2"), de) {
            let docs = [
                transmission_doc("T1", "", 1, (6, 16), 0.0),
                transmission_doc("T2", "", 2, (6, 16), 1444.0),
                transmission_doc(
                    "T3",
                    "<docStatus><value>A09</value></docStatus>",
                    1,
                    (6, 16),
                    700.0,
                ),
            ];
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opt = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                for (i, d) in docs.iter().enumerate() {
                    w.start_file(format!("{i}.xml"), opt).unwrap();
                    w.write_all(d.as_bytes()).unwrap();
                }
                w.finish().unwrap();
            }
            return ([("content-type", "application/zip")], buf.into_inner()).into_response();
        }
        if (out, into) == (de, eic("NO2")) && n == 1 {
            return StatusCode::from_u16(599).unwrap().into_response();
        }
        if (out, into) == (eic("SE4"), de) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if (out, into) == (eic("FI"), eic("SE3")) {
            return transmission_doc("T4", "", 1, (0, 24), 200.0).into_response();
        }
        NO_DATA.into_response()
    }

    async fn test_app(mock: Mock) -> App {
        let router = axum::Router::new()
            .route("/api", axum::routing::get(entsoe_mock))
            .with_state(mock);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let cfg = crate::Config {
            public_url: None,
            adsense: None,
            ga_id: None,
            webpulse_id: None,
            schedule_tz: stockholm(),
            history_start: today(&stockholm()),
            csp: crate::web::Csp::Enforce,
            api_rate_limit: None,
            trusted_proxies: vec![],
            news_bind: None,
            news_token: None,
        };
        let mut app = App::new(Db::open_memory(), cfg).unwrap();
        let entsoe = crate::entsoe::Client::with_endpoint(
            "token".into(),
            format!("http://{addr}/api"),
            Duration::from_millis(500),
        )
        .unwrap();
        Arc::get_mut(&mut app.0).unwrap().entsoe = entsoe;
        app
    }

    /// MET Norway: hourly steps from the hour that has begun, 48 of them. Stockholm answers
    /// 304 to `If-Modified-Since`, Tromsø 500 every time, and Oslo expires after a second.
    async fn met_mock(
        State(m): State<Mock>,
        Query(q): Query<HashMap<String, String>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        m.total.fetch_add(1, Ordering::Relaxed);
        let point = format!("{},{}", q["lat"], q["lon"]);
        *m.calls.lock().entry(point.clone()).or_default() += 1;
        assert!(
            headers["user-agent"]
                .to_str()
                .unwrap()
                .ends_with(" https://example.test"),
            "the User-Agent must say who is asking"
        );
        if point == "69.65,18.96" {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let modified = "Thu, 24 Dec 2026 14:17:42 GMT";
        let http_date = |t: Timestamp| t.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let expires = if point == "59.91,10.75" {
            http_date(Timestamp::now() + SignedDuration::from_secs(1))
        } else {
            http_date(Timestamp::now() + SignedDuration::from_hours(1))
        };
        if headers.get("if-modified-since").is_some() {
            assert_eq!(headers["if-modified-since"], modified);
            return (StatusCode::NOT_MODIFIED, [("expires", expires)]).into_response();
        }
        let first = now_ms() / HOUR_MS * HOUR_MS;
        let lat: f64 = q["lat"].parse().unwrap();
        let series: Vec<serde_json::Value> = (0..48)
            .map(|h| {
                serde_json::json!({
                    "time": crate::timeutil::iso_secs(crate::timeutil::ts(first + h * HOUR_MS)),
                    "data": {
                        "instant": { "details": { "air_temperature": 60.0 - lat, "wind_speed": 5.0 } },
                        "next_1_hours": { "details": { "precipitation_amount": 0.5 } },
                    },
                })
            })
            .collect();
        (
            [
                ("expires", expires),
                ("last-modified", modified.to_string()),
            ],
            serde_json::json!({ "properties": { "timeseries": series } }).to_string(),
        )
            .into_response()
    }

    #[tokio::test]
    async fn weather_job_stores_zones_and_respects_expiry() {
        let mock = Mock::default();
        let mut app = test_app(Mock::default()).await;
        // Without a contact there is no weather
        assert!(app.weather.is_none());
        let msg = run(&app, Job::Weather, false).await.unwrap();
        assert!(msg.starts_with("skipped, no contact"), "{msg}");

        let router = axum::Router::new()
            .route("/compact", axum::routing::get(met_mock))
            .with_state(mock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = crate::weather::Client::with_endpoint(
            "https://example.test",
            format!("http://{addr}/compact"),
            Duration::from_secs(5),
        )
        .unwrap();
        Arc::get_mut(&mut app.0).unwrap().weather = Some(client.clone());

        let points: usize = COUNTRIES
            .iter()
            .flat_map(|c| c.areas)
            .map(|a| crate::weather::points(a.name).len())
            .sum();
        let msg = run(&app, Job::Weather, false).await.unwrap();
        // NO4 fails (Tromsø, tried three times before Bodø is asked for), the rest is stored
        assert!(msg.contains("1 areas failed"), "{msg}");
        let calls = |p: &str| mock.calls.lock().get(p).copied().unwrap_or(0);
        assert_eq!(calls("69.65,18.96"), AREA_RETRIES + 1);
        assert_eq!(
            mock.total.load(Ordering::Relaxed),
            points - 2 + AREA_RETRIES + 1
        );
        let c = app.db.conn().unwrap();
        let se3 = queries::weather_steps(&c, "SE3", 0, i64::MAX).unwrap();
        assert_eq!(se3.len(), 48);
        // Stockholm (59.33, weight 3) and Göteborg (57.71, weight 2)
        let expected = 60.0 - (59.33 * 3.0 + 57.71 * 2.0) / 5.0;
        assert!((se3[0].temperature - expected).abs() < 1e-9, "{se3:?}");
        assert_eq!(se3[0].precipitation, Some(0.5));
        assert!(queries::weather_steps(&c, "NO4", 0, i64::MAX)
            .unwrap()
            .is_empty());
        // 48 hours from now on: today (begun) and all of tomorrow
        let days = queries::weather_days(&c, "SE3").unwrap();
        assert!(days.len() >= 2, "{days:?}");
        assert_eq!(days[0].date, today(&stockholm()));
        assert!(days[1].complete, "{days:?}");
        assert!((days[1].temp_avg - expected).abs() < 1e-9);
        assert_eq!(days[1].precipitation, Some(days[1].hours as f64 * 0.5));
        drop(c);

        // Again: nothing has expired but Oslo, which has nothing new (304), and NO4 is tried
        // again. Nothing is stored.
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let before = mock.total.load(Ordering::Relaxed);
        let msg = run(&app, Job::Weather, false).await.unwrap();
        assert!(msg.starts_with("stored 0 weather rows"), "{msg}");
        assert_eq!(calls("59.91,10.75"), 2);
        assert_eq!(calls("59.33,18.07"), 1);
        assert_eq!(
            mock.total.load(Ordering::Relaxed) - before,
            1 + AREA_RETRIES + 1
        );
        assert!(client
            .unexpired(&crate::weather::points("SE3")[0])
            .is_some());
    }

    #[tokio::test]
    async fn transmission_job_replaces_what_each_direction_answers() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let directions = crate::flows::directions().count();
        let day = 24 * HOUR_MS;
        let old = |mrid: &str, start: i64, end: i64| crate::transmission::Notice {
            mrid: mrid.into(),
            active: true,
            start: now_ms() + start * day,
            end: now_ms() + end * day,
            availability: vec![(now_ms() + start * day, now_ms() + end * day, 100.0)],
            ..Default::default()
        };
        {
            let mut c = app.db.conn().unwrap();
            // Stored earlier for NO2 > DE-LU: one that is no longer published, one that ended
            // before the time that is asked for, and one that ended long ago
            let stored = [
                old("GONE", 0, 3),
                old("ENDED", -30, -20),
                old("LONG-AGO", -200, -190),
            ];
            queries::replace_transmission(&mut c, "NO2", "DE-LU", 0, &stored, 1).unwrap();
            // The direction that fails keeps what it had
            queries::replace_transmission(&mut c, "SE4", "DE-LU", 0, &[old("KEPT", 0, 3)], 1)
                .unwrap();
        }
        let msg = run(&app, Job::Transmission, false).await.unwrap();
        assert_eq!(
            msg,
            format!(
                "stored 2 notices from {} directions, 1 cancelled left out, 1 directions failed, removed 1 old notices",
                directions - 1
            )
        );
        // A request per direction, and one more for the 599
        assert_eq!(mock.total.load(Ordering::Relaxed), directions + 1);
        let all = app
            .db
            .run(|c| Ok(queries::transmission_notices(c, 0, i64::MAX)?))
            .await
            .unwrap();
        let ids: Vec<(&str, &str, &str)> = all
            .iter()
            .map(|(f, t, n)| (f.as_str(), t.as_str(), n.mrid.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("NO2", "DE-LU", "ENDED"),
                ("NO2", "DE-LU", "T1"),
                ("NO2", "DE-LU", "T2"),
                ("SE4", "DE-LU", "KEPT"),
            ]
        );
        let t1 = &all[1].2;
        assert_eq!(t1.asset.as_deref(), Some("Line 1"));
        assert_eq!(
            t1.availability,
            vec![(t1.start, t1.start + 10 * HOUR_MS, 0.0)]
        );
        let runs = app
            .db
            .run(|c| Ok(queries::latest_job_runs(c)?))
            .await
            .unwrap();
        let r = runs.iter().find(|r| r.job == "transmission").unwrap();
        assert_eq!(r.status, RunStatus::Partial);
        assert_eq!(r.failures.len(), 1);
        assert!(r.failures[0].area.contains("SE4>DE-LU"));
        assert_eq!(&*r.failures[0].error, "unauthorized");
        // The same answers again change nothing
        let msg = run(&app, Job::Transmission, false).await.unwrap();
        assert!(msg.starts_with("stored 2 notices"), "{msg}");
        let again = app
            .db
            .run(|c| Ok(queries::transmission_notices(c, 0, i64::MAX)?))
            .await
            .unwrap();
        assert_eq!(again.len(), 4);
    }

    #[tokio::test]
    async fn flows_job_stores_every_direction() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let msg = run(&app, Job::Flows, false).await.unwrap();
        let directions = crate::flows::directions().count();
        // Every direction is requested once; SE1-SE4 in_Domain mocks fail or answer with prices,
        // which are not a flow document, the rest has no data
        assert!(mock.total.load(Ordering::Relaxed) >= directions);
        assert!(msg.starts_with("stored 0 flow rows"), "{msg}");
        let runs = app
            .db
            .run(|c| Ok(queries::latest_job_runs(c)?))
            .await
            .unwrap();
        let r = runs.iter().find(|r| r.job == "flows").unwrap();
        assert_eq!(r.status, RunStatus::Partial);
        assert!(r.failures.iter().all(|f| f.area.contains('>')));
        assert!(r
            .failures
            .iter()
            .any(|f| f.area.ends_with(">SE4") && &*f.error == "unauthorized"));
    }

    #[tokio::test]
    async fn prices_retry_partial_and_skip() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let msg = run(&app, Job::Prices, false).await.unwrap();
        let areas = COUNTRIES.iter().map(|c| c.areas.len()).sum::<usize>();
        let calls = |a: &str| mock.calls.lock().get(eic(a)).copied().unwrap_or(0);
        // SE1 recovered after one retry, SE2 and SE3 gave up after two retries, SE4 is not retried
        assert_eq!(calls("SE1"), 2);
        assert_eq!(calls("SE2"), 3);
        assert_eq!(calls("SE3"), 3);
        assert_eq!(calls("SE4"), 1);
        assert_eq!(calls("FI"), 1);
        assert_eq!(mock.total.load(Ordering::Relaxed), areas + 1 + 2 + 2);

        let tz = stockholm();
        let rows = local_midnight(&tz, add_days(today(&tz), 2))
            .timestamp()
            .duration_since(local_midnight(&tz, today(&tz)).timestamp())
            .as_hours() as usize;
        assert_eq!(msg, format!("stored {rows} price rows, 3 areas failed"));

        let runs = app
            .db
            .run(|c| Ok(queries::latest_job_runs(c)?))
            .await
            .unwrap();
        let r = runs.iter().find(|r| r.job == "prices").unwrap();
        assert_eq!(r.status, RunStatus::Partial);
        let failed: Vec<(&str, &str)> = r
            .failures
            .iter()
            .map(|f| (f.area.as_str(), f.error.as_str()))
            .collect();
        assert_eq!(failed.len(), 3);
        assert_eq!(failed[0].0, "SE2");
        assert_eq!(failed[0].1, "upstream_timeout");
        assert_eq!(failed[1].0, "SE3");
        assert_eq!(failed[1].1, "timeout");
        assert_eq!(failed[2].0, "SE4");
        assert_eq!(failed[2].1, "unauthorized");

        // Second run: SE1 is complete up to the end of tomorrow and is not fetched again
        run(&app, Job::Prices, false).await.unwrap();
        assert_eq!(calls("SE1"), 2);
        assert_eq!(calls("FI"), 2);
    }

    #[tokio::test]
    async fn repair_prices_fetches_incomplete_months() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let calls = |a: &str| mock.calls.lock().get(eic(a)).copied().unwrap_or(0);
        let tz = stockholm();
        let today_end = local_midnight(&tz, add_days(today(&tz), 1))
            .timestamp()
            .as_millisecond();
        // Today stored except one hour, tomorrow not at all
        let mut rows: Vec<(i64, String, f64)> = crate::entsoe::parse_prices(&price_doc())
            .unwrap()
            .into_iter()
            .filter(|p| p.start < today_end)
            .map(|p| (p.start, p.interval, p.value))
            .collect();
        rows.remove(3);
        app.db
            .run(move |c| Ok(queries::upsert_spot(c, "sv", "SE1", &rows)?))
            .await
            .unwrap();

        let err = repair_prices(&app, None, &["XX1".into()])
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "unknown area XX1");

        // Only SE1 is checked and fetched (after one retry); areas without data are left alone
        let (report, failed) = repair_prices(&app, None, &["se1".into(), "fi".into()])
            .await
            .unwrap();
        assert!(!failed);
        assert_eq!(calls("SE1"), 2);
        assert_eq!(mock.total.load(Ordering::Relaxed), 2);
        let lines: Vec<&str> = report.lines().collect();
        assert_eq!(lines.len(), 2, "{report}");
        assert!(
            lines[0].starts_with("SE1: 1 incomplete days, fetched 1 months, stored ")
                && lines[0].ends_with(", 0 still incomplete"),
            "{report}"
        );
        assert_eq!(lines[1], "FI: complete");

        // Nothing left to repair
        let (report, _) = repair_prices(&app, None, &["SE1".into()]).await.unwrap();
        assert_eq!(report, "SE1: complete");
        assert_eq!(calls("SE1"), 2);
    }

    #[tokio::test]
    async fn prices_refetch_hole_before_latest() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let calls = |a: &str| mock.calls.lock().get(eic(a)).copied().unwrap_or(0);
        // Today and tomorrow stored, except one hour of today
        let mut rows: Vec<(i64, String, f64)> = crate::entsoe::parse_prices(&price_doc())
            .unwrap()
            .into_iter()
            .map(|p| (p.start, p.interval, p.value))
            .collect();
        let all = rows.len();
        let hole = rows.remove(5).0;
        let count = || {
            app.db
                .run(|c| Ok(queries::spot_rows(c, "SE1", 0, i64::MAX)?.len()))
        };
        app.db
            .run(move |c| Ok(queries::upsert_spot(c, "sv", "SE1", &rows)?))
            .await
            .unwrap();
        assert_eq!(count().await.unwrap(), all - 1);

        // The latest interval is stored, but the hole is fetched again (after one retry)
        run(&app, Job::Prices, false).await.unwrap();
        assert_eq!(calls("SE1"), 2);
        assert_eq!(count().await.unwrap(), all);
        let stored = app
            .db
            .run(move |c| Ok(queries::spot_rows(c, "SE1", hole, hole)?))
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);

        // Complete now: not fetched again
        run(&app, Job::Prices, false).await.unwrap();
        assert_eq!(calls("SE1"), 2);
    }

    /// A first publication of tomorrow can have its last hour but not every interval before it
    /// (seen for the Italian zones: one quarter of each hour). It is fetched again the same day,
    /// not first when the day has begun.
    #[tokio::test]
    async fn prices_refetch_incomplete_tomorrow() {
        let mock = Mock::default();
        let app = test_app(mock.clone()).await;
        let calls = |a: &str| mock.calls.lock().get(eic(a)).copied().unwrap_or(0);
        let tz = stockholm();
        let day = today(&tz);
        let tomorrow = local_midnight(&tz, add_days(day, 1))
            .timestamp()
            .as_millisecond();
        // Today stored, and of tomorrow every other hour and the last one
        let all: Vec<(i64, String, f64)> = crate::entsoe::parse_prices(&price_doc())
            .unwrap()
            .into_iter()
            .map(|p| (p.start, p.interval, p.value))
            .collect();
        let last = all.last().unwrap().0;
        let rows: Vec<(i64, String, f64)> = all
            .iter()
            .filter(|r| r.0 < tomorrow || r.0 == last || (r.0 - tomorrow) / HOUR_MS % 2 == 0)
            .cloned()
            .collect();
        assert!(rows.len() < all.len());
        let count = || {
            app.db
                .run(|c| Ok(queries::spot_rows(c, "SE1", 0, i64::MAX)?.len()))
        };
        app.db
            .run(move |c| Ok(queries::upsert_spot(c, "sv", "SE1", &rows)?))
            .await
            .unwrap();

        // The time is given, so that the result does not depend on when the test runs
        let (country, area) = COUNTRIES
            .iter()
            .flat_map(|c| c.areas.iter().map(move |a| (c, a)))
            .find(|(_, a)| a.name == "SE1")
            .unwrap();
        let prices_at =
            |h, m| area_prices(app.clone(), country, area, after_midnight(&tz, day, h, m));

        // Before the auction nothing can have been published for tomorrow: not asked for
        let r = prices_at(10, 59).await.unwrap();
        assert!(r.waiting);
        assert_eq!(calls("SE1"), 0);

        // The last hour of tomorrow is stored, but the day is not complete (one retry in the mock)
        let r = prices_at(13, 15).await.unwrap();
        assert!(!r.waiting);
        assert_eq!(calls("SE1"), 2);
        assert_eq!(count().await.unwrap(), all.len());

        // Complete now: not fetched again
        let r = prices_at(13, 15).await.unwrap();
        assert_eq!(r.requests, 0);
        assert_eq!(calls("SE1"), 2);
    }
}
