//! Closed API of the local news service (`SPOTWEB_NEWS_BIND`, loopback only): views of the
//! site's own data that an external writer needs and that the public API does not give in
//! one piece. Everything here is built from data the site already publishes.
//!
//! - `GET /api/v2/local/outages`: outages with document id, zone, publication time and MW
//! - `GET /api/v2/local/day`: a day's prices for every zone, compared with the history
//! - `GET /api/v2/local/zones`: the state of every zone right now
//! - `GET /api/v2/local/month`: a month's average for every zone, compared with earlier months
//! - `GET /api/v2/local/year`: a year's average for every zone, compared with earlier years
//! - `GET /api/v2/local/outlook`: tomorrow's available capacity and scheduled exchange per zone
//! - `GET /api/v2/local/weather`: the weather forecast per zone, compared with the days before
//! - `GET /api/v2/local/transmission`: lines and cables between zones that are out on a day
//!
//! Prices are EUR/MWh, power MW, times ms since the epoch.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use jiff::ToSpan;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{data, WebState};
use crate::countries::{country as find_country, find_area, Area, Country, COUNTRIES};
use crate::db::queries::OutageDetail;
use crate::price::{Grouping, IntervalMode};
use crate::timeutil::{add_days, day_range, local_date, market_tz, now_ms, today, HOUR_MS};

const DAY_MS: i64 = 24 * HOUR_MS;

fn reply(status: StatusCode, body: Value) -> Response {
    let mut res = (status, axum::Json(body)).into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn bad(details: &str) -> Response {
    reply(
        StatusCode::BAD_REQUEST,
        json!({ "status": "error", "details": details }),
    )
}

fn failed(e: anyhow::Error) -> Response {
    tracing::error!(error = %format!("{e:#}"), "local api query failed");
    reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "status": "error", "details": "Query failed" }),
    )
}

/// Requires the news token on every local route
pub async fn require_token(State(st): State<WebState>, req: Request, next: Next) -> Response {
    if let Err((status, why)) = super::news::check_token(&st, req.headers()) {
        return reply(status, json!({ "status": "error", "details": why }));
    }
    next.run(req).await
}

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// `area=` or `country=` of a request. `Ok(None)` when neither is given.
fn scope(
    area: Option<&str>,
    country: Option<&str>,
) -> Result<Option<(&'static Country, Option<&'static Area>)>, Response> {
    match (area.map(str::trim), country.map(str::trim)) {
        (Some(a), _) if !a.is_empty() => match find_area(&a.to_uppercase()) {
            Some((c, a)) => Ok(Some((c, Some(a)))),
            None => Err(bad("Unknown area")),
        },
        (_, Some(c)) if !c.is_empty() => match find_country(&c.to_lowercase()) {
            Some(c) => Ok(Some((c, None))),
            None => Err(bad("Unknown country")),
        },
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Outages
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct OutageQuery {
    area: Option<String>,
    country: Option<String>,
    /// First and last day (`YYYY-MM-DD`, market time) the outages must overlap
    from: Option<String>,
    to: Option<String>,
    /// Only revisions published at or after this time (ms)
    published_since: Option<i64>,
}

/// Zone of an outage; documents stored before 2.10 have none, which is only certain for
/// countries with one zone
fn outage_area(o: &OutageDetail) -> Option<String> {
    o.area.clone().or_else(|| {
        let c = find_country(o.country.as_deref()?)?;
        (c.areas.len() == 1).then(|| c.areas[0].name.to_string())
    })
}

/// Lowest reported availability, and the availability at `now`
fn availability(o: &OutageDetail, now: i64) -> (Option<f64>, Option<f64>) {
    let min = o.availability.iter().map(|a| a.2).reduce(f64::min);
    let at_now = o
        .availability
        .iter()
        .find(|a| a.0 <= now && now < a.1)
        .map(|a| a.2);
    (min, at_now)
}

pub fn outage_json(o: &OutageDetail, now: i64) -> Value {
    let (min, at_now) = availability(o, now);
    let unavailable = |avail: Option<f64>| match (o.nominal_mw, avail) {
        (Some(n), Some(a)) => Some(r1((n - a).max(0.0))),
        _ => None,
    };
    let active = o.start.is_some_and(|s| s <= now) && o.end.is_some_and(|e| e > now);
    json!({
        "id": o.id,
        "ts": o.ts,
        "revision": o.revision,
        "published": o.published,
        "area": outage_area(o),
        "country": o.country,
        "type": o.business_type,
        "document_type": o.document_type,
        "start": o.start,
        "end": o.end,
        "active": active,
        "resource": o.resource_name,
        "location": o.location,
        "unit": o.psr_name,
        "fuel": o.psr_type,
        "nominal_mw": o.nominal_mw,
        "available_mw_min": min,
        "available_mw_now": if active { at_now } else { None },
        "unavailable_mw_max": unavailable(min),
        "unavailable_mw_now": if active { unavailable(at_now) } else { None },
        "reason_code": o.reason_code,
        "reason": o.reason_text,
        "availability": o.availability,
    })
}

/// `GET /api/v2/local/outages[?area=SE3|country=sv][&from=YYYY-MM-DD][&to=YYYY-MM-DD][&published_since=ms]`:
/// active (not cancelled or withdrawn) outages overlapping the days, default from now to 30 days
/// ahead, newest publication first
pub async fn outages(State(st): State<WebState>, Query(q): Query<OutageQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let tz = market_tz();
    let now = now_ms();
    let day = |s: &Option<String>| match s.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<Date>()
            .map(Some)
            .map_err(|_| bad("Day must be YYYY-MM-DD")),
    };
    let (from, to) = match (day(&q.from), day(&q.to)) {
        (Ok(f), Ok(t)) => (
            f.map_or(now, |d| day_range(&tz, d).0),
            t.map_or(now + 30 * DAY_MS, |d| day_range(&tz, d).1),
        ),
        (Err(r), _) | (_, Err(r)) => return r,
    };
    if to <= from {
        return bad("to is before from");
    }
    let country = sc.map(|s| s.0.id.to_string());
    let rows = match st
        .app
        .db
        .run(move |c| {
            Ok(crate::db::queries::outage_details(
                c,
                country.as_deref(),
                from,
                to,
            )?)
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return failed(e),
    };
    let area = sc.and_then(|s| s.1).map(|a| a.name);
    let out: Vec<Value> = rows
        .iter()
        .filter(|o| area.is_none_or(|a| outage_area(o).as_deref() == Some(a)))
        .filter(|o| {
            q.published_since
                .is_none_or(|s| o.published.is_some_and(|p| p >= s))
        })
        .map(|o| outage_json(o, now))
        .collect();
    reply(
        StatusCode::OK,
        json!({ "status": "ok", "from": from, "to": to, "unit": "MW", "data": out }),
    )
}

// ---------------------------------------------------------------------------
// Day summary
// ---------------------------------------------------------------------------

/// Daily average, min and max of a zone (EUR/MWh) from the start of the history
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DayStat {
    pub date: Date,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
}

/// End (ms) of the range the comparisons load: the end of the day after tomorrow, past the
/// last day-ahead prices there can be. It does not depend on the day or month asked for, so
/// every request for a zone shares the same cached history; the comparisons pick out the
/// days and months they need.
fn history_end(tz: &jiff::tz::TimeZone) -> i64 {
    day_range(tz, add_days(today(tz), 2)).1
}

/// Every stored day of a zone, from the start of the history
async fn history(app: &crate::App, c: &Country, a: &Area) -> anyhow::Result<Vec<DayStat>> {
    let tz = c.timezone();
    let from = day_range(&tz, app.cfg.history_start).0;
    let rows = data::spot_grouped(
        app,
        a.name,
        from,
        history_end(&tz),
        Grouping::Daily,
        &IntervalMode::Prefer(c.interval.into()),
        tz.clone(),
        None,
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some(DayStat {
                date: local_date(&tz, r.time?),
                avg: r.price,
                min: r.min,
                max: r.max,
            })
        })
        .collect())
}

