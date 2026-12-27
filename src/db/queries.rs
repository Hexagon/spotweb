//! Read and write queries. Read queries are ported from spotweb 1.x
//! (`backend/db/sql/index.ts`) and return the same shapes.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::price::SpotRow;
use crate::secrets::Public;
use crate::transmission::Notice as TransmissionNotice;
use crate::weather::{Day as WeatherDay, Step as WeatherStep};

// ---------------------------------------------------------------------------
// Spot prices
// ---------------------------------------------------------------------------

pub fn spot_rows(c: &Connection, area: &str, from: i64, to: i64) -> rusqlite::Result<Vec<SpotRow>> {
    let mut st = c.prepare_cached(
        "SELECT period, interval, spotprice FROM spotprice WHERE area = ?1 AND period >= ?2 AND period <= ?3 ORDER BY period",
    )?;
    let rows = st.query_map(params![area, from, to], |r| {
        Ok(SpotRow {
            time: r.get(0)?,
            interval: r.get(1)?,
            price: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// All areas, used for the "price right now" overview
pub fn spot_rows_all(
    c: &Connection,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(String, SpotRow)>> {
    let mut st = c.prepare_cached("SELECT area, period, interval, spotprice FROM spotprice WHERE period >= ?1 AND period <= ?2")?;
    let rows = st.query_map(params![from, to], |r| {
        Ok((
            r.get(0)?,
            SpotRow {
                time: r.get(1)?,
                interval: r.get(2)?,
                price: r.get(3)?,
            },
        ))
    })?;
    rows.collect()
}

/// Start of the first stored price interval of an area at or after `from`
pub fn min_spot_period(c: &Connection, area: &str, from: i64) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MIN(period) FROM spotprice WHERE area = ?1 AND period >= ?2",
        params![area, from],
        |r| r.get(0),
    )
}

pub fn max_spot_period(c: &Connection, area: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM spotprice WHERE area = ?1",
        params![area],
        |r| r.get(0),
    )
}

/// Returns the number of rows inserted or changed; identical rows are not rewritten.
pub fn upsert_spot(
    c: &mut Connection,
    country: &str,
    area: &str,
    rows: &[(i64, String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO spotprice (country, area, period, interval, spotprice) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (area, period, interval) DO UPDATE SET spotprice = excluded.spotprice, country = excluded.country
             WHERE spotprice IS NOT excluded.spotprice OR country IS NOT excluded.country",
        )?;
        for (period, interval, price) in rows {
            changed += st.execute(params![country, area, period, interval, price])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Exchange rates
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Default)]
pub struct ExchangeRates {
    pub date: String,
    pub entries: BTreeMap<String, f64>,
}

impl ExchangeRates {
    /// Rate from EUR. `öre`/`ÖRE`/`ORE` is treated as SEK. EUR is always 1.
    pub fn rate(&self, currency: &str) -> Option<f64> {
        let cur = currency.trim().to_uppercase();
        let cur = match cur.as_str() {
            "ÖRE" | "ORE" => "SEK",
            c => c,
        };
        if cur == "EUR" {
            return Some(1.0);
        }
        self.entries.get(cur).copied()
    }
}

pub fn exchange_rates(c: &Connection) -> rusqlite::Result<ExchangeRates> {
    let mut st = c.prepare_cached(
        "SELECT e.currency, e.value, e.date FROM exchangerate e WHERE e.period = (SELECT MAX(period) FROM exchangerate)",
    )?;
    let mut out = ExchangeRates::default();
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, f64>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (cur, val, date) = row?;
        out.entries.insert(cur, val);
        out.date = date;
    }
    Ok(out)
}

/// Whether rates are stored for `period` (midnight UTC of the ECB date).
///
/// Checks `period`, not `date`: rows imported from 1.x have the *fetch* date in `date` (and local midnight of
/// that day in `period`), so the ECB rate published on the same day would wrongly look like it was already stored.
#[cfg(test)]
pub fn has_exchange_rates_for(c: &Connection, period: i64) -> rusqlite::Result<bool> {
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM exchangerate WHERE period = ?1",
        params![period],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Whether ECB rates (stored at midnight UTC) go back to `period`, so the full history file does not have to
/// be read. Rows imported from 1.x (local midnight) do not count.
pub fn has_exchange_rate_history_from(c: &Connection, period: i64) -> rusqlite::Result<bool> {
    let first: Option<i64> = c.query_row(
        "SELECT MIN(period) FROM exchangerate WHERE currency = 'USD' AND period % 86400000 = 0",
        [],
        |r| r.get(0),
    )?;
    Ok(first.is_some_and(|p| p <= period))
}

/// Store rates for one ECB date. Returns the number of rows that were added or changed.
#[cfg(test)]
pub fn insert_exchange_rates(
    c: &mut Connection,
    date: &str,
    period: i64,
    entries: &BTreeMap<String, f64>,
) -> rusqlite::Result<usize> {
    insert_exchange_rate_days(c, &[(date, period, entries)])
}

/// Store rates for several ECB dates in one transaction: `(date, period, rates)`. Rows that are already
/// stored with the same value are not rewritten. Returns the number of rows that were added or changed.
pub fn insert_exchange_rate_days(
    c: &mut Connection,
    days: &[(&str, i64, &BTreeMap<String, f64>)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO exchangerate (currency, period, date, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (currency, period) DO UPDATE SET value = excluded.value, date = excluded.date
             WHERE value IS NOT excluded.value OR date IS NOT excluded.date",
        )?;
        for (date, period, entries) in days {
            for (cur, v) in *entries {
                changed += st.execute(params![cur, period, date, v])?;
            }
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Remove rows imported from 1.x (stored at local midnight with the fetch date) from `from` on, once ECB's own
/// history covers those days. Returns the number of rows removed.
pub fn remove_v1_exchange_rates(c: &Connection, from: i64) -> rusqlite::Result<usize> {
    c.execute(
        "DELETE FROM exchangerate WHERE period >= ?1 AND period % 86400000 != 0",
        params![from],
    )
}

/// Every stored rate for `currency` as `(period, value)`, oldest first. The rate of an ECB date applies from
/// midnight UTC of that date until the next published rate.
pub fn exchange_rate_history(c: &Connection, currency: &str) -> rusqlite::Result<Vec<(i64, f64)>> {
    let mut st = c.prepare_cached(
        "SELECT period, value FROM exchangerate WHERE currency = ?1 ORDER BY period",
    )?;
    let rows = st.query_map(params![currency], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

// ---------------------------------------------------------------------------
// Generation and load
// ---------------------------------------------------------------------------

/// `(period, psr_group, value, consumption, count_psr)`
pub type GenerationRow = (i64, Option<String>, f64, i64, i64);
/// `(period, value, interval)`
pub type LoadRow = (i64, f64, String);

/// How long the last value of a production type stands in for missing ones. Production types
/// are often published with different delays (Germany), so the newest periods can lack some
/// of them; summing only what is there makes production, and with it the surplus, drop.
pub const GENERATION_FILL_MS: i64 = 3 * 3_600_000;

/// `(period, interval, psr, psr_group, consumption, value)`
type PsrRow = (i64, String, String, Option<String>, i64, f64);

/// Adds the last value of each production type (per interval and consumption flag) to later
/// periods that lack it, for at most [`GENERATION_FILL_MS`]. Only periods that have some data
/// are filled. Input and output sorted by period.
fn fill_missing_types(rows: Vec<PsrRow>) -> Vec<PsrRow> {
    use std::collections::HashSet;
    // Last real row per (interval, psr, consumption)
    let mut last: HashMap<(String, String, i64), PsrRow> = HashMap::new();
    let mut extra: Vec<PsrRow> = vec![];
    for period in rows.chunk_by(|a, b| a.0 == b.0) {
        let p = period[0].0;
        let intervals: HashSet<&str> = period.iter().map(|r| r.1.as_str()).collect();
        let here: HashSet<(&str, &str, i64)> = period
            .iter()
            .map(|r| (r.1.as_str(), r.2.as_str(), r.4))
            .collect();
        for ((iv, psr, cons), r) in &last {
            if intervals.contains(iv.as_str())
                && !here.contains(&(iv.as_str(), psr.as_str(), *cons))
                && p - r.0 <= GENERATION_FILL_MS
            {
                extra.push((p, r.1.clone(), r.2.clone(), r.3.clone(), r.4, r.5));
            }
        }
        for r in period {
            last.insert((r.1.clone(), r.2.clone(), r.4), r.clone());
        }
    }
    if extra.is_empty() {
        return rows;
    }
    let mut all = rows;
    all.extend(extra);
    all.sort_by(|a, b| (a.0, &a.1, &a.2, a.4).cmp(&(b.0, &b.1, &b.2, b.4)));
    all
}

/// Generation per production type with missing types filled in
fn generation_per_psr(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
    interval: Option<&str>,
) -> rusqlite::Result<Vec<PsrRow>> {
    let sql = format!(
        "SELECT g.period, g.interval, g.psr, psr.psr_group, g.consumption, g.value
         FROM generation g LEFT JOIN psr ON psr.psr = g.psr
         WHERE g.area = ?1 AND g.period >= ?2 AND g.period < ?3 {}
         ORDER BY g.period, g.interval, g.psr, g.consumption",
        if interval.is_some() {
            "AND g.interval = ?4"
        } else {
            ""
        }
    );
    let mut st = c.prepare_cached(&sql)?;
    let map = |r: &rusqlite::Row| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    };
    // Look back so the first periods can be filled too
    let rows: Vec<PsrRow> = match interval {
        Some(iv) => st
            .query_map(params![area, from - GENERATION_FILL_MS, to, iv], map)?
            .collect::<rusqlite::Result<_>>()?,
        None => st
            .query_map(params![area, from - GENERATION_FILL_MS, to], map)?
            .collect::<rusqlite::Result<_>>()?,
    };
    let mut rows = fill_missing_types(rows);
    rows.retain(|r| r.0 >= from);
    Ok(rows)
}

fn generation_query(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
    interval: Option<&str>,
) -> rusqlite::Result<Vec<GenerationRow>> {
    // (period, group, interval, consumption) -> (value, count)
    type Key = (i64, Option<String>, String, i64);
    let mut groups: BTreeMap<Key, (f64, i64)> = BTreeMap::new();
    for (period, iv, _, group, consumption, value) in
        generation_per_psr(c, area, from, to, interval)?
    {
        let e = groups.entry((period, group, iv, consumption)).or_default();
        e.0 += if consumption != 0 { -value } else { value };
        e.1 += 1;
    }
    Ok(groups
        .into_iter()
        .map(|((period, group, _, consumption), (value, n))| (period, group, value, consumption, n))
        .collect())
}

fn latest_interval(c: &Connection, table: &str, area: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        &format!("SELECT interval FROM {table} WHERE area = ?1 ORDER BY period DESC LIMIT 1"),
        params![area],
        |r| r.get(0),
    )
    .optional()
}

/// Generation per psr group, preferring `interval`, then the latest stored interval, then any.
pub fn generation(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
    interval: &str,
) -> rusqlite::Result<Vec<GenerationRow>> {
    let mut data = generation_query(c, area, from, to, Some(interval))?;
    if data.is_empty() {
        if let Some(latest) = latest_interval(c, "generation", area)? {
            if latest != interval {
                data = generation_query(c, area, from, to, Some(&latest))?;
            }
        }
    }
    if data.is_empty() {
        data = generation_query(c, area, from, to, None)?;
    }
    Ok(data)
}

fn load_query(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
    interval: Option<&str>,
) -> rusqlite::Result<Vec<LoadRow>> {
    let sql = format!(
        "SELECT period, value, interval FROM load WHERE area = ?1 AND period >= ?2 AND period < ?3 {} ORDER BY period",
        if interval.is_some() { "AND interval = ?4" } else { "" }
    );
    let mut st = c.prepare_cached(&sql)?;
    let map = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
    match interval {
        Some(iv) => st.query_map(params![area, from, to, iv], map)?.collect(),
        None => st.query_map(params![area, from, to], map)?.collect(),
    }
}

pub fn load(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
    interval: &str,
) -> rusqlite::Result<Vec<LoadRow>> {
    let mut data = load_query(c, area, from, to, Some(interval))?;
    if data.is_empty() {
        if let Some(latest) = latest_interval(c, "load", area)? {
            if latest != interval {
                data = load_query(c, area, from, to, Some(&latest))?;
            }
        }
    }
    if data.is_empty() {
        data = load_query(c, area, from, to, None)?;
    }
    Ok(data)
}

/// Net generation (generation - load) per period
pub fn net_generation(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    let mut gen: BTreeMap<(i64, String), f64> = BTreeMap::new();
    for (period, iv, _, _, consumption, value) in generation_per_psr(c, area, from, to + 1, None)? {
        *gen.entry((period, iv)).or_default() += if consumption != 0 { -value } else { value };
    }
    let mut st = c.prepare_cached(
        "SELECT period, interval, value FROM load WHERE area = ?1 AND period >= ?2 AND period <= ?3",
    )?;
    let load: HashMap<(i64, String), f64> = st
        .query_map(params![area, from, to], |r| {
            Ok(((r.get(0)?, r.get(1)?), r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(gen
        .into_iter()
        .filter_map(|(k, g)| load.get(&k).map(|l| (k.0, g - l)))
        .collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct GenLoadRow {
    pub area: String,
    pub period: i64,
    pub interval: String,
    pub primary_psr_group: Option<String>,
    pub primary_psr_group_generation: Option<f64>,
    pub generation_total: Option<f64>,
    pub load_total: Option<f64>,
    pub net_generation: Option<f64>,
    /// Generation per `psr_group` in the same interval, largest first (pumped storage
    /// consumption and other negative values left out)
    pub mix: Vec<(String, f64)>,
    /// Renewable and fossil free share and carbon intensity of the same interval
    pub derived: crate::emissions::Derived,
}

/// Latest generation and load per area (index page). Port of `sqlCurrentLoadAndGeneration`.
pub fn current_generation_and_load(c: &Connection, from: i64) -> rusqlite::Result<Vec<GenLoadRow>> {
    let mut st = c.prepare_cached(
        "WITH
        latest_interval AS (
            SELECT area, interval, period FROM (
                SELECT area, interval, period, ROW_NUMBER() OVER (PARTITION BY area ORDER BY period DESC) AS rn
                FROM generation WHERE period >= ?1
            ) WHERE rn = 1
        ),
        -- Latest value per production type, if not older than the fill window before the
        -- area's newest period (types are published with different delays)
        distinct_generation AS (
            SELECT g.area, g.period, g.interval, g.consumption, g.value, g.psr,
                   ROW_NUMBER() OVER (PARTITION BY g.area, g.interval, g.psr, g.consumption ORDER BY g.period DESC) AS row_number
            FROM generation g
            INNER JOIN latest_interval li ON li.area = g.area AND li.interval = g.interval
            WHERE g.period >= ?1 AND g.period >= li.period - ?2
        ),
        generation_per_psr_group AS (
            SELECT g.area, MAX(g.period) AS period, g.interval, psr.psr_group, g.consumption,
                   SUM(CASE WHEN g.consumption THEN 0 - g.value ELSE g.value END) AS value
            FROM distinct_generation g
            LEFT JOIN psr ON g.psr = psr.psr
            WHERE row_number = 1
            GROUP BY g.area, g.interval, g.consumption, psr.psr_group
        ),
        generation_total AS (
            SELECT gen.area, MAX(gen.period) AS period, gen.interval,
                   SUM(gen.value) AS sum_generation_value,
                   MAX(gen.value) AS max_generation_value,
                   FIRST_VALUE(gen.psr_group) OVER (PARTITION BY gen.area, gen.interval ORDER BY MAX(gen.value) DESC) AS primary_psr_group
            FROM generation_per_psr_group gen
            GROUP BY gen.area, gen.interval
        ),
        -- Load for the same period as the generation, not simply the newest load row:
        -- load is often published a few intervals ahead of generation, and those
        -- preliminary values do not match it (the newest Swedish load is about equal
        -- to production, as the exchange is not in yet). Falls back to the latest load
        -- before that period, preferring the generation's resolution.
        load_at AS (
            SELECT gt.area,
                   (SELECT l.value FROM load l
                    WHERE l.area = gt.area AND l.period >= ?1 AND l.period <= gt.period
                    ORDER BY l.period DESC, l.interval = gt.interval DESC
                    LIMIT 1) AS value
            FROM generation_total gt
        )
        SELECT gt.area, gt.period, gt.interval, gt.primary_psr_group,
               gt.max_generation_value, gt.sum_generation_value, la.value,
               gt.sum_generation_value - COALESCE(la.value, 0)
        FROM generation_total gt
        LEFT JOIN load_at la ON gt.area = la.area",
    )?;
    let rows = st.query_map(params![from, GENERATION_FILL_MS], |r| {
        Ok(GenLoadRow {
            area: r.get(0)?,
            period: r.get(1)?,
            interval: r.get(2)?,
            primary_psr_group: r.get(3)?,
            primary_psr_group_generation: r.get(4)?,
            generation_total: r.get(5)?,
            load_total: r.get(6)?,
            net_generation: r.get(7)?,
            mix: vec![],
            derived: Default::default(),
        })
    })?;
    let mut rows: Vec<GenLoadRow> = rows.collect::<rusqlite::Result<_>>()?;
    // Latest value per production type in each area's latest interval, the same rows the
    // totals above are summed from. Not only the newest period: types are often published
    // with different delays (Germany), and the newest period can then hold a single type,
    // which would make the mix and the derived values describe only that type.
    let mut by_psr = c.prepare_cached(
        "SELECT g.psr, COALESCE(psr.psr_group, 'other'), g.value FROM (
             SELECT psr, value,
                    ROW_NUMBER() OVER (PARTITION BY psr ORDER BY period DESC) AS rn
             FROM generation
             WHERE area = ?1 AND interval = ?2 AND consumption = 0 AND period >= ?3 AND period >= ?4
         ) g LEFT JOIN psr ON g.psr = psr.psr
         WHERE g.rn = 1",
    )?;
    for r in &mut rows {
        let psr: Vec<(String, String, f64)> = by_psr
            .query_map(
                params![r.area, r.interval, from, r.period - GENERATION_FILL_MS],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )?
            .collect::<rusqlite::Result<_>>()?;
        let mut groups: Vec<(String, f64)> = Vec::new();
        for (_, group, v) in &psr {
            match groups.iter_mut().find(|(g, _)| g == group) {
                Some((_, sum)) => *sum += v,
                None => groups.push((group.clone(), *v)),
            }
        }
        groups.retain(|(_, v)| *v > 0.0);
        groups.sort_by(|a, b| b.1.total_cmp(&a.1));
        r.mix = groups;
        r.derived = crate::emissions::derive(psr.iter().map(|(p, _, v)| (p.as_str(), *v)));
    }
    Ok(rows)
}

/// Start of the latest stored generation interval of an area (`BZN|SE1`)
pub fn max_generation_period(c: &Connection, area: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM generation WHERE area = ?1",
        params![area],
        |r| r.get(0),
    )
}

/// Start of the latest stored load interval of an area
pub fn max_load_period(c: &Connection, area: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM load WHERE area = ?1",
        params![area],
        |r| r.get(0),
    )
}

/// `(period, interval, psr, consumption, value)`. Returns the number of rows inserted or changed.
pub fn upsert_generation(
    c: &mut Connection,
    area: &str,
    rows: &[(i64, String, String, i64, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO generation (area, period, interval, psr, consumption, value) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (area, period, interval, psr, consumption) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (period, interval, psr, consumption, value) in rows {
            changed += st.execute(params![area, period, interval, psr, consumption, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// `(period, interval, value)`. Returns the number of rows inserted or changed.
pub fn upsert_load(
    c: &mut Connection,
    area: &str,
    rows: &[(i64, String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO load (area, period, interval, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (area, period, interval) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (period, interval, value) in rows {
            changed += st.execute(params![area, period, interval, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Write country level rows (`cty`) as the sum of its areas, for periods where every
/// area has data. Replaces the 1.x CTA queries + `AggregateCountryGeneration`.
pub fn aggregate_country(
    c: &mut Connection,
    cty: &str,
    area_ids: &[&str],
    since: i64,
) -> rusqlite::Result<(usize, usize)> {
    let placeholders = (0..area_ids.len())
        .map(|i| format!("?{}", i + 3))
        .collect::<Vec<_>>()
        .join(",");
    let n = area_ids.len() as i64;
    let tx = c.transaction()?;
    let mut p: Vec<rusqlite::types::Value> = vec![cty.to_string().into(), since.into()];
    p.extend(
        area_ids
            .iter()
            .map(|a| rusqlite::types::Value::from(a.to_string())),
    );
    let n_param = format!("?{}", area_ids.len() + 3);
    p.push(n.into());

    let gen = tx.execute(
        &format!(
            "INSERT INTO generation (area, period, interval, psr, consumption, value)
             SELECT ?1, period, interval, psr, consumption, SUM(value)
             FROM generation
             WHERE area IN ({placeholders}) AND period >= ?2
               AND (period, interval) IN (
                    SELECT period, interval FROM generation
                    WHERE area IN ({placeholders}) AND period >= ?2
                    GROUP BY period, interval HAVING COUNT(DISTINCT area) = {n_param})
             GROUP BY period, interval, psr, consumption
             ON CONFLICT (area, period, interval, psr, consumption) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value"
        ),
        rusqlite::params_from_iter(p.iter()),
    )?;
    let load = tx.execute(
        &format!(
            "INSERT INTO load (area, period, interval, value)
             SELECT ?1, period, interval, SUM(value)
             FROM load
             WHERE area IN ({placeholders}) AND period >= ?2
             GROUP BY period, interval HAVING COUNT(DISTINCT area) = {n_param}
             ON CONFLICT (area, period, interval) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value"
        ),
        rusqlite::params_from_iter(p.iter()),
    )?;
    tx.commit()?;
    Ok((gen, load))
}

// ---------------------------------------------------------------------------
// Outages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct OutageRow {
    pub start_date: Option<i64>,
    pub end_date: Option<i64>,
    pub resource_name: Option<String>,
    pub business_type: Option<String>,
    pub location: Option<String>,
    pub country: Option<String>,
    pub psr_name: Option<String>,
    pub psr_nominal_power: Option<f64>,
    pub psr_nominal_power_unit: Option<String>,
    pub psr_type: Option<String>,
    pub reason_code: Option<String>,
    pub reason_text: Option<String>,
    /// `Production unavailability` (A77) or `Generation unavailability` (A80)
    pub document_type: Option<String>,
    /// Available capacity right now, if reported
    pub available: Option<f64>,
}

fn outage_from_row(r: &rusqlite::Row) -> rusqlite::Result<OutageRow> {
    Ok(OutageRow {
        start_date: r.get(0)?,
        end_date: r.get(1)?,
        resource_name: r.get(2)?,
        business_type: r.get(3)?,
        location: r.get(4)?,
        country: r.get(5)?,
        psr_name: r
            .get::<_, Option<String>>(6)?
            .filter(|s| s != "undefined" && !s.is_empty()),
        psr_nominal_power: r.get(7)?,
        psr_nominal_power_unit: r.get(8)?,
        psr_type: r.get(9)?,
        reason_code: r.get(10)?,
        reason_text: r.get(11)?,
        document_type: r.get(12)?,
        available: r.get(13)?,
    })
}

const OUTAGE_COLUMNS: &str = "o.start_date, o.end_date, o.resource_name, o.business_type, o.location, o.country,
    o.psr_name, o.psr_nominal_power, o.psr_nominal_power_unit, o.psr_type, o.reason_code, o.reason_text,
    o.document_type";

/// Hides outages whose document ENTSO-e has cancelled (A09) or withdrawn (A13)
const OUTAGE_ACTIVE: &str = "COALESCE(o.doc_status, '') NOT IN ('A09', 'A13')";

pub fn current_outages(
    c: &Connection,
    country: &str,
    now: i64,
) -> rusqlite::Result<Vec<OutageRow>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {OUTAGE_COLUMNS},
            (SELECT a.quantity FROM outage_availability a
             WHERE a.mrid = o.mrid AND a.ts = o.ts AND a.start_date <= ?2 AND a.end_date > ?2 LIMIT 1)
         FROM outage o
         WHERE o.country = ?1 AND o.start_date < ?2 AND o.end_date > ?2 AND {OUTAGE_ACTIVE}
         ORDER BY o.start_date DESC"
    ))?;
    let rows = st.query_map(params![country, now], outage_from_row)?;
    rows.collect()
}

pub fn future_outages(c: &Connection, country: &str, now: i64) -> rusqlite::Result<Vec<OutageRow>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {OUTAGE_COLUMNS}, NULL FROM outage o WHERE o.country = ?1 AND o.start_date > ?2 AND {OUTAGE_ACTIVE} ORDER BY o.start_date ASC"
    ))?;
    let rows = st.query_map(params![country, now], outage_from_row)?;
    rows.collect()
}

/// One TimeSeries of an outage document with everything stored about it, for the local API
#[derive(Debug, Clone, Serialize)]
pub struct OutageDetail {
    /// Document mRID and the index of the TimeSeries in it
    pub id: String,
    pub ts: i64,
    pub revision: Option<i64>,
    pub published: Option<i64>,
    pub area: Option<String>,
    pub country: Option<String>,
    pub business_type: Option<String>,
    pub document_type: Option<String>,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub resource_name: Option<String>,
    pub location: Option<String>,
    pub psr_name: Option<String>,
    pub psr_type: Option<String>,
    pub nominal_mw: Option<f64>,
    pub reason_code: Option<String>,
    pub reason_text: Option<String>,
    /// `(start, end, MW available)` blocks reported for the outage
    pub availability: Vec<(i64, i64, f64)>,
}

/// Active outages of `country` (or of every country) that overlap `[from, to)`, newest
/// publication first
pub fn outage_details(
    c: &Connection,
    country: Option<&str>,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<OutageDetail>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT o.mrid, o.ts, o.revision, o.published, o.area, o.country, o.business_type,
            o.document_type, o.start_date, o.end_date, o.resource_name, o.location, o.psr_name,
            o.psr_type, o.psr_nominal_power, o.reason_code, o.reason_text
         FROM outage o
         WHERE (?1 IS NULL OR o.country = ?1) AND o.start_date < ?3 AND o.end_date > ?2
             AND {OUTAGE_ACTIVE}
         ORDER BY COALESCE(o.published, o.start_date) DESC, o.mrid, o.ts"
    ))?;
    let mut rows: Vec<OutageDetail> = st
        .query_map(params![country, from, to], |r| {
            Ok(OutageDetail {
                id: r.get(0)?,
                ts: r.get(1)?,
                revision: r.get(2)?,
                published: r.get(3)?,
                area: r.get(4)?,
                country: r.get(5)?,
                business_type: r.get(6)?,
                document_type: r.get(7)?,
                start: r.get(8)?,
                end: r.get(9)?,
                resource_name: r.get(10)?,
                location: r.get(11)?,
                psr_name: r
                    .get::<_, Option<String>>(12)?
                    .filter(|s| s != "undefined" && !s.is_empty()),
                psr_type: r.get(13)?,
                nominal_mw: r.get(14)?,
                reason_code: r.get(15)?,
                reason_text: r.get(16)?,
                availability: vec![],
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut av = c.prepare_cached(
        "SELECT start_date, end_date, quantity FROM outage_availability
         WHERE mrid = ?1 AND ts = ?2 ORDER BY start_date",
    )?;
    for o in &mut rows {
        o.availability = av
            .query_map(params![o.id, o.ts], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(rows)
}

#[derive(Debug, Clone, Default)]
pub struct NewOutage {
    /// Document mRID, shared by all TimeSeries of the document
    pub mrid: String,
    /// Index of the TimeSeries within the document
    pub ts: i64,
    pub revision: Option<i64>,
    /// `docStatus` of the document: A05 active, A09 cancelled, A13 withdrawn
    pub doc_status: Option<String>,
    /// When ENTSO-e received this revision (`createdDateTime`), ms
    pub published: Option<i64>,
    /// Bidding zone the document was fetched for (`SE3`)
    pub area: Option<String>,
    pub business_type: Option<String>,
    pub document_type: Option<String>,
    pub start_date: Option<i64>,
    pub end_date: Option<i64>,
    pub resource_name: Option<String>,
    pub location: Option<String>,
    pub psr_name: Option<String>,
    pub psr_nominal_power_unit: Option<String>,
    pub psr_nominal_power: Option<f64>,
    pub psr_type: Option<String>,
    pub reason_code: Option<String>,
    pub reason_text: Option<String>,
    /// `(start, end, quantity)`
    pub availability: Vec<(i64, i64, f64)>,
}

/// Outages that ended longer ago than this are deleted by [`replace_outages`]
const OUTAGE_RETENTION_MS: i64 = 90 * 24 * 3_600_000;

/// Store outages, replacing older revisions, and prune outages of `country` that ended more
/// than 90 days before `now`. Returns the number of outages written.
///
/// A document (mRID) is replaced as a whole: all its TimeSeries are written when a newer
/// revision arrives, and a document whose revision is already stored (or newer) is skipped.
/// Cancelled and withdrawn revisions are stored too, so they hide the earlier active one.
pub fn replace_outages(
    c: &mut Connection,
    country: &str,
    outages: &[NewOutage],
    now: i64,
) -> rusqlite::Result<usize> {
    // Latest revision of each document in the batch; older revisions are ignored
    let mut latest: HashMap<&str, Option<i64>> = HashMap::new();
    for o in outages {
        let r = latest.entry(o.mrid.as_str()).or_insert(o.revision);
        *r = (*r).max(o.revision);
    }
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut del = tx.prepare_cached("DELETE FROM outage WHERE mrid = ?1")?;
        let mut del_a = tx.prepare_cached("DELETE FROM outage_availability WHERE mrid = ?1")?;
        let mut ins = tx.prepare_cached(
            "INSERT INTO outage (mrid, ts, revision, doc_status, business_type, document_type, start_date, end_date,
                resource_name, location, country, psr_name, psr_nominal_power_unit, psr_nominal_power, psr_type,
                reason_code, reason_text, published, area)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        )?;
        let mut ins_a = tx.prepare_cached("INSERT INTO outage_availability (mrid, ts, start_date, end_date, quantity) VALUES (?1, ?2, ?3, ?4, ?5)")?;
        let mut stored =
            tx.prepare_cached("SELECT MAX(revision) FROM outage WHERE mrid = ?1 GROUP BY mrid")?;
        // Documents handled in this call: replaced (true) or skipped (false)
        let mut handled: HashMap<&str, bool> = HashMap::new();
        // TimeSeries written in this call: paging can return the same document twice
        let mut written: std::collections::HashSet<(&str, i64)> = Default::default();
        for o in outages {
            let revision = latest[o.mrid.as_str()];
            if o.revision != revision {
                continue;
            }
            let replace = match handled.get(o.mrid.as_str()) {
                Some(&replace) => replace,
                None => {
                    let current: Option<Option<i64>> =
                        stored.query_row(params![o.mrid], |r| r.get(0)).optional()?;
                    // ENTSO-e publishes changes as a new revision
                    let replace = match (current, revision) {
                        (Some(Some(cur)), Some(new)) => new > cur,
                        _ => true,
                    };
                    if replace {
                        del.execute(params![o.mrid])?;
                        del_a.execute(params![o.mrid])?;
                    }
                    handled.insert(o.mrid.as_str(), replace);
                    replace
                }
            };
            if !replace || !written.insert((o.mrid.as_str(), o.ts)) {
                continue;
            }
            changed += 1;
            ins.execute(params![
                o.mrid,
                o.ts,
                o.revision,
                o.doc_status,
                o.business_type,
                o.document_type,
                o.start_date,
                o.end_date,
                o.resource_name,
                o.location,
                country,
                o.psr_name,
                o.psr_nominal_power_unit,
                o.psr_nominal_power,
                o.psr_type,
                o.reason_code,
                o.reason_text,
                o.published,
                o.area
            ])?;
            for (s, e, q) in &o.availability {
                ins_a.execute(params![o.mrid, o.ts, s, e, q])?;
            }
        }
    }
    // Keep the tables small
    let cutoff = now - OUTAGE_RETENTION_MS;
    tx.execute(
        "DELETE FROM outage_availability WHERE (mrid, ts) IN
            (SELECT mrid, ts FROM outage WHERE country = ?1 AND end_date < ?2)",
        params![country, cutoff],
    )?;
    tx.execute(
        "DELETE FROM outage WHERE country = ?1 AND end_date < ?2",
        params![country, cutoff],
    )?;
    tx.commit()?;
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Job bookkeeping
// ---------------------------------------------------------------------------

pub fn job_started(c: &Connection, job: &str, now: i64) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT INTO job_run (job, started) VALUES (?1, ?2)",
        params![job, now],
    )?;
    Ok(c.last_insert_rowid())
}

/// Outcome of a job run
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Ok,
    /// Finished, but some areas failed
    Partial,
    Failed,
    /// Stopped before it finished: the server shut down or restarted during the run
    Interrupted,
}

impl RunStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

/// One area that failed in an otherwise finished job
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct AreaFailure {
    pub area: String,
    pub error: String,
}

pub fn job_finished(
    c: &Connection,
    id: i64,
    now: i64,
    status: RunStatus,
    message: &str,
    failures: &[AreaFailure],
) -> rusqlite::Result<()> {
    // Stored only to be shown publicly, so never store anything that is not
    let message = Public::new(message);
    let failures = if failures.is_empty() {
        None
    } else {
        let public: Vec<PublicFailure> = failures
            .iter()
            .map(|f| PublicFailure {
                area: Public::new(&f.area),
                error: Public::new(&f.error),
            })
            .collect();
        serde_json::to_string(&public).ok()
    };
    c.execute(
        "UPDATE job_run SET finished = ?2, ok = ?3, message = ?4, status = ?5, failures = ?6 WHERE id = ?1",
        params![
            id,
            now,
            matches!(status, RunStatus::Ok | RunStatus::Partial),
            message.as_str(),
            status.as_str(),
            failures
        ],
    )?;
    // Keep the table small
    c.execute(
        "DELETE FROM job_run WHERE started < ?1",
        params![now - 30 * 24 * 3_600_000_i64],
    )?;
    Ok(())
}

/// Mark every run without `finished` as interrupted. Called when the server starts, when no run
/// of this process can be in progress, and at shutdown for runs that did not finish in time.
pub fn job_mark_interrupted(c: &Connection, now: i64, message: &str) -> rusqlite::Result<usize> {
    c.execute(
        "UPDATE job_run SET finished = ?1, ok = 0, message = ?2, status = ?3 WHERE finished IS NULL",
        params![now, Public::new(message).as_str(), RunStatus::Interrupted.as_str()],
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct JobStatus {
    pub job: String,
    pub started: String,
    pub finished: Option<String>,
    /// `true` unless the job failed as a whole (kept for compatibility, see `status`)
    pub ok: Option<bool>,
    pub status: RunStatus,
    /// Public (`/api/v2/status`). The summary spotweb wrote of a run that did not fail, or
    /// `failed: <class>` with the kind of error (see [`crate::secrets::error_class`]). The text
    /// of an error is never shown: it is in the log.
    pub message: Option<Public>,
    /// Areas that failed in a `partial` run
    pub failures: Vec<PublicFailure>,
}

/// [`AreaFailure`] as shown publicly: the area and the kind of error
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct PublicFailure {
    pub area: Public,
    pub error: Public,
}

/// The name of an area, border or direction as spotweb writes it (`SE3`, `SE3>FI`,
/// `schedule:SE3>FI`). Anything else is not a name of ours and is not shown.
fn public_area(area: &str) -> Public {
    let ok = !area.is_empty()
        && area.len() <= 40
        && area
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '>' | ':'));
    Public::new(if ok { area } else { "other" })
}

/// Start of the latest run of `job` that succeeded, at least for some zones
pub fn last_successful_run(c: &Connection, job: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(started) FROM job_run WHERE job = ?1 AND ok = 1",
        params![job],
        |r| r.get(0),
    )
}

pub fn latest_job_runs(c: &Connection) -> rusqlite::Result<Vec<JobStatus>> {
    let mut st = c.prepare_cached(
        "SELECT job, started, finished, ok, message, status, failures FROM job_run
         WHERE id IN (SELECT MAX(id) FROM job_run GROUP BY job) ORDER BY job",
    )?;
    let rows = st.query_map([], |r| {
        let ok: Option<bool> = r.get(3)?;
        let status = match (r.get::<_, Option<String>>(5)?.as_deref(), ok) {
            (Some("partial"), _) => RunStatus::Partial,
            (Some("interrupted"), _) => RunStatus::Interrupted,
            (Some("failed"), _) | (None, Some(false)) => RunStatus::Failed,
            (Some("ok"), _) | (None, Some(true)) => RunStatus::Ok,
            _ => RunStatus::Running,
        };
        Ok(JobStatus {
            job: r.get(0)?,
            started: crate::timeutil::js_iso(r.get(1)?),
            finished: r.get::<_, Option<i64>>(2)?.map(crate::timeutil::js_iso),
            ok,
            status,
            // The stored text of an error stays in the database: only its kind is shown
            message: r.get::<_, Option<String>>(4)?.map(|m| match status {
                RunStatus::Failed => {
                    Public::new(&format!("failed: {}", crate::secrets::error_class(&m)))
                }
                RunStatus::Interrupted => Public::new("interrupted"),
                // Written by spotweb from counts; masked all the same
                _ => Public::new(&m),
            }),
            failures: r
                .get::<_, Option<String>>(6)?
                .and_then(|f| serde_json::from_str::<Vec<PublicFailure>>(&f).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|f| PublicFailure {
                    area: public_area(&f.area),
                    error: Public::new(crate::secrets::error_class(&f.error)),
                })
                .collect(),
        })
    })?;
    rows.collect()
}

// ---------------------------------------------------------------------------
// Cross-border flows
// ---------------------------------------------------------------------------

/// Start of the latest stored flow interval in one direction
pub fn max_flow_period(c: &Connection, from: &str, to: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM flow WHERE from_area = ?1 AND to_area = ?2",
        params![from, to],
        |r| r.get(0),
    )
}

/// `(period, interval, MW)` for one direction. Returns the number of rows inserted or changed.
pub fn upsert_flows(
    c: &mut Connection,
    from: &str,
    to: &str,
    rows: &[(i64, String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO flow (from_area, to_area, period, interval, value) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (from_area, to_area, period, interval) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (period, interval, value) in rows {
            changed += st.execute(params![from, to, period, interval, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Replace flow rows finer than an hour that start before `before` with hourly averages
/// (hours in UTC, which are whole hours in every time zone we use). An hour that already has
/// an hourly row keeps it. Returns the number of rows removed.
pub fn compact_flows(c: &mut Connection, before: i64) -> rusqlite::Result<usize> {
    let before = before - before.rem_euclid(3_600_000);
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO flow (from_area, to_area, period, interval, value)
         SELECT from_area, to_area, period - (period % 3600000) AS hour, 'PT60M', AVG(value)
         FROM flow WHERE period < ?1 AND interval <> 'PT60M'
         GROUP BY from_area, to_area, hour
         ON CONFLICT (from_area, to_area, period, interval) DO NOTHING",
        params![before],
    )?;
    let removed = tx.execute(
        "DELETE FROM flow WHERE period < ?1 AND interval <> 'PT60M'",
        params![before],
    )?;
    tx.commit()?;
    Ok(removed)
}

/// Flow rows in `[from, to)`
pub fn flow_rows(
    c: &Connection,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<crate::flows::FlowRow>> {
    let mut st = c.prepare_cached(
        "SELECT from_area, to_area, period, interval, value FROM flow WHERE period >= ?1 AND period < ?2",
    )?;
    let rows = st.query_map(params![from, to], |r| {
        let iv: String = r.get(3)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            crate::timeutil::interval_ms(&iv),
            r.get(4)?,
        ))
    })?;
    rows.collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct DataFreshness {
    pub latest_price: Option<String>,
    pub latest_generation: Option<String>,
    pub latest_load: Option<String>,
    pub latest_flow: Option<String>,
    pub exchange_rate_date: Option<String>,
}

/// Raw values for [`crate::health::check`]
pub struct HealthInputs {
    /// Stored price intervals `(start, length)` in ms per area, sorted
    pub prices: std::collections::HashMap<String, Vec<(i64, i64)>>,
    pub generation: Option<i64>,
    pub load: Option<i64>,
}

/// Prices are read from `since` (ms) on
pub fn health_inputs(c: &Connection, since: i64) -> rusqlite::Result<HealthInputs> {
    let mut prices = std::collections::HashMap::new();
    for country in crate::countries::COUNTRIES {
        for area in country.areas {
            let rows = spot_rows(c, area.name, since, i64::MAX)?
                .iter()
                .map(|r| (r.time, crate::timeutil::interval_ms(&r.interval)))
                .collect();
            prices.insert(area.name.to_string(), rows);
        }
    }
    let max = |sql: &str| c.query_row(sql, [], |r| r.get::<_, Option<i64>>(0));
    Ok(HealthInputs {
        prices,
        generation: max("SELECT MAX(period) FROM generation")?,
        load: max("SELECT MAX(period) FROM load")?,
    })
}

pub fn data_freshness(c: &Connection) -> rusqlite::Result<DataFreshness> {
    let max = |sql: &str| -> rusqlite::Result<Option<String>> {
        Ok(c.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))?
            .map(crate::timeutil::js_iso))
    };
    Ok(DataFreshness {
        latest_price: max("SELECT MAX(period) FROM spotprice")?,
        latest_generation: max("SELECT MAX(period) FROM generation")?,
        latest_load: max("SELECT MAX(period) FROM load")?,
        latest_flow: max("SELECT MAX(period) FROM flow")?,
        exchange_rate_date: c
            .query_row(
                "SELECT date FROM exchangerate ORDER BY period DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?,
    })
}

// ---------------------------------------------------------------------------
// Planned flows and capacity
// ---------------------------------------------------------------------------

/// What a `border_plan` row is
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    /// Day-ahead scheduled commercial exchange (A09)
    Schedule,
    /// Day-ahead transfer capacity (A61)
    Capacity,
}

impl PlanKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlanKind::Schedule => "schedule",
            PlanKind::Capacity => "capacity",
        }
    }
}

/// Start of the latest stored interval of one kind and direction
pub fn max_plan_period(
    c: &Connection,
    kind: PlanKind,
    from: &str,
    to: &str,
) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM border_plan WHERE kind = ?1 AND from_area = ?2 AND to_area = ?3",
        params![kind.as_str(), from, to],
        |r| r.get(0),
    )
}

/// `(period, interval, MW)` for one kind and direction. Returns the number of rows inserted or changed.
pub fn upsert_plan(
    c: &mut Connection,
    kind: PlanKind,
    from: &str,
    to: &str,
    rows: &[(i64, String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO border_plan (kind, from_area, to_area, period, interval, value)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (kind, from_area, to_area, period, interval) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (period, interval, value) in rows {
            changed += st.execute(params![kind.as_str(), from, to, period, interval, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Remove planned values that start before `before`. Returns the number of rows removed.
pub fn prune_plan(c: &Connection, before: i64) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM border_plan WHERE period < ?1", params![before])
}

/// Rows of one kind in `[from, to)`, in the same shape as flow rows
pub fn plan_rows(
    c: &Connection,
    kind: PlanKind,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<crate::flows::FlowRow>> {
    let mut st = c.prepare_cached(
        "SELECT from_area, to_area, period, interval, value FROM border_plan
         WHERE kind = ?1 AND period >= ?2 AND period < ?3",
    )?;
    let rows = st.query_map(params![kind.as_str(), from, to], |r| {
        let iv: String = r.get(3)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            crate::timeutil::interval_ms(&iv),
            r.get(4)?,
        ))
    })?;
    rows.collect()
}

// ---------------------------------------------------------------------------
// Hydro reservoirs
// ---------------------------------------------------------------------------

/// Start of the latest stored reservoir week of an area
pub fn max_reservoir_period(c: &Connection, area: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(period) FROM reservoir WHERE area = ?1",
        params![area],
        |r| r.get(0),
    )
}

/// `(period, MWh)` per week. Returns the number of rows inserted or changed.
#[cfg(test)]
pub fn upsert_reservoir(
    c: &mut Connection,
    area: &str,
    rows: &[(i64, f64)],
) -> rusqlite::Result<usize> {
    replace_reservoir(c, area, None, rows)
}

/// Stores `(period, MWh)` per week. With `replace_from`, the weeks from then on that are not in
/// `rows` are removed, so that a fresh answer for the recent weeks replaces what was stored for
/// them. Returns the number of rows inserted, changed or removed.
pub fn replace_reservoir(
    c: &mut Connection,
    area: &str,
    replace_from: Option<i64>,
    rows: &[(i64, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    if let Some(from) = replace_from {
        let keep: std::collections::HashSet<i64> = rows.iter().map(|r| r.0).collect();
        let stored: Vec<i64> = {
            let mut st =
                tx.prepare_cached("SELECT period FROM reservoir WHERE area = ?1 AND period >= ?2")?;
            let rows = st.query_map(params![area, from], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut del = tx.prepare_cached("DELETE FROM reservoir WHERE area = ?1 AND period = ?2")?;
        for period in stored.into_iter().filter(|p| !keep.contains(p)) {
            changed += del.execute(params![area, period])?;
        }
    }
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO reservoir (area, period, value) VALUES (?1, ?2, ?3)
             ON CONFLICT (area, period) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (period, value) in rows {
            changed += st.execute(params![area, period, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Every stored week of the given areas: `(area, period, MWh)`, oldest first
pub fn reservoir_rows(c: &Connection, areas: &[&str]) -> rusqlite::Result<Vec<(String, i64, f64)>> {
    let mut st = c.prepare_cached(
        "SELECT area, period, value FROM reservoir WHERE area = ?1 ORDER BY period",
    )?;
    let mut out = vec![];
    for a in areas {
        let rows = st.query_map(params![a], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        for r in rows {
            out.push(r?);
        }
    }
    out.sort_by_key(|r| r.1);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Day-ahead forecasts
// ---------------------------------------------------------------------------

/// Start of the latest stored interval of an area among `kinds`
pub fn max_forecast_period(
    c: &Connection,
    area: &str,
    kinds: &[&str],
) -> rusqlite::Result<Option<i64>> {
    let mut st =
        c.prepare_cached("SELECT MAX(period) FROM forecast WHERE area = ?1 AND kind = ?2")?;
    let mut max: Option<i64> = None;
    for k in kinds {
        let m: Option<i64> = st.query_row(params![area, k], |r| r.get(0))?;
        max = max.max(m);
    }
    Ok(max)
}

/// `(kind, period, interval, MW)`. Returns the number of rows inserted or changed.
pub fn upsert_forecast(
    c: &mut Connection,
    area: &str,
    rows: &[(&str, i64, String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO forecast (area, kind, period, interval, value) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (area, kind, period, interval) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (kind, period, interval, value) in rows {
            changed += st.execute(params![area, kind, period, interval, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Remove forecasts that start before `before`. Returns the number of rows removed.
pub fn prune_forecast(c: &Connection, before: i64) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM forecast WHERE period < ?1", params![before])
}

/// `(kind, period, interval ms, MW)` of an area in `[from, to)`
pub fn forecast_rows(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(String, i64, i64, f64)>> {
    let mut st = c.prepare_cached(
        "SELECT kind, period, interval, value FROM forecast
         WHERE area = ?1 AND period >= ?2 AND period < ?3 ORDER BY period",
    )?;
    let rows = st.query_map(params![area, from, to], |r| {
        let iv: String = r.get(2)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            crate::timeutil::interval_ms(&iv),
            r.get(3)?,
        ))
    })?;
    rows.collect()
}

// ---------------------------------------------------------------------------
// Weather
// ---------------------------------------------------------------------------

/// Store a new forecast for an area: its steps replace everything stored from the first of
/// them on, and what lies before it is kept. Returns the number of rows written.
pub fn replace_weather(
    c: &mut Connection,
    area: &str,
    steps: &[WeatherStep],
) -> rusqlite::Result<usize> {
    let Some(first) = steps.iter().map(|s| s.start).min() else {
        return Ok(0);
    };
    let tx = c.transaction()?;
    tx.execute(
        "DELETE FROM weather WHERE area = ?1 AND period >= ?2",
        params![area, first],
    )?;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO weather (area, period, hours, temperature, wind, precipitation, cloud)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (area, period) DO UPDATE SET hours = excluded.hours,
                 temperature = excluded.temperature, wind = excluded.wind,
                 precipitation = excluded.precipitation, cloud = excluded.cloud",
        )?;
        for s in steps {
            st.execute(params![
                area,
                s.start,
                s.hours,
                s.temperature,
                s.wind,
                s.precipitation,
                s.cloud
            ])?;
        }
    }
    tx.commit()?;
    Ok(steps.len())
}

/// The stored steps of an area that start in `[from, to)`, oldest first
pub fn weather_steps(
    c: &Connection,
    area: &str,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<WeatherStep>> {
    let mut st = c.prepare_cached(
        "SELECT period, hours, temperature, wind, precipitation, cloud FROM weather
         WHERE area = ?1 AND period >= ?2 AND period < ?3 ORDER BY period",
    )?;
    let rows = st.query_map(params![area, from, to], |r| {
        Ok(WeatherStep {
            start: r.get(0)?,
            hours: r.get(1)?,
            temperature: r.get(2)?,
            wind: r.get(3)?,
            precipitation: r.get(4)?,
            cloud: r.get(5)?,
            six_hours: None,
        })
    })?;
    rows.collect()
}

/// Remove steps that start before `before`. Returns the number of rows removed.
pub fn prune_weather(c: &Connection, before: i64) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM weather WHERE period < ?1", params![before])
}

/// Store the days of an area, replacing the ones already there
pub fn upsert_weather_days(
    c: &mut Connection,
    area: &str,
    days: &[WeatherDay],
    now: i64,
) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT OR REPLACE INTO weather_day (area, day, hours, complete, resolution, temp_avg,
                 temp_min, temp_max, wind_avg, wind_max, precipitation, cloud, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for d in days {
            st.execute(params![
                area,
                d.date.to_string(),
                d.hours,
                d.complete,
                d.resolution,
                d.temp_avg,
                d.temp_min,
                d.temp_max,
                d.wind_avg,
                d.wind_max,
                d.precipitation,
                d.cloud,
                now
            ])?;
        }
    }
    tx.commit()
}

/// Remove the days of an area after `last`: days an earlier, longer forecast reached
pub fn remove_weather_days_after(
    c: &Connection,
    area: &str,
    last: &str,
) -> rusqlite::Result<usize> {
    c.execute(
        "DELETE FROM weather_day WHERE area = ?1 AND day > ?2",
        params![area, last],
    )
}

/// The stored days of an area, oldest first
pub fn weather_days(c: &Connection, area: &str) -> rusqlite::Result<Vec<WeatherDay>> {
    let mut st = c.prepare_cached(
        "SELECT day, hours, complete, resolution, temp_avg, temp_min, temp_max, wind_avg,
                wind_max, precipitation, cloud
         FROM weather_day WHERE area = ?1 ORDER BY day",
    )?;
    let rows = st.query_map(params![area], |r| {
        let day: String = r.get(0)?;
        Ok((
            day,
            WeatherDay {
                date: jiff::civil::Date::MIN,
                hours: r.get(1)?,
                complete: r.get(2)?,
                resolution: r.get(3)?,
                temp_avg: r.get(4)?,
                temp_min: r.get(5)?,
                temp_max: r.get(6)?,
                wind_avg: r.get(7)?,
                wind_max: r.get(8)?,
                precipitation: r.get(9)?,
                cloud: r.get(10)?,
            },
        ))
    })?;
    // A day that does not parse cannot have been written by `upsert_weather_days`
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(day, d)| {
            Some(WeatherDay {
                date: day.parse().ok()?,
                ..d
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Transmission outages
// ---------------------------------------------------------------------------

/// Store what ENTSO-e answered for one direction of a border when asked from `window_start`
/// on: the active notices replace every stored notice of the direction that ends after
/// `window_start`, so a notice that was cancelled or is no longer published goes away. Notices
/// that ended before it are kept. Returns the number of notices stored.
pub fn replace_transmission(
    c: &mut Connection,
    from: &str,
    to: &str,
    window_start: i64,
    notices: &[TransmissionNotice],
    now: i64,
) -> rusqlite::Result<usize> {
    // Paging can return a document twice, and in more than one revision: the latest counts
    let mut latest: HashMap<(&str, i64), &TransmissionNotice> = HashMap::new();
    for n in notices {
        let e = latest.entry((n.mrid.as_str(), n.ts)).or_insert(n);
        if n.revision > e.revision {
            *e = n;
        }
    }
    let tx = c.transaction()?;
    tx.execute(
        "DELETE FROM transmission_outage WHERE from_area = ?1 AND to_area = ?2 AND end_date > ?3",
        params![from, to, window_start],
    )?;
    let mut stored = 0;
    {
        let mut ins = tx.prepare_cached(
            "INSERT OR REPLACE INTO transmission_outage (from_area, to_area, mrid, ts, revision,
                 business_type, published, start_date, end_date, asset, asset_type, location,
                 reason_code, reason_text, availability, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )?;
        for n in latest.values().filter(|n| n.active) {
            let availability = serde_json::to_string(&n.availability)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            stored += ins.execute(params![
                from,
                to,
                n.mrid,
                n.ts,
                n.revision,
                n.business_type,
                n.published,
                n.start,
                n.end,
                n.asset,
                n.asset_type,
                n.location,
                n.reason_code,
                n.reason_text,
                availability,
                now
            ])?;
        }
    }
    tx.commit()?;
    Ok(stored)
}

/// Notices that overlap `[from, to)` as `(from area, to area, notice)`, by direction and start
pub fn transmission_notices(
    c: &Connection,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(String, String, TransmissionNotice)>> {
    let mut st = c.prepare_cached(
        "SELECT from_area, to_area, mrid, ts, revision, business_type, published, start_date,
                end_date, asset, asset_type, location, reason_code, reason_text, availability
         FROM transmission_outage WHERE end_date > ?1 AND start_date < ?2
         ORDER BY from_area, to_area, start_date, mrid, ts",
    )?;
    let rows = st.query_map(params![from, to], |r| {
        let availability: String = r.get(14)?;
        // Notices stored by 2.17.0 can hold placeholder values
        let mut availability: Vec<crate::transmission::Block> = serde_json::from_str(&availability)
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    14,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
        availability.retain(|b| crate::transmission::plausible(b.2));
        Ok((
            r.get(0)?,
            r.get(1)?,
            TransmissionNotice {
                mrid: r.get(2)?,
                ts: r.get(3)?,
                revision: r.get(4)?,
                active: true,
                business_type: r.get(5)?,
                published: r.get(6)?,
                start: r.get(7)?,
                end: r.get(8)?,
                asset: r.get(9)?,
                asset_type: r.get(10)?,
                location: r.get(11)?,
                reason_code: r.get(12)?,
                reason_text: r.get(13)?,
                domains: None,
                availability,
            },
        ))
    })?;
    rows.collect()
}

/// The highest measured flow (MW) per direction since `since`: `(from area, to area, MW)`
pub fn highest_flows(c: &Connection, since: i64) -> rusqlite::Result<Vec<(String, String, f64)>> {
    let mut st = c.prepare_cached(
        "SELECT from_area, to_area, MAX(value) FROM flow WHERE period >= ?1
         GROUP BY from_area, to_area",
    )?;
    let rows = st.query_map(params![since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}

/// Remove notices that ended before `before`. Returns the number of rows removed.
pub fn prune_transmission(c: &Connection, before: i64) -> rusqlite::Result<usize> {
    c.execute(
        "DELETE FROM transmission_outage WHERE end_date < ?1",
        params![before],
    )
}

// ---------------------------------------------------------------------------
// News
// ---------------------------------------------------------------------------

/// One news item pushed by an external writer, see `crate::news`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NewsRow {
    pub id: String,
    /// Bidding zone (`SE3`), empty for items about a whole country or all of Europe
    pub area: String,
    /// Country id (`sv`), empty for items about all of Europe
    pub country: String,
    /// The day (`YYYY-MM-DD`) the item is about
    pub day: String,
    pub published: i64,
    pub updated: i64,
    pub importance: i64,
    pub data: serde_json::Value,
}

/// Insert new items and update changed ones; `published` of an existing item is kept.
/// Returns the number of items inserted or changed.
pub fn upsert_news(c: &mut Connection, rows: &[NewsRow]) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO news (id, area, country, day, published, updated, importance, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET area = excluded.area, country = excluded.country,
                 updated = excluded.updated, importance = excluded.importance, data = excluded.data
             WHERE data IS NOT excluded.data OR importance IS NOT excluded.importance
                 OR area IS NOT excluded.area OR country IS NOT excluded.country",
        )?;
        for r in rows {
            changed += st.execute(params![
                r.id,
                r.area,
                r.country,
                r.day,
                r.published,
                r.updated,
                r.importance,
                r.data.to_string()
            ])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Which items to list, newest first
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct NewsFilter {
    pub area: Option<String>,
    pub country: Option<String>,
    /// Only items written in this language
    pub lang: Option<&'static str>,
    pub day: Option<String>,
    pub min_importance: i64,
    /// Only items published before this time (ms), for paging
    pub before: Option<i64>,
    pub limit: usize,
}

fn news_row(r: &rusqlite::Row) -> rusqlite::Result<NewsRow> {
    let data: String = r.get(7)?;
    Ok(NewsRow {
        id: r.get(0)?,
        area: r.get(1)?,
        country: r.get(2)?,
        day: r.get(3)?,
        published: r.get(4)?,
        updated: r.get(5)?,
        importance: r.get(6)?,
        data: serde_json::from_str(&data).unwrap_or_default(),
    })
}

const NEWS_COLUMNS: &str = "id, area, country, day, published, updated, importance, data";

pub fn news_list(c: &Connection, f: &NewsFilter) -> rusqlite::Result<Vec<NewsRow>> {
    let mut sql = format!("SELECT {NEWS_COLUMNS} FROM news WHERE importance >= ?1");
    let mut args: Vec<rusqlite::types::Value> = vec![f.min_importance.into()];
    let mut add = |col: &str, v: rusqlite::types::Value| {
        args.push(v);
        sql.push_str(&format!(" AND {col} ?{}", args.len()));
    };
    if let Some(a) = &f.area {
        add("area =", a.clone().into());
    }
    if let Some(cty) = &f.country {
        add("country =", cty.clone().into());
    }
    if let Some(d) = &f.day {
        add("day =", d.clone().into());
    }
    if let Some(b) = f.before {
        add("published <", b.into());
    }
    if let Some(l) = f.lang {
        args.push(format!("$.texts.{l}").into());
        sql.push_str(&format!(
            " AND json_type(data, ?{}) IS NOT NULL",
            args.len()
        ));
    }
    sql.push_str(&format!(
        " ORDER BY published DESC, importance DESC, id LIMIT {}",
        f.limit.clamp(1, 1000)
    ));
    let mut st = c.prepare_cached(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(args), news_row)?;
    rows.collect()
}

pub fn news_get(c: &Connection, id: &str) -> rusqlite::Result<Option<NewsRow>> {
    c.query_row(
        &format!("SELECT {NEWS_COLUMNS} FROM news WHERE id = ?1"),
        params![id],
        news_row,
    )
    .optional()
}

/// The items of the same zone and country published just before and just after `item`
pub fn news_neighbours(
    c: &Connection,
    item: &NewsRow,
) -> rusqlite::Result<(Option<NewsRow>, Option<NewsRow>)> {
    let q = |cmp: &str, order: &str| {
        format!(
            "SELECT {NEWS_COLUMNS} FROM news WHERE area = ?1 AND country = ?2
                 AND (published, id) {cmp} (?3, ?4)
             ORDER BY published {order}, id {order} LIMIT 1"
        )
    };
    let args = params![item.area, item.country, item.published, item.id];
    let prev = c.query_row(&q("<", "DESC"), args, news_row).optional()?;
    let next = c.query_row(&q(">", "ASC"), args, news_row).optional()?;
    Ok((prev, next))
}

pub fn news_delete(c: &Connection, id: &str) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM news WHERE id = ?1", params![id])
}

// ---------------------------------------------------------------------------
// Installed capacity
// ---------------------------------------------------------------------------

/// Years with installed capacity stored for an area
pub fn installed_years(c: &Connection, area: &str) -> rusqlite::Result<Vec<i64>> {
    let mut st =
        c.prepare_cached("SELECT DISTINCT year FROM installed WHERE area = ?1 ORDER BY year")?;
    let rows = st.query_map(params![area], |r| r.get(0))?;
    rows.collect()
}

/// `(psr, MW)` for one area and year. Returns the number of rows inserted or changed.
pub fn upsert_installed(
    c: &mut Connection,
    area: &str,
    year: i64,
    rows: &[(String, f64)],
) -> rusqlite::Result<usize> {
    let tx = c.transaction()?;
    let mut changed = 0;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO installed (area, year, psr, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (area, year, psr) DO UPDATE SET value = excluded.value
             WHERE value IS NOT excluded.value",
        )?;
        for (psr, value) in rows {
            changed += st.execute(params![area, year, psr, value])?;
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Installed capacity of one production type summed over `areas`, each area with its latest
/// year up to `year`. `None` when no area has a value.
pub fn installed_capacity(
    c: &Connection,
    areas: &[&str],
    psr: &str,
    year: i64,
) -> rusqlite::Result<Option<f64>> {
    let mut st = c.prepare_cached(
        "SELECT value FROM installed WHERE area = ?1 AND psr = ?2 AND year <= ?3
         ORDER BY year DESC LIMIT 1",
    )?;
    let mut sum = None;
    for a in areas {
        if let Some(v) = st
            .query_row(params![a, psr, year], |r| r.get::<_, f64>(0))
            .optional()?
        {
            *sum.get_or_insert(0.0) += v;
        }
    }
    Ok(sum)
}

/// `psr_group` per ENTSO-e production type code (`B14` is `nuclear`)
pub fn psr_groups(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut st = c.prepare_cached("SELECT psr, psr_group FROM psr")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

/// Year and installed capacity per `psr_group` (MW)
pub type InstalledByGroup = (i64, Vec<(String, f64)>);

/// Installed capacity of an area per `psr_group` (MW), from its latest year up to `year`.
/// `None` when the area has no year stored.
pub fn installed_by_group(
    c: &Connection,
    area: &str,
    year: i64,
) -> rusqlite::Result<Option<InstalledByGroup>> {
    let Some(y) = c
        .prepare_cached("SELECT MAX(year) FROM installed WHERE area = ?1 AND year <= ?2")?
        .query_row(params![area, year], |r| r.get::<_, Option<i64>>(0))?
    else {
        return Ok(None);
    };
    let mut st = c.prepare_cached(
        "SELECT p.psr_group, SUM(i.value) FROM installed i JOIN psr p ON p.psr = i.psr
         WHERE i.area = ?1 AND i.year = ?2 GROUP BY p.psr_group ORDER BY p.psr_group",
    )?;
    let rows = st.query_map(params![area, y], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(Some((y, rows.collect::<rusqlite::Result<_>>()?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    const DAY: i64 = 24 * 3_600_000;

    fn outage(
        mrid: &str,
        ts: i64,
        revision: i64,
        status: Option<&str>,
        start: i64,
        end: i64,
    ) -> NewOutage {
        NewOutage {
            mrid: mrid.into(),
            ts,
            revision: Some(revision),
            doc_status: status.map(str::to_string),
            start_date: Some(start),
            end_date: Some(end),
            resource_name: Some(format!("{mrid}-{ts}")),
            availability: vec![(start, end, 10.0 + ts as f64)],
            ..Default::default()
        }
    }

    fn count(c: &Connection, table: &str) -> i64 {
        c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn reservoir_recent_weeks_are_replaced() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let w = 7 * DAY;
        let stored = |c: &Connection| reservoir_rows(c, &["SE1"]).unwrap();
        upsert_reservoir(&mut c, "SE1", &[(0, 1.0), (w, 2.0), (2 * w, 2.0)]).unwrap();
        // Week 2 was invented; the new answer from week 1 on has only week 1 (changed)
        let n = replace_reservoir(&mut c, "SE1", Some(w), &[(w, 3.0)]).unwrap();
        assert_eq!(n, 2);
        let v: Vec<(i64, f64)> = stored(&c).into_iter().map(|r| (r.1, r.2)).collect();
        assert_eq!(v, vec![(0, 1.0), (w, 3.0)]);
        // Without `replace_from` nothing is removed
        replace_reservoir(&mut c, "SE1", None, &[(2 * w, 4.0)]).unwrap();
        assert_eq!(stored(&c).len(), 3);
    }

    #[test]
    fn outages_time_series_and_doc_status() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let now = 1000 * DAY;
        let names = |rows: Vec<OutageRow>| {
            let mut v: Vec<_> = rows.into_iter().filter_map(|o| o.resource_name).collect();
            v.sort();
            v
        };
        // Both TimeSeries of a document are stored
        let doc = [
            outage("A", 0, 1, Some("A05"), now - DAY, now + DAY),
            outage("A", 1, 1, Some("A05"), now - DAY, now + DAY),
            outage("B", 0, 1, None, now + DAY, now + 2 * DAY),
        ];
        assert_eq!(replace_outages(&mut c, "sv", &doc, now).unwrap(), 3);
        let current = current_outages(&c, "sv", now).unwrap();
        assert_eq!(names(current.clone()), ["A-0", "A-1"]);
        assert_eq!(
            current.iter().filter_map(|o| o.available).sum::<f64>(),
            21.0
        );
        assert_eq!(names(future_outages(&c, "sv", now).unwrap()), ["B-0"]);
        // Same revision again: nothing written
        assert_eq!(replace_outages(&mut c, "sv", &doc, now).unwrap(), 0);

        // A later revision with fewer TimeSeries replaces the whole document
        let rev2 = [outage("A", 0, 2, Some("A05"), now - DAY, now + DAY)];
        assert_eq!(replace_outages(&mut c, "sv", &rev2, now).unwrap(), 1);
        assert_eq!(names(current_outages(&c, "sv", now).unwrap()), ["A-0"]);
        assert_eq!(count(&c, "outage_availability"), 2);

        // Withdrawn (A13) and cancelled (A09) revisions hide the earlier active ones, also when
        // the older revision comes in the same batch
        let withdrawn = [
            outage("A", 0, 2, Some("A05"), now - DAY, now + DAY),
            outage("A", 0, 3, Some("A13"), now - DAY, now + DAY),
            outage("B", 0, 2, Some("A09"), now + DAY, now + 2 * DAY),
        ];
        assert_eq!(replace_outages(&mut c, "sv", &withdrawn, now).unwrap(), 2);
        assert!(current_outages(&c, "sv", now).unwrap().is_empty());
        assert!(future_outages(&c, "sv", now).unwrap().is_empty());
        // An older revision fetched later does not bring it back
        assert_eq!(replace_outages(&mut c, "sv", &rev2, now).unwrap(), 0);
        assert!(current_outages(&c, "sv", now).unwrap().is_empty());
    }

    #[test]
    fn duplicate_document_in_batch_is_written_once() {
        // Paging with offsets can return the same document twice when the result set shifts
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let now = 1000 * DAY;
        let doc = [
            outage("A", 0, 1, Some("A05"), now - DAY, now + DAY),
            outage("A", 1, 1, Some("A05"), now - DAY, now + DAY),
            outage("A", 0, 1, Some("A05"), now - DAY, now + DAY),
            outage("A", 1, 1, Some("A05"), now - DAY, now + DAY),
        ];
        assert_eq!(replace_outages(&mut c, "sv", &doc, now).unwrap(), 2);
        assert_eq!(count(&c, "outage"), 2);
        assert_eq!(count(&c, "outage_availability"), 2);
    }

    #[test]
    fn old_flows_are_compacted_to_hours() {
        const H: i64 = 3_600_000;
        const Q: i64 = 900_000;
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let q = |p: i64, v: f64| (p, "PT15M".to_string(), v);
        // Hour 0 at 15 minutes, hour 1 has an hourly row too, hour 3 is recent
        let rows = [
            q(0, 100.0),
            q(Q, 200.0),
            q(2 * Q, 300.0),
            q(3 * Q, 400.0),
            q(H, 10.0),
            (H, "PT60M".to_string(), 50.0),
            q(3 * H, 7.0),
        ];
        upsert_flows(&mut c, "SE3", "FI", &rows).unwrap();
        // The cut-off is rounded down to a whole hour
        assert_eq!(compact_flows(&mut c, 2 * H + Q).unwrap(), 5);
        let left: Vec<(i64, String, f64)> = c
            .prepare("SELECT period, interval, value FROM flow ORDER BY period, interval")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            left,
            vec![
                (0, "PT60M".into(), 250.0),
                (H, "PT60M".into(), 50.0),
                (3 * H, "PT15M".into(), 7.0),
            ]
        );
        assert_eq!(compact_flows(&mut c, 2 * H).unwrap(), 0);
    }

    #[test]
    fn old_outages_are_pruned() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let now = 1000 * DAY;
        let rows = [
            outage("OLD", 0, 1, None, now - 100 * DAY, now - 91 * DAY),
            outage("OLD", 1, 1, None, now - 100 * DAY, now - 91 * DAY),
            outage("RECENT", 0, 1, None, now - 100 * DAY, now - 89 * DAY),
        ];
        replace_outages(&mut c, "sv", &rows, now - 200 * DAY).unwrap();
        let fi = [outage(
            "OLD-FI",
            0,
            1,
            None,
            now - 100 * DAY,
            now - 91 * DAY,
        )];
        replace_outages(&mut c, "fi", &fi, now - 200 * DAY).unwrap();
        assert_eq!(count(&c, "outage"), 4);
        // Pruning runs with every replace, for that country, even when nothing new is written
        assert_eq!(replace_outages(&mut c, "sv", &[], now).unwrap(), 0);
        let left: Vec<(String, String)> = c
            .prepare("SELECT mrid, country FROM outage ORDER BY mrid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            left,
            [
                ("OLD-FI".to_string(), "fi".to_string()),
                ("RECENT".into(), "sv".into())
            ]
        );
        assert_eq!(count(&c, "outage_availability"), 2);
    }

    #[test]
    fn spot_roundtrip_and_upsert() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        upsert_spot(
            &mut c,
            "sv",
            "SE1",
            &[(1000, "PT60M".into(), 10.0), (2000, "PT60M".into(), 11.0)],
        )
        .unwrap();
        // Only rows that are new or changed count
        let rows = [(1000, "PT60M".into(), 12.0), (2000, "PT60M".into(), 11.0)];
        assert_eq!(upsert_spot(&mut c, "sv", "SE1", &rows).unwrap(), 1);
        assert_eq!(upsert_spot(&mut c, "sv", "SE1", &rows).unwrap(), 0);
        let rows = spot_rows(&c, "SE1", 0, 5000).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].price, 12.0);
        assert_eq!(max_spot_period(&c, "SE1").unwrap(), Some(2000));
    }

    #[test]
    fn generation_load_and_aggregation() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        for (area, v) in [("BZN|SE1", 100.0), ("BZN|SE2", 200.0)] {
            upsert_generation(
                &mut c,
                area,
                &[
                    (1000, "PT15M".into(), "B12".into(), 0, v),
                    (1000, "PT15M".into(), "B14".into(), 0, v / 2.0),
                ],
            )
            .unwrap();
            upsert_load(&mut c, area, &[(1000, "PT15M".into(), v)]).unwrap();
        }
        // SE2 only has data for period 2000 -> must not be aggregated
        upsert_load(&mut c, "BZN|SE2", &[(2000, "PT15M".into(), 1.0)]).unwrap();
        assert_eq!(
            upsert_load(&mut c, "BZN|SE2", &[(2000, "PT15M".into(), 1.0)]).unwrap(),
            0
        );
        assert_eq!(max_load_period(&c, "BZN|SE2").unwrap(), Some(2000));
        aggregate_country(&mut c, "Sweden (SE)", &["BZN|SE1", "BZN|SE2"], 0).unwrap();
        let g = generation(&c, "Sweden (SE)", 0, 5000, "PT15M").unwrap();
        let water: f64 = g
            .iter()
            .filter(|r| r.1.as_deref() == Some("water"))
            .map(|r| r.2)
            .sum();
        assert_eq!(water, 300.0);
        let l = load(&c, "Sweden (SE)", 0, 5000, "PT15M").unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].1, 300.0);
        let net = net_generation(&c, "Sweden (SE)", 0, 5000).unwrap();
        assert_eq!(net, vec![(1000, 150.0)]);
        let cur = current_generation_and_load(&c, 0).unwrap();
        let se = cur.iter().find(|r| r.area == "Sweden (SE)").unwrap();
        assert_eq!(se.generation_total, Some(450.0));
        assert_eq!(se.primary_psr_group.as_deref(), Some("water"));
        assert_eq!(se.load_total, Some(300.0));
        assert_eq!(
            se.mix,
            vec![("water".to_string(), 300.0), ("nuclear".to_string(), 150.0)]
        );
        // SE2 has load for period 2000 but generation only up to 1000: the load must
        // match the generation period, not be the newest load row
        let se2 = cur.iter().find(|r| r.area == "BZN|SE2").unwrap();
        assert_eq!(se2.load_total, Some(200.0));
        assert_eq!(se2.net_generation, Some(100.0));
    }

    #[test]
    fn missing_types_are_filled_with_their_last_value() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let h = 3_600_000;
        // Wind is missing in the newest hour, and in an hour more than the fill window
        // after its last value
        upsert_generation(
            &mut c,
            "BZN|DE-LU",
            &[
                (0, "PT60M".into(), "B05".into(), 0, 100.0),
                (0, "PT60M".into(), "B19".into(), 0, 300.0),
                (h, "PT60M".into(), "B05".into(), 0, 110.0),
                (5 * h, "PT60M".into(), "B05".into(), 0, 120.0),
            ],
        )
        .unwrap();
        for p in [0, h, 5 * h] {
            upsert_load(&mut c, "BZN|DE-LU", &[(p, "PT60M".into(), 400.0)]).unwrap();
        }
        let g = generation(&c, "BZN|DE-LU", 0, 6 * h, "PT60M").unwrap();
        let wind = |p| {
            g.iter()
                .find(|r| r.0 == p && r.1.as_deref() == Some("wind"))
                .map(|r| r.2)
        };
        assert_eq!(wind(h), Some(300.0));
        assert_eq!(wind(5 * h), None);
        let net = net_generation(&c, "BZN|DE-LU", 0, 6 * h).unwrap();
        assert_eq!(net, vec![(0, 0.0), (h, 10.0), (5 * h, -280.0)]);
        // A later range still sees values from before it
        let g = generation(&c, "BZN|DE-LU", h, 6 * h, "PT60M").unwrap();
        assert!(g.iter().any(|r| r.0 == h && r.1.as_deref() == Some("wind")));
    }

    #[test]
    fn derived_values_use_latest_value_per_type() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        // Wind and solar are published one interval later than coal: the newest period
        // holds only coal, but the derived values must still count wind and solar
        upsert_generation(
            &mut c,
            "BZN|DE-LU",
            &[
                (1000, "PT15M".into(), "B05".into(), 0, 100.0),
                (1000, "PT15M".into(), "B16".into(), 0, 100.0),
                (1000, "PT15M".into(), "B19".into(), 0, 200.0),
                (2000, "PT15M".into(), "B05".into(), 0, 100.0),
            ],
        )
        .unwrap();
        let cur = current_generation_and_load(&c, 0).unwrap();
        let de = cur.iter().find(|r| r.area == "BZN|DE-LU").unwrap();
        assert_eq!(de.generation_total, Some(400.0));
        assert_eq!(de.derived.renewable, Some(75.0));
        assert_eq!(de.derived.fossil_free, Some(75.0));
        assert_eq!(
            de.mix,
            vec![
                ("wind".to_string(), 200.0),
                ("coal".to_string(), 100.0),
                ("solar".to_string(), 100.0)
            ]
        );
    }

    #[test]
    fn exchange_rate_history_and_v1_rows() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        const DAY: i64 = 86_400_000;
        let mut e = BTreeMap::new();
        e.insert("USD".to_string(), 1.1);
        e.insert("SEK".to_string(), 11.0);
        // A 1.x row at local midnight, then ECB days
        insert_exchange_rates(&mut c, "2021-01-05", 10 * DAY - 3_600_000, &e).unwrap();
        assert!(!has_exchange_rate_history_from(&c, 10 * DAY).unwrap());
        let days = [("1970-01-10", 9 * DAY, &e), ("1970-01-11", 10 * DAY, &e)];
        assert_eq!(insert_exchange_rate_days(&mut c, &days).unwrap(), 4);
        // Unchanged rows are not rewritten
        assert_eq!(insert_exchange_rate_days(&mut c, &days).unwrap(), 0);
        assert!(has_exchange_rate_history_from(&c, 9 * DAY).unwrap());
        assert!(!has_exchange_rate_history_from(&c, 8 * DAY).unwrap());
        assert_eq!(exchange_rate_history(&c, "SEK").unwrap().len(), 3);
        assert_eq!(remove_v1_exchange_rates(&c, 9 * DAY).unwrap(), 2);
        assert_eq!(
            exchange_rate_history(&c, "SEK").unwrap(),
            vec![(9 * DAY, 11.0), (10 * DAY, 11.0)]
        );
        let h = crate::web::data::RateHistory(vec![(9 * DAY, 11.0), (12 * DAY, 12.0)]);
        assert_eq!(h.at(8 * DAY), Some(11.0));
        assert_eq!(h.at(11 * DAY), Some(11.0));
        assert_eq!(h.at(12 * DAY), Some(12.0));
        assert_eq!(crate::web::data::RateHistory::default().at(0), None);
    }

    #[test]
    fn exchange_rate_latest() {
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let mut e = BTreeMap::new();
        e.insert("SEK".to_string(), 11.0);
        insert_exchange_rates(&mut c, "2024-01-01", 1, &e).unwrap();
        e.insert("SEK".to_string(), 11.5);
        insert_exchange_rates(&mut c, "2024-01-02", 2, &e).unwrap();
        let r = exchange_rates(&c).unwrap();
        assert_eq!(r.rate("SEK"), Some(11.5));
        assert_eq!(r.rate("öre"), Some(11.5));
        assert_eq!(r.rate("EUR"), Some(1.0));
        assert_eq!(r.date, "2024-01-02");
    }

    #[test]
    fn job_status_partial() {
        let db = Db::open_memory();
        let c = db.conn().unwrap();
        let a = job_started(&c, "load", 1).unwrap();
        // Row written by 2.0.1, without status
        c.execute(
            "UPDATE job_run SET finished = 2, ok = 1, message = 'x' WHERE id = ?1",
            params![a],
        )
        .unwrap();
        let p = job_started(&c, "prices", 1).unwrap();
        let f = vec![AreaFailure {
            area: "SE2".into(),
            error: "upstream timeout".into(),
        }];
        job_finished(&c, p, 2, RunStatus::Partial, "stored 10 rows", &f).unwrap();
        job_started(&c, "outages", 1).unwrap();
        let runs = latest_job_runs(&c).unwrap();
        let get = |j: &str| runs.iter().find(|r| r.job == j).unwrap();
        assert_eq!(get("load").status, RunStatus::Ok);
        assert_eq!(get("prices").status, RunStatus::Partial);
        assert_eq!(get("prices").ok, Some(true));
        assert_eq!(get("prices").failures.len(), 1);
        assert_eq!(&*get("prices").failures[0].area, "SE2");
        assert_eq!(&*get("prices").failures[0].error, "upstream_timeout");
        assert_eq!(get("outages").status, RunStatus::Running);
    }

    #[test]
    fn job_status_masks_stored_token() {
        let db = Db::open_memory();
        let c = db.conn().unwrap();
        let leaked = "error sending request for url (https://x/api?securityToken=tok-1&a=b)";
        let p = job_started(&c, "prices", 1).unwrap();
        let f = vec![AreaFailure {
            area: "SE2".into(),
            error: leaked.into(),
        }];
        job_finished(&c, p, 2, RunStatus::Failed, leaked, &f).unwrap();
        // Nothing secret is even stored
        let stored: String = c
            .query_row(
                "SELECT message || failures FROM job_run WHERE id = ?1",
                [p],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!stored.contains("tok-1"), "{stored}");
        // Rows stored raw by older versions are sanitized on read
        let old = job_started(&c, "load", 1).unwrap();
        c.execute(
            "UPDATE job_run SET finished = 2, ok = 0, status = 'failed', message = ?2, failures = ?3 WHERE id = ?1",
            params![old, leaked, serde_json::to_string(&f).unwrap()],
        )
        .unwrap();
        let runs = latest_job_runs(&c).unwrap();
        let json = serde_json::to_string(&runs).unwrap();
        assert!(!json.contains("tok-1"), "{json}");
        assert!(!json.contains("securityToken"), "{json}");
        // Only the kind of error is shown, never its text
        assert!(!json.contains("https://x/api"), "{json}");
        let load = runs.iter().find(|r| r.job == "load").unwrap();
        assert_eq!(load.message.as_deref(), Some("failed: connection"));
        assert_eq!(&*load.failures[0].area, "SE2");
        assert_eq!(&*load.failures[0].error, "connection");
    }

    #[test]
    fn job_status_shows_the_kind_of_error_only() {
        let db = Db::open_memory();
        let c = db.conn().unwrap();
        let text =
            "all price requests failed: SE1: ENTSO-e: HTTP 503; SE2: <html>secret page</html>";
        let p = job_started(&c, "prices", 1).unwrap();
        let f = vec![
            AreaFailure {
                area: "schedule:SE3>FI".into(),
                error: "parsing: unexpected <b>text from outside</b>".into(),
            },
            AreaFailure {
                area: "not a name: <script>".into(),
                error: "ENTSO-e: 429 rate limited".into(),
            },
        ];
        job_finished(&c, p, 2, RunStatus::Failed, text, &f).unwrap();
        let ok = job_started(&c, "load", 1).unwrap();
        job_finished(
            &c,
            ok,
            2,
            RunStatus::Partial,
            "stored 10 load rows, 1 areas failed",
            &[],
        )
        .unwrap();
        let runs = latest_job_runs(&c).unwrap();
        let json = serde_json::to_string(&runs).unwrap();
        assert!(
            !json.contains("secret page") && !json.contains("from outside"),
            "{json}"
        );
        assert!(!json.contains("script"), "{json}");
        let get = |j: &str| runs.iter().find(|r| r.job == j).unwrap();
        assert_eq!(get("prices").message.as_deref(), Some("failed: http_5xx"));
        let shown: Vec<(&str, &str)> = get("prices")
            .failures
            .iter()
            .map(|f| (&*f.area, &*f.error))
            .collect();
        assert_eq!(
            shown,
            vec![("schedule:SE3>FI", "other"), ("other", "rate_limited")]
        );
        // The summary of a run that did not fail is spotweb's own and is shown
        assert_eq!(
            get("load").message.as_deref(),
            Some("stored 10 load rows, 1 areas failed")
        );
        // The text is still in the database, for whoever can read that
        let stored: String = c
            .query_row("SELECT message FROM job_run WHERE id = ?1", [p], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(stored.contains("HTTP 503"));
    }

    #[test]
    fn job_status_interrupted() {
        let db = Db::open_memory();
        let c = db.conn().unwrap();
        let done = job_started(&c, "load", 1).unwrap();
        job_finished(&c, done, 2, RunStatus::Ok, "stored 1 rows", &[]).unwrap();
        job_started(&c, "outages", 3).unwrap();
        assert_eq!(job_mark_interrupted(&c, 4, "server restarted").unwrap(), 1);
        // Nothing left to mark
        assert_eq!(job_mark_interrupted(&c, 5, "server restarted").unwrap(), 0);
        let runs = latest_job_runs(&c).unwrap();
        let get = |j: &str| runs.iter().find(|r| r.job == j).unwrap();
        assert_eq!(get("load").status, RunStatus::Ok);
        let o = get("outages");
        assert_eq!(o.status, RunStatus::Interrupted);
        assert_eq!(o.ok, Some(false));
        assert_eq!(
            o.finished.as_deref(),
            Some(crate::timeutil::js_iso(4).as_str())
        );
        assert_eq!(o.message.as_deref(), Some("interrupted"));
        assert_eq!(
            serde_json::to_value(o.status).unwrap(),
            serde_json::json!("interrupted")
        );
    }

    #[test]
    fn exchange_rate_after_v1_import() {
        // 1.x stored the rate fetched on 21 Nov (ECB's rate for 20 Nov) with the fetch date and local midnight
        let db = Db::open_memory();
        let mut c = db.conn().unwrap();
        let mut e = BTreeMap::new();
        e.insert("SEK".to_string(), 11.0);
        let v1_period = 1_763_679_600_000; // 2025-11-20T23:00:00Z = 2025-11-21 00:00 CET
        insert_exchange_rates(&mut c, "2025-11-21", v1_period, &e).unwrap();
        // ECB's rate for 21 Nov is stored at midnight UTC and must not be treated as a duplicate
        let ecb_period = 1_763_683_200_000; // 2025-11-21T00:00:00Z
        assert!(!has_exchange_rates_for(&c, ecb_period).unwrap());
        e.insert("SEK".to_string(), 11.2);
        insert_exchange_rates(&mut c, "2025-11-21", ecb_period, &e).unwrap();
        assert!(has_exchange_rates_for(&c, ecb_period).unwrap());
        assert_eq!(exchange_rates(&c).unwrap().rate("SEK"), Some(11.2));
        assert_eq!(
            data_freshness(&c).unwrap().exchange_rate_date.as_deref(),
            Some("2025-11-21")
        );
    }
}
