//! Day-ahead forecasts (ENTSO-e A65 load and A69 wind and solar, processType A01) per hour, and
//! the residual load: what is left of the forecast load after wind and solar. Little wind and
//! high load leave a large residual load for hydro, nuclear, fossil power and imports, and that
//! is what usually makes a day expensive.

use serde::Serialize;

use crate::timeutil::HOUR_MS;

pub const LOAD: &str = "load";
pub const SOLAR: &str = "solar";
pub const WIND_ONSHORE: &str = "wind_onshore";
pub const WIND_OFFSHORE: &str = "wind_offshore";
/// Kinds stored from the wind and solar forecast (A69)
pub const RENEWABLE: [&str; 3] = [SOLAR, WIND_ONSHORE, WIND_OFFSHORE];

/// Stored kind of an A69 production type, `None` for types that are not kept
pub fn psr_kind(psr: &str) -> Option<&'static str> {
    match psr {
        "B16" => Some(SOLAR),
        "B18" => Some(WIND_OFFSHORE),
        "B19" => Some(WIND_ONSHORE),
        _ => None,
    }
}

/// One hour of a day, MW (averages of the hour), price in EUR/MWh
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Hour {
    pub start: i64,
    pub load: Option<f64>,
    pub wind: Option<f64>,
    pub solar: Option<f64>,
    /// Load minus wind and solar. A zone without a wind or solar forecast counts it as zero.
    pub residual: Option<f64>,
    pub price: Option<f64>,
}

/// An hour with a value
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Peak {
    pub start: i64,
    pub value: f64,
}

/// Forecasts of one local day per hour, with averages over the day
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Day {
    /// `YYYY-MM-DD`, local day of the zone
    pub day: String,
    pub hours: Vec<Hour>,
    /// Whether the load forecast covers every hour of the day
    pub complete: bool,
    pub load: Option<f64>,
    pub wind: Option<f64>,
    pub solar: Option<f64>,
    pub residual: Option<f64>,
    pub residual_min: Option<Peak>,
    pub residual_max: Option<Peak>,
    /// Share of the load covered by wind and solar over the day, %
    pub renewable_share: Option<f64>,
    /// Pearson correlation between residual load and price over the hours with both (at least
    /// six): near 1 when the price follows the residual load
    pub price_correlation: Option<f64>,
}

impl Day {
    pub fn has_data(&self) -> bool {
        self.load.is_some() || self.wind.is_some() || self.solar.is_some()
    }
}