/// Last day before `day` with an average at least (`high`) or at most as high, and the days in
/// between. `(None, n)` when no earlier day of the `n` days of history comes close.
fn since(before: &[DayStat], day: &DayStat, high: bool) -> Value {
    let hit = before.iter().rev().find(|d| {
        if high {
            d.avg >= day.avg
        } else {
            d.avg <= day.avg
        }
    });
    match hit {
        Some(d) => json!({ "date": d.date.to_string(), "days": (day.date - d.date).get_days() }),
        None => json!({ "date": null, "days": before.len(), "record": true }),
    }
}

/// Share (percent) of `days` with a lower average than `avg`; ties count half
fn percentile(days: &[&DayStat], avg: f64) -> Option<f64> {
    if days.is_empty() {
        return None;
    }
    let below = days.iter().filter(|d| d.avg < avg).count() as f64;
    let equal = days.iter().filter(|d| d.avg == avg).count() as f64;
    Some(r1((below + equal / 2.0) / days.len() as f64 * 100.0))
}

/// How a day compares with the days before it
pub fn compare(history: &[DayStat], day: &DayStat) -> Value {
    let before: Vec<DayStat> = history
        .iter()
        .filter(|d| d.date < day.date)
        .copied()
        .collect();
    let window = |days: i64| -> Vec<&DayStat> {
        let start = add_days(day.date, -days);
        before.iter().filter(|d| d.date >= start).collect()
    };
    let all: Vec<&DayStat> = before.iter().collect();
    let prev = before.last().filter(|d| d.date == add_days(day.date, -1));
    let week = window(7);
    let week_avg =
        (!week.is_empty()).then(|| week.iter().map(|d| d.avg).sum::<f64>() / week.len() as f64);
    let change = |base: f64| {
        json!({
            "avg": r3(base),
            "diff": r3(day.avg - base),
            "pct": (base.abs() >= 1.0).then(|| r1((day.avg - base) / base.abs() * 100.0)),
        })
    };
    json!({
        "days": before.len(),
        "first_day": before.first().map(|d| d.date.to_string()),
        "prev_day": prev.map(|p| change(p.avg)),
        "prev_7_days": week_avg.map(change),
        "high_since": since(&before, day, true),
        "low_since": since(&before, day, false),
        "percentile_30": percentile(&window(30), day.avg),
        "percentile_365": percentile(&window(365), day.avg),
        "percentile_all": percentile(&all, day.avg),
        "max_since": since(
            &before.iter().map(|d| DayStat { avg: d.max, ..*d }).collect::<Vec<_>>(),
            &DayStat { avg: day.max, ..*day },
            true,
        ),
        "min_since": since(
            &before.iter().map(|d| DayStat { avg: d.min, ..*d }).collect::<Vec<_>>(),
            &DayStat { avg: day.min, ..*day },
            false,
        ),
    })
}

/// Averages of a day's forecasts (without the hours, see `/api/v2/forecast`), `null` when the
/// zone has none that day
pub fn forecast_summary(d: &crate::forecast::Day) -> Value {
    if !d.has_data() {
        return Value::Null;
    }
    json!({
        "complete": d.complete,
        "load_mw": d.load,
        "wind_mw": d.wind,
        "solar_mw": d.solar,
        "residual_mw": d.residual,
        "residual_min": d.residual_min,
        "residual_max": d.residual_max,
        "renewable_share_pct": d.renewable_share,
        "price_correlation": d.price_correlation,
    })
}

/// One zone on one day: prices, cheapest and most expensive hour, negative prices and the
/// comparison with the history. `None` when the zone has no prices that day.
async fn zone_day(
    app: &crate::App,
    c: &Country,
    a: &Area,
    date: Date,
) -> anyhow::Result<Option<Value>> {
    let tz = c.timezone();
    let (from, to) = day_range(&tz, date);
    let rows = data::spot_selected(
        app,
        a.name,
        from,
        to,
        &IntervalMode::Prefer(c.interval.into()),
        tz.clone(),
    )
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let covered: i64 = rows.iter().map(|r| r.2).sum();
    let hist = history(app, c, a).await?;
    let Some(day) = hist.iter().find(|d| d.date == date).copied() else {
        return Ok(None);
    };
    let window = |rows: &[(i64, f64, i64)], sign: f64| {
        let w = crate::price::cheapest(rows, HOUR_MS, true)?;
        let last = w.last()?;
        Some(json!({
            "start": w.first()?.0,
            "end": last.0 + last.2,
            "avg": r3(sign * crate::price::weighted_avg(&w)?),
        }))
    };
    let forecast = data::forecast_day(app, c, a.name, date).await?;
    let negated: Vec<_> = rows.iter().map(|&(t, p, d)| (t, -p, d)).collect();
    let neg: Vec<_> = rows.iter().filter(|r| r.1 < 0.0).collect();
    Ok(Some(json!({
        "area": a.name,
        "long": a.long,
        "country": c.id,
        "complete": covered >= to - from + 1 - HOUR_MS,
        "covered_ms": covered,
        "interval": c.interval,
        "avg": r3(day.avg),
        "min": r3(day.min),
        "max": r3(day.max),
        "cheapest_hour": window(&rows, 1.0),
        "priciest_hour": window(&negated, -1.0),
        "negative": {
            "ms": neg.iter().map(|r| r.2).sum::<i64>(),
            "first": neg.first().map(|r| r.0),
            "last": neg.last().map(|r| r.0 + r.2),
        },
        "history": compare(&hist, &day),
        "forecast": forecast_summary(&forecast),
    })))
}

#[derive(Deserialize, Default)]
pub struct DayQuery {
    /// `YYYY-MM-DD`, local day of each zone; default today (market time)
    day: Option<String>,
    area: Option<String>,
    country: Option<String>,
}

/// `GET /api/v2/local/day[?day=YYYY-MM-DD][&area=SE3|country=sv]`: every zone's prices on the
/// day with the comparison with its history, and an overview of all zones with complete prices
pub async fn day(State(st): State<WebState>, Query(q): Query<DayQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let date = match q.day.as_deref().map(str::trim) {
        None | Some("") => today(&market_tz()),
        Some(d) => match d.parse::<Date>() {
            Ok(d) => d,
            Err(_) => return bad("Day must be YYYY-MM-DD"),
        },
    };
    let mut zones = vec![];
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            match zone_day(&st.app, c, a, date).await {
                Ok(Some(z)) => zones.push(z),
                Ok(None) => {}
                Err(e) => return failed(e),
            }
        }
    }
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "day": date.to_string(),
            "unit": "EUR/MWh",
            "overview": overview(&zones),
            "data": zones,
        }),
    )
}

/// Cheapest and most expensive zone, average and zones with negative prices, over the zones
/// with complete prices
pub fn overview(zones: &[Value]) -> Value {
    let complete: Vec<&Value> = zones.iter().filter(|z| z["complete"] == true).collect();
    let avg = |z: &&Value| z["avg"].as_f64().unwrap_or(f64::NAN);
    let pick = |z: Option<&&Value>| z.map(|z| json!({ "area": z["area"], "avg": z["avg"] }));
    let cheapest = complete.iter().min_by(|a, b| avg(a).total_cmp(&avg(b)));
    let priciest = complete.iter().max_by(|a, b| avg(a).total_cmp(&avg(b)));
    let mut sorted: Vec<f64> = complete.iter().map(avg).collect();
    sorted.sort_by(f64::total_cmp);
    let median = (!sorted.is_empty()).then(|| {
        let n = sorted.len();
        if n % 2 == 1 {
            sorted[n / 2]
        } else {
            (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
        }
    });
    json!({
        "zones": zones.len(),
        "complete": complete.len(),
        "cheapest": pick(cheapest),
        "priciest": pick(priciest),
        "average": (!sorted.is_empty()).then(|| r3(sorted.iter().sum::<f64>() / sorted.len() as f64)),
        "median": median.map(r3),
        "negative": complete
            .iter()
            .filter(|z| z["negative"]["ms"].as_i64().unwrap_or(0) > 0)
            .map(|z| z["area"].clone())
            .collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// Month
// ---------------------------------------------------------------------------

/// A month's average (`avg`) with the difference from `base`
fn change(avg: f64, base: f64) -> Value {
    json!({
        "avg": r3(base),
        "diff": r3(avg - base),
        "pct": (base.abs() >= 1.0).then(|| r1((avg - base) / base.abs() * 100.0)),
    })
}

fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// How a month compares with the months before it (`months`: first day and average of each
/// month, in order) and, day by day, with the same days of the month before (`days`: the
/// stored days, of which those of the two months are used)
pub fn compare_month(months: &[(Date, f64)], days: &[DayStat], month: Date) -> Option<Value> {
    let &(_, avg) = months.iter().find(|m| m.0 == month)?;
    let before: Vec<(Date, f64)> = months.iter().filter(|m| m.0 < month).copied().collect();
    let at = |d: Date| before.iter().find(|m| m.0 == d).map(|m| m.1);
    let prev = month.checked_sub(1.month()).ok()?;
    let year_ago = month.checked_sub(1.year()).ok()?;
    let in_month: Vec<&DayStat> = days
        .iter()
        .filter(|d| d.date.first_of_month() == month)
        .collect();
    // The same days of the previous month: day 1 up to the last stored day of this month
    let last = in_month.last()?.date.day();
    let same_days: Vec<f64> = days
        .iter()
        .filter(|d| d.date.first_of_month() == prev && d.date.day() <= last)
        .map(|d| d.avg)
        .collect();
    let since = |high: bool| {
        let hit = before
            .iter()
            .rev()
            .find(|m| if high { m.1 >= avg } else { m.1 <= avg });
        match hit {
            Some(m) => json!({
                "month": m.0.strftime("%Y-%m").to_string(),
                "months": (month.year() as i32 - m.0.year() as i32) * 12 + month.month() as i32 - m.0.month() as i32,
            }),
            None => json!({ "month": null, "months": before.len(), "record": true }),
        }
    };
    let pick =
        |d: Option<&&DayStat>| d.map(|d| json!({ "date": d.date.to_string(), "avg": r3(d.avg) }));
    Some(json!({
        "avg": r3(avg),
        "days": in_month.len(),
        "last_day": in_month.last().map(|d| d.date.to_string()),
        "cheapest_day": pick(in_month.iter().min_by(|a, b| a.avg.total_cmp(&b.avg))),
        "priciest_day": pick(in_month.iter().max_by(|a, b| a.avg.total_cmp(&b.avg))),
        "min": in_month.iter().map(|d| d.min).min_by(f64::total_cmp).map(r3),
        "max": in_month.iter().map(|d| d.max).max_by(f64::total_cmp).map(r3),
        "prev_month": at(prev).map(|b| change(avg, b)),
        "prev_month_same_days": mean(&same_days).map(|b| change(avg, b)),
        "same_month_last_year": at(year_ago).map(|b| change(avg, b)),
        "high_since": since(true),
        "low_since": since(false),
        "months": before.len(),
    }))
}

async fn zone_month(
    app: &crate::App,
    c: &Country,
    a: &Area,
    month: Date,
) -> anyhow::Result<Option<Value>> {
    let months: Vec<(Date, f64)> = averages(app, c, a, Grouping::Monthly)
        .await?
        .into_iter()
        .map(|(d, avg)| (d.first_of_month(), avg))
        .collect();
    let days = history(app, c, a).await?;
    let Some(mut v) = compare_month(&months, &days, month) else {
        return Ok(None);
    };
    let o = v.as_object_mut().expect("object");
    o.insert("area".into(), json!(a.name));
    o.insert("long".into(), json!(a.long));
    o.insert("country".into(), json!(c.id));
    Ok(Some(v))
}

#[derive(Deserialize, Default)]
pub struct MonthQuery {
    /// `YYYY-MM`; default this month (market time)
    month: Option<String>,
    area: Option<String>,
    country: Option<String>,
}

/// `GET /api/v2/local/month[?month=YYYY-MM][&area=SE3|country=sv]`: every zone's average of the
/// month (so far), compared with earlier months
pub async fn month(State(st): State<WebState>, Query(q): Query<MonthQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let this_month = today(&market_tz()).first_of_month();
    let month = match q.month.as_deref().map(str::trim) {
        None | Some("") => this_month,
        Some(m) => match format!("{m}-01").parse::<Date>() {
            Ok(d) if m.len() == 7 => d,
            _ => return bad("Month must be YYYY-MM"),
        },
    };
    // Only months there can be prices for; every other month is the same empty answer
    let first_month = st.app.cfg.history_start.first_of_month();
    if month < first_month || month > this_month {
        return bad(&format!(
            "Month must be from {} to {}",
            first_month.strftime("%Y-%m"),
            this_month.strftime("%Y-%m")
        ));
    }
    let mut zones = vec![];
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            match zone_month(&st.app, c, a, month).await {
                Ok(Some(z)) => zones.push(z),
                Ok(None) => {}
                Err(e) => return failed(e),
            }
        }
    }
    let pick = |z: Option<&Value>| z.map(|z| json!({ "area": z["area"], "avg": z["avg"] }));
    let avg = |z: &&Value| z["avg"].as_f64().unwrap_or(f64::NAN);
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "month": month.strftime("%Y-%m").to_string(),
            "unit": "EUR/MWh",
            "overview": {
                "zones": zones.len(),
                "cheapest": pick(zones.iter().min_by(|a, b| avg(a).total_cmp(&avg(b)))),
                "priciest": pick(zones.iter().max_by(|a, b| avg(a).total_cmp(&avg(b)))),
            },
            "data": zones,
        }),
    )
}

/// `GET /api/v2/month` on the public port: the same as the local view, cached for 5 minutes
pub async fn month_public(st: State<WebState>, q: Query<MonthQuery>) -> Response {
    let mut res = month(st, q).await;
    if res.status() == StatusCode::OK {
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=300"),
        );
    }
    res
}

// ---------------------------------------------------------------------------
// Year
// ---------------------------------------------------------------------------