/// Average per hour of `[from, to)` for each stored kind, from `(kind, period, interval ms, MW)`.
/// A kind stored in several resolutions uses the finest.
fn per_kind(
    rows: &[(String, i64, i64, f64)],
    from: i64,
    to: i64,
) -> std::collections::BTreeMap<&str, Vec<Option<f64>>> {
    let n = ((to - from + HOUR_MS - 1) / HOUR_MS).max(0) as usize;
    let mut finest: std::collections::BTreeMap<&str, i64> = Default::default();
    for (k, p, iv, _) in rows {
        if *p >= from && *p < to && *iv > 0 {
            let e = finest.entry(k.as_str()).or_insert(*iv);
            *e = (*e).min(*iv);
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for (kind, iv) in finest {
        let mut sum = vec![(0.0, 0u32); n];
        for (k, p, i, v) in rows {
            if k == kind && *i == iv && *p >= from && *p < to {
                let h = ((p - from) / HOUR_MS) as usize;
                sum[h].0 += v;
                sum[h].1 += 1;
            }
        }
        out.insert(
            kind,
            sum.into_iter()
                .map(|(s, c)| (c > 0).then_some(s / c as f64))
                .collect(),
        );
    }
    out
}

/// The hours of `[from, to)` from stored rows `(kind, period, interval ms, MW)`, without prices
pub fn hours(rows: &[(String, i64, i64, f64)], from: i64, to: i64) -> Vec<Hour> {
    let kinds = per_kind(rows, from, to);
    let n = ((to - from + HOUR_MS - 1) / HOUR_MS).max(0) as usize;
    // Sum of the kinds that the day has; `None` for an hour one of them is missing, and when
    // the day has none of them
    let sum = |names: &[&str], h: usize| -> Option<f64> {
        let present: Vec<&Vec<Option<f64>>> = names.iter().filter_map(|k| kinds.get(k)).collect();
        if present.is_empty() {
            return None;
        }
        present.iter().map(|v| v[h]).sum()
    };
    let has = |names: &[&str]| names.iter().any(|k| kinds.contains_key(k));
    let (has_wind, has_solar) = (has(&[WIND_ONSHORE, WIND_OFFSHORE]), has(&[SOLAR]));
    (0..n)
        .map(|h| {
            let load = kinds.get(LOAD).and_then(|v| v[h]);
            let wind = sum(&[WIND_ONSHORE, WIND_OFFSHORE], h);
            let solar = sum(&[SOLAR], h);
            let part = |v: Option<f64>, has: bool| if has { v } else { Some(0.0) };
            let residual = match (load, part(wind, has_wind), part(solar, has_solar)) {
                (Some(l), Some(w), Some(s)) if has_wind || has_solar => Some(l - w - s),
                _ => None,
            };
            Hour {
                start: from + h as i64 * HOUR_MS,
                load,
                wind,
                solar,
                residual,
                price: None,
            }
        })
        .collect()
}

fn avg(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (s, n) = v.fold((0.0, 0usize), |(s, n), x| (s + x, n + 1));
    (n > 0).then_some(s / n as f64)
}

fn correlation(pairs: &[(f64, f64)]) -> Option<f64> {
    if pairs.len() < 6 {
        return None;
    }
    let n = pairs.len() as f64;
    let (mx, my) = (
        pairs.iter().map(|p| p.0).sum::<f64>() / n,
        pairs.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx) * (x - mx);
        syy += (y - my) * (y - my);
    }
    (sxx > 0.0 && syy > 0.0).then(|| sxy / (sxx * syy).sqrt())
}

fn round(v: Option<f64>, scale: f64) -> Option<f64> {
    v.map(|v| (v * scale).round() / scale)
}

/// The day with prices `(start, EUR/MWh)` averaged per hour, and its averages
pub fn day(day: String, mut hours: Vec<Hour>, prices: &[(i64, f64)]) -> Day {
    for h in &mut hours {
        h.price = round(
            avg(prices
                .iter()
                .filter(|p| p.0 >= h.start && p.0 < h.start + HOUR_MS)
                .map(|p| p.1)),
            1000.0,
        );
        h.load = round(h.load, 1.0);
        h.wind = round(h.wind, 1.0);
        h.solar = round(h.solar, 1.0);
        h.residual = round(h.residual, 1.0);
    }
    let mean = |f: fn(&Hour) -> Option<f64>| round(avg(hours.iter().filter_map(f)), 1.0);
    let peaks = hours.iter().filter_map(|h| {
        Some(Peak {
            start: h.start,
            value: h.residual?,
        })
    });
    let residual_min = peaks.clone().min_by(|a, b| a.value.total_cmp(&b.value));
    let residual_max = peaks.max_by(|a, b| a.value.total_cmp(&b.value));
    let (load, wind, solar) = (mean(|h| h.load), mean(|h| h.wind), mean(|h| h.solar));
    // Over the hours where load and every renewable kind the day has are known
    let covered: Vec<(f64, f64)> = hours
        .iter()
        .filter_map(|h| Some((h.load?, h.load? - h.residual?)))
        .collect();
    let renewable_share = match (
        avg(covered.iter().map(|c| c.0)),
        avg(covered.iter().map(|c| c.1)),
    ) {
        (Some(l), Some(r)) if l > 0.0 => round(Some(r / l * 100.0), 10.0),
        _ => None,
    };
    let pairs: Vec<(f64, f64)> = hours
        .iter()
        .filter_map(|h| Some((h.residual?, h.price?)))
        .collect();
    Day {
        day,
        complete: !hours.is_empty() && hours.iter().all(|h| h.load.is_some()),
        load,
        wind,
        solar,
        residual: mean(|h| h.residual),
        residual_min,
        residual_max,
        renewable_share,
        price_correlation: round(correlation(&pairs), 100.0),
        hours,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(kind: &str, iv: i64, values: &[f64]) -> Vec<(String, i64, i64, f64)> {
        values
            .iter()
            .enumerate()
            .map(|(i, v)| (kind.to_string(), i as i64 * iv, iv, *v))
            .collect()
    }

    #[test]
    fn residual_from_quarters_and_hours() {
        let q = HOUR_MS / 4;
        let mut r = rows(
            LOAD,
            q,
            &[100.0, 110.0, 120.0, 130.0, 200.0, 200.0, 200.0, 200.0],
        );
        r.extend(rows(WIND_ONSHORE, HOUR_MS, &[40.0, 50.0]));
        r.extend(rows(WIND_OFFSHORE, HOUR_MS, &[10.0]));
        r.extend(rows(SOLAR, HOUR_MS, &[0.0, 30.0]));
        // A coarser copy of the load is ignored
        r.extend(rows(LOAD, HOUR_MS, &[999.0, 999.0]));
        let h = hours(&r, 0, 2 * HOUR_MS);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].load, Some(115.0));
        assert_eq!(h[0].wind, Some(50.0));
        assert_eq!(h[0].residual, Some(65.0));
        // Offshore wind is missing for the second hour, so wind and the residual are unknown
        assert_eq!(h[1].wind, None);
        assert_eq!(h[1].residual, None);
        assert_eq!(h[1].solar, Some(30.0));
    }

    #[test]
    fn zone_without_solar_counts_it_as_zero() {
        let mut r = rows(LOAD, HOUR_MS, &[100.0, 100.0]);
        r.extend(rows(WIND_ONSHORE, HOUR_MS, &[30.0, 60.0]));
        let h = hours(&r, 0, 2 * HOUR_MS);
        assert_eq!(h[1].solar, None);
        assert_eq!(h[1].residual, Some(40.0));
        // Only load: no residual load at all
        let h = hours(&rows(LOAD, HOUR_MS, &[100.0]), 0, HOUR_MS);
        assert_eq!(h[0].residual, None);
    }

    #[test]
    fn day_summary_and_correlation() {
        let load: Vec<f64> = (0..8).map(|i| 1000.0 + 100.0 * i as f64).collect();
        let mut r = rows(LOAD, HOUR_MS, &load);
        r.extend(rows(WIND_ONSHORE, HOUR_MS, &[500.0; 8]));
        let prices: Vec<(i64, f64)> = (0..32)
            .map(|i| (i * HOUR_MS / 4, 10.0 + (i / 4) as f64 * 5.0))
            .collect();
        let d = day("2026-12-04".into(), hours(&r, 0, 8 * HOUR_MS), &prices);
        assert!(d.complete);
        assert_eq!(d.hours[2].price, Some(20.0));
        assert_eq!(
            d.residual_min,
            Some(Peak {
                start: 0,
                value: 500.0
            })
        );
        assert_eq!(d.residual_max.unwrap().start, 7 * HOUR_MS);
        assert_eq!(d.price_correlation, Some(1.0));
        assert_eq!(d.wind, Some(500.0));
        // 500 of 1350 MW on average
        assert_eq!(d.renewable_share, Some(37.0));
        assert!(d.has_data());
        assert!(!day("x".into(), vec![], &[]).has_data());
    }
}