/// How a year compares with the years before it (`years`: year and average, in order), from
/// the averages of its months (`months`: first day and average) and the stored days
pub fn compare_year(
    years: &[(i16, f64)],
    months: &[(Date, f64)],
    days: &[DayStat],
    year: i16,
) -> Option<Value> {
    let &(_, avg) = years.iter().find(|y| y.0 == year)?;
    let in_year: Vec<&DayStat> = days.iter().filter(|d| d.date.year() == year).collect();
    let last = in_year.last()?.date;
    // The same days of another year: 1 January up to the day this year has reached, so that a
    // year that is not over is compared with as much of the other one
    let same_days = |y: i16| -> Vec<&DayStat> {
        days.iter()
            .filter(|d| {
                d.date.year() == y && (d.date.month(), d.date.day()) <= (last.month(), last.day())
            })
            .collect()
    };
    let negative = |days: &[&DayStat]| days.iter().filter(|d| d.min < 0.0).count();
    let before: Vec<(i16, f64)> = years.iter().filter(|y| y.0 < year).copied().collect();
    let prev = before.iter().find(|y| y.0 == year - 1);
    let prev_same = same_days(year - 1);
    let since = |high: bool| {
        let hit = before
            .iter()
            .rev()
            .find(|y| if high { y.1 >= avg } else { y.1 <= avg });
        match hit {
            Some(y) => json!({ "year": y.0, "years": year - y.0 }),
            None => json!({ "year": null, "years": before.len(), "record": true }),
        }
    };
    let pick_day =
        |d: Option<&&DayStat>| d.map(|d| json!({ "date": d.date.to_string(), "avg": r3(d.avg) }));
    let in_months: Vec<&(Date, f64)> = months.iter().filter(|m| m.0.year() == year).collect();
    let month_json =
        |m: &&(Date, f64)| json!({ "month": m.0.strftime("%Y-%m").to_string(), "avg": r3(m.1) });
    Some(json!({
        "avg": r3(avg),
        "days": in_year.len(),
        "first_day": in_year.first().map(|d| d.date.to_string()),
        "last_day": last.to_string(),
        "cheapest_day": pick_day(in_year.iter().min_by(|a, b| a.avg.total_cmp(&b.avg))),
        "priciest_day": pick_day(in_year.iter().max_by(|a, b| a.avg.total_cmp(&b.avg))),
        "min": in_year.iter().map(|d| d.min).min_by(f64::total_cmp).map(r3),
        "max": in_year.iter().map(|d| d.max).max_by(f64::total_cmp).map(r3),
        "cheapest_month": in_months.iter().min_by(|a, b| a.1.total_cmp(&b.1)).map(month_json),
        "priciest_month": in_months.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(month_json),
        "months": in_months.iter().map(month_json).collect::<Vec<_>>(),
        "negative_days": negative(&in_year),
        "prev_year": prev.map(|y| change(avg, y.1)),
        "prev_year_same_days": (!prev_same.is_empty()).then(|| {
            let avgs: Vec<f64> = prev_same.iter().map(|d| d.avg).collect();
            let mut v = change(avg, mean(&avgs).unwrap_or_default());
            if let Some(o) = v.as_object_mut() {
                o.insert("days".into(), json!(prev_same.len()));
                o.insert("negative_days".into(), json!(negative(&prev_same)));
            }
            v
        }),
        "high_since": since(true),
        "low_since": since(false),
        "years": before
            .iter()
            .map(|y| json!({
                "year": y.0,
                "avg": r3(y.1),
                "days": days.iter().filter(|d| d.date.year() == y.0).count(),
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Averages of a zone per `grouping` from the start of the history: the local date each
/// period starts at, and its average
async fn averages(
    app: &crate::App,
    c: &Country,
    a: &Area,
    grouping: Grouping,
) -> anyhow::Result<Vec<(Date, f64)>> {
    let tz = c.timezone();
    let from = day_range(&tz, app.cfg.history_start).0;
    let rows = data::spot_grouped(
        app,
        a.name,
        from,
        history_end(&tz),
        grouping,
        &IntervalMode::Prefer(c.interval.into()),
        tz.clone(),
        None,
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| Some((local_date(&tz, r.time?), r.price)))
        .collect())
}

async fn zone_year(
    app: &crate::App,
    c: &Country,
    a: &Area,
    year: i16,
) -> anyhow::Result<Option<Value>> {
    let years: Vec<(i16, f64)> = averages(app, c, a, Grouping::Yearly)
        .await?
        .into_iter()
        .map(|(d, avg)| (d.year(), avg))
        .collect();
    let months: Vec<(Date, f64)> = averages(app, c, a, Grouping::Monthly)
        .await?
        .into_iter()
        .map(|(d, avg)| (d.first_of_month(), avg))
        .collect();
    let days = history(app, c, a).await?;
    let Some(mut v) = compare_year(&years, &months, &days, year) else {
        return Ok(None);
    };
    let o = v.as_object_mut().expect("object");
    o.insert("area".into(), json!(a.name));
    o.insert("long".into(), json!(a.long));
    o.insert("country".into(), json!(c.id));
    Ok(Some(v))
}

#[derive(Deserialize, Default)]
pub struct YearQuery {
    /// `YYYY`; default this year (market time)
    year: Option<String>,
    area: Option<String>,
    country: Option<String>,
}

/// `GET /api/v2/local/year[?year=YYYY][&area=SE3|country=sv]`: every zone's average of the
/// year (so far), compared with earlier years
pub async fn year(State(st): State<WebState>, Query(q): Query<YearQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let this_year = today(&market_tz()).year();
    let first_year = st.app.cfg.history_start.year();
    let year = match q.year.as_deref().map(str::trim) {
        None | Some("") => this_year,
        // Only years there can be prices for; every other year is the same empty answer
        Some(y) => match y.parse::<i16>() {
            Ok(y) if (first_year..=this_year).contains(&y) => y,
            _ => return bad(&format!("Year must be from {first_year} to {this_year}")),
        },
    };
    let mut zones = vec![];
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            match zone_year(&st.app, c, a, year).await {
                Ok(Some(z)) => zones.push(z),
                Ok(None) => {}
                Err(e) => return failed(e),
            }
        }
    }
    let pick = |z: Option<&Value>| z.map(|z| json!({ "area": z["area"], "avg": z["avg"] }));
    let avg = |z: &&Value| z["avg"].as_f64().unwrap_or(f64::NAN);
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "year": year,
            "unit": "EUR/MWh",
            "overview": {
                "zones": zones.len(),
                "cheapest": pick(zones.iter().min_by(|a, b| avg(a).total_cmp(&avg(b)))),
                "priciest": pick(zones.iter().max_by(|a, b| avg(a).total_cmp(&avg(b)))),
            },
            "data": zones,
        }),
    )
}

// ---------------------------------------------------------------------------
// Zone state
// ---------------------------------------------------------------------------

/// Zones (ours or outside) that share a border with `zone`
pub fn neighbours(zone: &str) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = crate::flows::BORDERS
        .iter()
        .filter_map(|&(a, b)| {
            if a == zone {
                Some(b)
            } else if b == zone {
                Some(a)
            } else {
                None
            }
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// `GET /api/v2/local/zones[?area=SE3|country=sv]`: every zone right now: price, today's and
/// tomorrow's average, generation per type, load, net flows per neighbour and reservoirs
pub async fn zones(State(st): State<WebState>, Query(q): Query<DayQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let app = &st.app;
    let (prices, gen, flows) = match (
        data::now_prices(app).await,
        data::current_generation_and_load(app).await,
        data::current_flows(app).await,
    ) {
        (Ok(p), Ok(g), Ok(f)) => (p, g, f),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return failed(e),
    };
    let mut out = vec![];
    let mut nuclear = serde_json::Map::new();
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        let tz = c.timezone();
        let t = today(&tz);
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            let mut days = BTreeMap::new();
            let mut forecast = serde_json::Map::new();
            for (k, d) in [("today", t), ("tomorrow", add_days(t, 1))] {
                match data::forecast_day(app, c, a.name, d).await {
                    Ok(f) => forecast.insert(k.into(), forecast_summary(&f)),
                    Err(e) => return failed(e),
                };
                let (from, to) = day_range(&tz, d);
                let rows = match data::spot_selected(
                    app,
                    a.name,
                    from,
                    to,
                    &IntervalMode::Prefer(c.interval.into()),
                    tz.clone(),
                )
                .await
                {
                    Ok(r) => r,
                    Err(e) => return failed(e),
                };
                let covered: i64 = rows.iter().map(|r| r.2).sum();
                days.insert(
                    k,
                    crate::price::weighted_avg(&rows).map(|avg| {
                        json!({
                            "day": d.to_string(),
                            "avg": r3(avg),
                            "min": rows.iter().map(|r| r.1).reduce(f64::min),
                            "max": rows.iter().map(|r| r.1).reduce(f64::max),
                            "complete": covered >= to - from + 1 - HOUR_MS,
                        })
                    }),
                );
            }
            let g = gen.iter().find(|g| g.area == a.id);
            let flows_now: BTreeMap<String, f64> = flows
                .borders
                .iter()
                .filter_map(|b| {
                    if b.from == a.name {
                        Some((b.to.clone(), b.value))
                    } else if b.to == a.name {
                        Some((b.from.clone(), -b.value))
                    } else {
                        None
                    }
                })
                .collect();
            let reservoir = match data::reservoirs(app, data::FlowScope::Area(a.name)).await {
                Ok(r) if r.latest.is_some() => {
                    let r = (*r).clone().at(now_ms());
                    json!({
                        "year": r.year, "week": r.week, "gwh": r.latest, "change": r.change,
                        "median": r.median, "vs_median_pct": r.vs_median_pct,
                        "share_of_max": r.share_of_max, "age_weeks": r.age_weeks, "stale": r.stale,
                    })
                }
                Ok(_) => Value::Null,
                Err(e) => return failed(e),
            };
            let installed = match data::installed_area(app, a.name).await {
                Ok(i) => i,
                Err(e) => return failed(e),
            };
            out.push(json!({
                "area": a.name,
                "long": a.long,
                "country": c.id,
                "timezone": tz.iana_name(),
                "interval": c.interval,
                "neighbours": neighbours(a.name),
                "price_now": prices.areas.get(a.name).map(|p| r3(*p)),
                "today": days.get("today"),
                "tomorrow": days.get("tomorrow"),
                "generation": g.map(|g| json!({
                    "period": g.period,
                    "interval": g.interval,
                    "total_mw": g.generation_total,
                    "load_mw": g.load_total,
                    "net_mw": g.net_generation,
                    "by_type_mw": g.mix.iter().cloned().collect::<BTreeMap<_, _>>(),
                    "derived": g.derived,
                })),
                "flows_mw": {
                    "updated": flows.updated,
                    "net_export": flows_now.values().sum::<f64>(),
                    "by_neighbour": flows_now,
                },
                "reservoir": reservoir,
                "forecast": forecast,
                "installed": installed.as_ref().as_ref().map(|(year, by)| json!({
                    "year": year,
                    "by_type_mw": by.iter().cloned().collect::<BTreeMap<_, _>>(),
                })),
                "utilization": utilization(
                    installed.as_ref().as_ref().map(|i| i.1.as_slice()),
                    g.map(|g| g.mix.as_slice()),
                ),
            }));
        }
        match data::nuclear(app, c).await {
            Ok(Some(s)) => {
                nuclear.insert(c.id.to_string(), json!(s));
            }
            Ok(None) => {}
            Err(e) => return failed(e),
        }
    }
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "time": now_ms(),
            "unit": { "price": "EUR/MWh", "power": "MW", "energy": "GWh" },
            "data": out,
            "nuclear": nuclear,
        }),
    )
}

// ---------------------------------------------------------------------------
// Outlook
// ---------------------------------------------------------------------------

/// `GET /api/v2/local/outlook[?day=YYYY-MM-DD][&area=SE3|country=sv]`: available generation
/// capacity per production type and the scheduled exchange per neighbour, for a day in market
/// time (default tomorrow), compared with the day before
pub async fn outlook(State(st): State<WebState>, Query(q): Query<DayQuery>) -> Response {
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let tz = market_tz();
    let date = match q.day.as_deref().map(str::trim) {
        None | Some("") => add_days(today(&tz), 1),
        Some(d) => match d.parse::<Date>() {
            Ok(d) => d,
            Err(_) => return bad("Day must be YYYY-MM-DD"),
        },
    };
    match outlook_zones(&st.app, sc, date).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => failed(e),
    }
}

async fn outlook_zones(
    app: &crate::App,
    sc: Option<(&'static Country, Option<&'static Area>)>,
    date: Date,
) -> anyhow::Result<Value> {
    use crate::db::queries;
    let tz = market_tz();
    let half_open = |d: Date| {
        let (from, last) = day_range(&tz, d);
        (from, last + 1)
    };
    let (day, prev) = (half_open(date), half_open(add_days(date, -1)));
    let plan = data::outlook_plan(app, prev.0, day.1).await?;
    let country = sc.map(|s| s.0.id);
    let (notices, groups, outages_updated) = app
        .db
        .run(move |c| {
            Ok((
                queries::outage_details(c, country, prev.0, day.1)?,
                queries::psr_groups(c)?,
                queries::last_successful_run(c, "outages")?,
            ))
        })
        .await?;
    // Outages are stored with the description of the production type
    let groups: BTreeMap<&str, &str> = groups
        .iter()
        .map(|(psr, g)| (crate::entsoe::psr_type_description(psr), g.as_str()))
        .collect();
    let mut by_zone: BTreeMap<String, BTreeMap<String, Vec<&OutageDetail>>> = BTreeMap::new();
    for o in &notices {
        let group = o.psr_type.as_deref().and_then(|p| groups.get(p));
        if let (Some(zone), Some(g)) = (outage_area(o), group) {
            by_zone
                .entry(zone)
                .or_default()
                .entry(g.to_string())
                .or_default()
                .push(o);
        }
    }
    let mut out = vec![];
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            let installed = data::installed_area(app, a.name).await?;
            let (year, by_type) = match installed.as_ref() {
                Some((y, by)) => (Some(*y), by.as_slice()),
                None => (None, &[][..]),
            };
            let none = BTreeMap::new();
            let zone_notices = by_zone.get(a.name).unwrap_or(&none);
            let capacity = crate::outlook::capacity(by_type, zone_notices, day, prev);
            out.push(json!({
                "area": a.name,
                "long": a.long,
                "country": c.id,
                "capacity": (!capacity.is_empty()).then(|| json!({
                    "installed_year": year,
                    "by_type": capacity,
                })),
                "planned_flows": crate::outlook::planned(
                    &plan, a.name, &neighbours(a.name), day, prev,
                ),
            }));
        }
    }
    Ok(json!({
        "status": "ok",
        "day": date.to_string(),
        "from": day.0,
        "to": day.1,
        "unit": { "power": "MW", "energy": "MWh" },
        "outages_updated": outages_updated,
        "data": out,
    }))
}

// ---------------------------------------------------------------------------
// Weather
// ---------------------------------------------------------------------------

fn weather_day_json(d: &crate::weather::Day) -> Value {
    json!({
        "date": d.date.to_string(),
        "complete": d.complete,
        "hours": d.hours,
        "resolution_hours": d.resolution,
        "temperature_c": { "avg": r1(d.temp_avg), "min": r1(d.temp_min), "max": r1(d.temp_max) },
        "wind_ms": { "avg": d.wind_avg.map(r1), "max": d.wind_max.map(r1) },
        "precipitation_mm": d.precipitation.map(r1),
        "cloud_pct": d.cloud.map(f64::round),
    })
}

/// The weather of `date` in a zone from its stored days: the day itself, how its average
/// temperature compares with the complete days before it, and the days after it
pub fn weather_zone(days: &[crate::weather::Day], date: Date) -> Value {
    use crate::weather::Day;
    let day = days.iter().find(|d| d.date == date);
    let before: Vec<&Day> = days
        .iter()
        .filter(|d| d.date < date && d.complete)
        .collect();
    let history = day.filter(|d| d.complete).map(|day| {
        // Differences are those of the rounded values, as a reader would work them out
        let avg = r1(day.temp_avg);
        let diff = |base: f64| r1(avg - r1(base));
        let last = |n: i64, at_least: usize| {
            let from = add_days(date, -n);
            let temps: Vec<f64> = before
                .iter()
                .filter(|d| d.date >= from)
                .map(|d| d.temp_avg)
                .collect();
            mean(&temps)
                .filter(|_| temps.len() >= at_least)
                .map(|m| json!({ "temperature_c": r1(m), "diff_c": diff(m), "days": temps.len() }))
        };
        let since = |colder: bool| {
            let hit = before.iter().rev().find(|d| {
                if colder {
                    r1(d.temp_avg) <= avg
                } else {
                    r1(d.temp_avg) >= avg
                }
            });
            match hit {
                Some(d) => json!({
                    "date": d.date.to_string(),
                    "days": (date - d.date).get_days(),
                    "temperature_c": r1(d.temp_avg),
                }),
                None => json!({ "date": null, "days": before.len(), "record": true }),
            }
        };
        json!({
            "days": before.len(),
            "first": before.first().map(|d| d.date.to_string()),
            "prev_day": before
                .last()
                .filter(|d| d.date == add_days(date, -1))
                .map(|d| json!({ "temperature_c": r1(d.temp_avg), "diff_c": diff(d.temp_avg) })),
            "prev_7_days": last(7, 4),
            "prev_30_days": last(30, 20),
            "coldest_since": (!before.is_empty()).then(|| since(true)),
            "warmest_since": (!before.is_empty()).then(|| since(false)),
        })
    });
    json!({
        "day": day.map(weather_day_json),
        "history": history,
        "ahead": days
            .iter()
            .filter(|d| d.date > date)
            .map(weather_day_json)
            .collect::<Vec<_>>(),
    })
}

/// `GET /api/v2/local/weather[?day=YYYY-MM-DD][&area=SE3|country=sv]`: the weather forecast
/// from MET Norway for a local day of every zone (default tomorrow, CET), compared with the
/// days before it, and the days after it as far as the forecast reaches
pub async fn weather(State(st): State<WebState>, Query(q): Query<DayQuery>) -> Response {
    use crate::db::queries;
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let now = now_ms();
    let date = match q.day.as_deref().map(str::trim) {
        None | Some("") => add_days(today(&market_tz()), 1),
        Some(d) => match d.parse::<Date>() {
            Ok(d) => d,
            Err(_) => return bad("Day must be YYYY-MM-DD"),
        },
    };
    let zones: Vec<(&'static Country, &'static Area)> = COUNTRIES
        .iter()
        .flat_map(|c| c.areas.iter().map(move |a| (c, a)))
        .filter(|(c, a)| match sc {
            Some((sc, Some(sa))) => sc.id == c.id && sa.name == a.name,
            Some((sc, None)) => sc.id == c.id,
            None => true,
        })
        .collect();
    let loaded = st
        .app
        .db
        .run(move |c| {
            let mut out = vec![];
            for (country, area) in zones {
                out.push((country, area, queries::weather_days(c, area.name)?));
            }
            Ok((out, queries::last_successful_run(c, "weather")?))
        })
        .await;
    let (zones, updated) = match loaded {
        Ok(v) => v,
        Err(e) => return failed(e),
    };
    let data: Vec<Value> = zones
        .iter()
        .map(|(c, a, days)| {
            let mut zone = json!({
                "area": a.name,
                "long": a.long,
                "country": c.id,
                // A day that has not ended in the zone is a forecast, an earlier one the last
                // forecast made for each of its hours
                "forecast": date >= local_date(&c.timezone(), now),
                "points": crate::weather::points(a.name)
                    .iter()
                    .map(|p| json!({ "name": p.name, "lat": p.lat, "lon": p.lon, "weight": p.weight }))
                    .collect::<Vec<_>>(),
            });
            if let (Some(zone), Value::Object(weather)) =
                (zone.as_object_mut(), weather_zone(days, date))
            {
                zone.extend(weather);
            }
            zone
        })
        .collect();
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "day": date.to_string(),
            "source": crate::weather::SOURCE,
            "license": crate::weather::LICENSE,
            "unit": { "temperature": "°C", "wind": "m/s", "precipitation": "mm", "cloud": "%" },
            "updated": updated,
            "data": data,
        }),
    )
}

// ---------------------------------------------------------------------------
// Transmission
// ---------------------------------------------------------------------------

/// Notices this far back count for `highest_stated_mw`
const TRANSMISSION_BACK_DAYS: i64 = 90;
/// Measured flows this far back count for `highest_flow_mw`
const TRANSMISSION_FLOW_DAYS: i64 = 365;
/// Notices that start this long after the day are listed under `ahead`
const TRANSMISSION_AHEAD_DAYS: i64 = 14;

fn min_max(min: Option<f64>, max: Option<f64>) -> Value {
    match (min, max) {
        (Some(min), Some(max)) => json!({ "min": r1(min), "max": r1(max) }),
        _ => Value::Null,
    }
}

/// One direction of a border on the day `[day.0, day.1)`, from every stored notice of the
/// direction, its scheduled exchange in the day (`(start of the hour, MW)`) and the highest
/// flow measured in the direction. `prev` is the day before. `None` without a notice that
/// states something in the day or in the [`TRANSMISSION_AHEAD_DAYS`] days after it.
pub fn transmission_direction(
    notices: &[&crate::transmission::Notice],
    day: (i64, i64),
    prev: (i64, i64),
    schedule: &[(i64, f64)],
    highest_flow: Option<f64>,
) -> Option<Value> {
    use crate::transmission::{self as tr, Notice};
    fn kind(n: &Notice) -> Option<&str> {
        n.business_type.as_deref().map(tr::kind)
    }
    fn asset_type(n: &Notice) -> Option<&str> {
        n.asset_type.as_deref().map(tr::asset_type_description)
    }
    let today: Vec<&Notice> = notices
        .iter()
        .copied()
        .filter(|n| n.stated(day.0, day.1).is_some())
        .collect();
    // What comes after the day: notices that start then, and notices of the day that state
    // less later on than they do in the day
    let after = (day.1, day.1 + TRANSMISSION_AHEAD_DAYS * DAY_MS);
    let ahead: Vec<&Notice> = notices
        .iter()
        .copied()
        .filter(
            |n| match (n.stated(day.0, day.1), n.stated(after.0, after.1)) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(d), Some(a)) => a.min < d.min,
            },
        )
        .collect();
    if today.is_empty() && ahead.is_empty() {
        return None;
    }
    let highest = tr::highest(notices.iter().copied());
    let reference = [highest, highest_flow]
        .into_iter()
        .flatten()
        .reduce(f64::max);
    let before = tr::day(notices, prev.0, prev.1, &[]).map(|d| d.available_mw);
    let day_json = tr::day(&today, day.0, day.1, schedule).map(|d| {
        let mut list: Vec<(&Notice, tr::Stated)> = today
            .iter()
            .filter_map(|n| Some((*n, n.stated(day.0, day.1)?)))
            .collect();
        // The notice that states the least first
        list.sort_by(|a, b| a.1.min.total_cmp(&b.1.min).then(a.0.start.cmp(&b.0.start)));
        let list: Vec<Value> = list
            .into_iter()
            .map(|(n, s)| {
                let overall = n.stated_overall();
                json!({
                    "id": n.mrid,
                    "revision": n.revision,
                    "published": n.published,
                    "type": kind(n),
                    "asset": n.asset,
                    "asset_type": asset_type(n),
                    "location": n.location,
                    "start": n.start,
                    "end": n.end,
                    "available_mw": min_max(Some(s.min), Some(s.max)),
                    "hours": s.hours,
                    "available_mw_whole_notice": min_max(
                        overall.map(|o| o.min),
                        overall.map(|o| o.max),
                    ),
                    "reason_code": n.reason_code,
                    "reason": n.reason_text,
                })
            })
            .collect();
        json!({
            "available_mw": min_max(Some(d.available_mw.min), Some(d.available_mw.max)),
            "hours": d.available_mw.hours,
            "hours_at_min": d.hours_at_min,
            "below_reference_mw": reference.map(|r| r1((r - d.available_mw.min).max(0.0))),
            "prev_day": before.map(|b| json!({
                "available_mw": min_max(Some(b.min), Some(b.max)),
                "hours": b.hours,
            })),
            "change_mw": before.map(|b| r1(d.available_mw.min - b.min)),
            "scheduled": d.scheduled.map(|s| json!({
                "hours": s.hours,
                "max_mw": r1(s.max_mw),
                "hours_above_available": s.hours_above_available,
            })),
            "notices": list,
        })
    });
    let ahead: Vec<Value> = tr::works(&ahead, after.0, after.1)
        .into_iter()
        .map(|w| {
            json!({
                "asset": w.first.asset,
                "asset_type": asset_type(w.first),
                "type": kind(w.first),
                "start": w.start,
                "end": w.end,
                "ongoing": w.start < day.1,
                "notices": w.notices,
                "available_mw": min_max(w.min, w.max),
                "lowest_from": w.lowest_from,
            })
        })
        .collect();
    Some(json!({
        "highest_stated_mw": highest.map(r1),
        "highest_flow_mw": highest_flow.map(r1),
        "reference_mw": reference.map(r1),
        "day": day_json,
        "ahead": ahead,
    }))
}

/// `GET /api/v2/local/transmission[?day=YYYY-MM-DD][&area=SE3|country=sv]`: lines, cables and
/// stations between zones that are out on a day in market time (default tomorrow) or in the two
/// weeks after it, per zone and direction, with the capacity ENTSO-e says stays available
pub async fn transmission(State(st): State<WebState>, Query(q): Query<DayQuery>) -> Response {
    use crate::db::queries;
    let sc = match scope(q.area.as_deref(), q.country.as_deref()) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let tz = market_tz();
    let date = match q.day.as_deref().map(str::trim) {
        None | Some("") => add_days(today(&tz), 1),
        Some(d) => match d.parse::<Date>() {
            Ok(d) => d,
            Err(_) => return bad("Day must be YYYY-MM-DD"),
        },
    };
    let (from, last) = day_range(&tz, date);
    let day = (from, last + 1);
    let prev = (day_range(&tz, add_days(date, -1)).0, day.0);
    let loaded = async {
        let plan = data::outlook_plan(&st.app, day.0, day.1).await?;
        let (notices, flows, updated) = st
            .app
            .db
            .run(move |c| {
                Ok((
                    queries::transmission_notices(
                        c,
                        day.0 - TRANSMISSION_BACK_DAYS * DAY_MS,
                        day.1 + TRANSMISSION_AHEAD_DAYS * DAY_MS,
                    )?,
                    queries::highest_flows(c, day.0 - TRANSMISSION_FLOW_DAYS * DAY_MS)?,
                    queries::last_successful_run(c, "transmission")?,
                ))
            })
            .await?;
        anyhow::Ok((plan, notices, flows, updated))
    }
    .await;
    let (plan, notices, flows, updated) = match loaded {
        Ok(v) => v,
        Err(e) => return failed(e),
    };
    let mut by_direction: BTreeMap<(&str, &str), Vec<&crate::transmission::Notice>> =
        BTreeMap::new();
    for (f, t, n) in &notices {
        by_direction.entry((f, t)).or_default().push(n);
    }
    let direction = |from: &str, to: &str| -> Option<Value> {
        let schedule: Vec<(i64, f64)> = plan
            .schedule
            .directions
            .iter()
            .find(|d| d.from == from && d.to == to)
            .map(|d| {
                plan.schedule
                    .times
                    .iter()
                    .zip(&d.values)
                    .filter(|(t, _)| **t >= day.0 && **t < day.1)
                    .filter_map(|(t, v)| Some((*t, (*v)?)))
                    .collect()
            })
            .unwrap_or_default();
        let highest_flow = flows
            .iter()
            .find(|(f, t, _)| f == from && t == to)
            .map(|f| f.2);
        transmission_direction(
            by_direction.get(&(from, to))?,
            day,
            prev,
            &schedule,
            highest_flow,
        )
    };
    let mut out = vec![];
    for c in COUNTRIES {
        if sc.is_some_and(|s| s.0.id != c.id) {
            continue;
        }
        for a in c.areas {
            if sc.and_then(|s| s.1).is_some_and(|x| x.name != a.name) {
                continue;
            }
            let mut borders = vec![];
            for n in neighbours(a.name) {
                for (label, f, t) in [("export", a.name, n), ("import", n, a.name)] {
                    if let Some(Value::Object(d)) = direction(f, t) {
                        let mut b = json!({
                            "neighbour": n,
                            "direction": label,
                            "from": f,
                            "to": t,
                        });
                        if let Some(b) = b.as_object_mut() {
                            b.extend(d);
                        }
                        borders.push(b);
                    }
                }
            }
            out.push(json!({
                "area": a.name,
                "long": a.long,
                "country": c.id,
                "borders": borders,
            }));
        }
    }
    reply(
        StatusCode::OK,
        json!({
            "status": "ok",
            "day": date.to_string(),
            "from": day.0,
            "to": day.1,
            "source": crate::transmission::SOURCE,
            "unit": "MW",
            "highest_stated_days": TRANSMISSION_BACK_DAYS,
            "highest_flow_days": TRANSMISSION_FLOW_DAYS,
            "ahead_days": TRANSMISSION_AHEAD_DAYS,
            "updated": updated,
            "data": out,
        }),
    )
}

/// How much of the installed wind and solar capacity produces now: `{"wind": {"now_mw",
/// "installed_mw", "pct"}}` for the types with installed capacity and a current value
pub fn utilization(installed: Option<&[(String, f64)]>, mix: Option<&[(String, f64)]>) -> Value {
    let mut out = serde_json::Map::new();
    let (Some(installed), Some(mix)) = (installed, mix) else {
        return Value::Object(out);
    };
    for kind in ["wind", "solar"] {
        let cap = installed
            .iter()
            .find(|(g, _)| g == kind)
            .map(|(_, v)| *v)
            .filter(|v| *v > 0.0);
        let Some(cap) = cap else { continue };
        let now = mix.iter().find(|(g, _)| g == kind).map_or(0.0, |(_, v)| *v);
        out.insert(
            kind.into(),
            json!({ "now_mw": now, "installed_mw": cap, "pct": r1(now / cap * 100.0) }),
        );
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn stat(d: Date, avg: f64) -> DayStat {
        DayStat {
            date: d,
            avg,
            min: avg - 10.0,
            max: avg + 10.0,
        }
    }

    #[test]
    fn day_compared_with_history() {
        let start = date(2025, 1, 1);
        let mut h: Vec<DayStat> = (0..400).map(|i| stat(add_days(start, i), 50.0)).collect();
        h[10].avg = 200.0;
        h[399].avg = 150.0;
        let v = compare(&h, &h[399]);
        assert_eq!(v["days"], 399);
        assert_eq!(v["high_since"]["date"], add_days(start, 10).to_string());
        assert_eq!(v["high_since"]["days"], 389);
        assert_eq!(v["low_since"]["days"], 1);
        assert_eq!(v["prev_day"]["pct"], 200.0);
        assert_eq!(v["percentile_365"], 100.0);
        assert!(v["percentile_all"].as_f64().unwrap() > 99.0);

        // A record: nothing before was as high
        h[10].avg = 50.0;
        let v = compare(&h, &h[399]);
        assert_eq!(v["high_since"]["record"], true);
        assert!(v["high_since"]["date"].is_null());
    }

    #[test]
    fn month_compared_with_earlier_months() {
        let months: Vec<(Date, f64)> = (0..24)
            .map(|i| (date(2024, 1, 1).checked_add(i.months()).unwrap(), 50.0))
            .collect();
        let mut months = months;
        months[5].1 = 120.0; // 2024-06
        months[23].1 = 100.0; // 2025-12
        months[22].1 = 80.0; // 2025-11
                             // 1-3 Nov at 60, 1-3 Dec at 100
        let days: Vec<DayStat> = (0..3)
            .map(|i| stat(add_days(date(2025, 11, 1), i), 60.0))
            .chain((0..3).map(|i| stat(add_days(date(2025, 12, 1), i), 90.0 + 10.0 * i as f64)))
            .collect();
        let v = compare_month(&months, &days, date(2025, 12, 1)).unwrap();
        assert_eq!(v["days"], 3);
        assert_eq!(v["prev_month"]["pct"], 25.0);
        assert_eq!(v["same_month_last_year"]["pct"], 100.0);
        assert_eq!(v["prev_month_same_days"]["avg"], 60.0);
        assert_eq!(v["high_since"]["month"], "2024-06");
        assert_eq!(v["high_since"]["months"], 18);
        assert_eq!(v["low_since"]["months"], 1);
        assert_eq!(v["cheapest_day"]["date"], "2025-12-01");
        assert_eq!(v["max"], 120.0);
        assert!(compare_month(&months, &days, date(2027, 1, 1)).is_none());
    }

    #[test]
    fn year_compared_with_earlier_years() {
        let years = [(2022, 130.0), (2023, 60.0), (2024, 40.0), (2025, 55.0)];
        let months = [
            (date(2024, 12, 1), 45.0),
            (date(2025, 1, 1), 70.0),
            (date(2025, 2, 1), 40.0),
        ];
        // 1-3 January and 1 February of both years; a day with a negative price in each
        let mut days: Vec<DayStat> = [date(2024, 1, 1), date(2025, 1, 1)]
            .into_iter()
            .flat_map(|d| {
                (0..3)
                    .map(move |i| stat(add_days(d, i), 30.0 + 10.0 * i as f64))
                    .chain([stat(add_days(d, 31), 80.0), stat(add_days(d, 300), 20.0)])
            })
            .filter(|d| d.date < date(2025, 3, 1))
            .collect();
        days[1].min = -5.0;
        days[2].min = -1.0;
        days[4].min = -3.0; // 2024-10-27, later in the year than 2025 has reached
        days[5].min = -0.1;
        let v = compare_year(&years, &months, &days, 2025).unwrap();
        assert_eq!(v["avg"], 55.0);
        assert_eq!(
            (&v["days"], &v["last_day"]),
            (&json!(4), &json!("2025-02-01"))
        );
        assert_eq!(v["prev_year"]["pct"], 37.5);
        // The same days of 2024: 30, 40, 50 and 80
        assert_eq!(v["prev_year_same_days"]["avg"], 50.0);
        assert_eq!(v["prev_year_same_days"]["days"], 4);
        assert_eq!(
            (
                &v["negative_days"],
                &v["prev_year_same_days"]["negative_days"]
            ),
            (&json!(1), &json!(2))
        );
        assert_eq!(v["high_since"], json!({ "year": 2023, "years": 2 }));
        assert_eq!(v["low_since"], json!({ "year": 2024, "years": 1 }));
        assert_eq!(
            v["priciest_month"],
            json!({ "month": "2025-01", "avg": 70.0 })
        );
        assert_eq!(v["months"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["priciest_day"],
            json!({ "date": "2025-02-01", "avg": 80.0 })
        );
        assert_eq!(v["min"], -0.1);
        assert_eq!(
            v["years"][2],
            json!({ "year": 2024, "avg": 40.0, "days": 5 })
        );
        // The most expensive year of them all, and a year without prices
        let v = compare_year(&years, &months, &days, 2022).unwrap_or_default();
        assert!(v.is_null(), "2022 has no days stored: {v}");
        let all = [(2024, 40.0), (2025, 55.0)];
        let v = compare_year(&all, &months, &days, 2025).unwrap();
        assert_eq!(
            v["high_since"],
            json!({ "year": null, "years": 1, "record": true })
        );
        assert!(compare_year(&years, &months, &days, 2026).is_none());
    }

    #[test]
    fn wind_and_solar_utilization() {
        let installed = [("wind".to_string(), 16000.0), ("nuclear".into(), 7000.0)];
        let mix = [("wind".to_string(), 3100.0), ("solar".into(), 50.0)];
        let u = utilization(Some(&installed), Some(&mix));
        assert_eq!(
            u,
            json!({ "wind": { "now_mw": 3100.0, "installed_mw": 16000.0, "pct": 19.4 } })
        );
        // No current generation: nothing to compare with
        assert_eq!(utilization(Some(&installed), None), json!({}));
        // Installed but not producing now counts as 0 %
        let u = utilization(Some(&installed), Some(&mix[1..]));
        assert_eq!(u["wind"]["pct"], 0.0);
    }

    #[test]
    fn neighbours_of_a_zone() {
        let n = neighbours("SE3");
        assert!(
            n.contains(&"SE2") && n.contains(&"SE4") && n.contains(&"NO1"),
            "{n:?}"
        );
        assert!(!n.contains(&"SE3"));
    }

    #[test]
    fn overview_of_complete_zones() {
        let z = |a: &str, avg: f64, complete: bool, neg: i64| json!({ "area": a, "avg": avg, "complete": complete, "negative": { "ms": neg } });
        let v = overview(&[
            z("SE1", 10.0, true, HOUR_MS),
            z("SE2", 30.0, true, 0),
            z("DE-LU", 90.0, true, 0),
            z("FR", 500.0, false, 0),
        ]);
        assert_eq!(v["complete"], 3);
        assert_eq!(v["cheapest"]["area"], "SE1");
        assert_eq!(v["priciest"]["area"], "DE-LU");
        assert_eq!(v["median"], 30.0);
        assert_eq!(v["negative"], json!(["SE1"]));
    }
}
