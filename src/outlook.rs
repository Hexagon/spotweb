//! A day ahead for a zone: the generation capacity that is available per production type
//! (installed capacity, A68, less the unavailability notices, A77/A80) and the scheduled
//! exchange with every neighbour (A09). Built from what the jobs already store.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::db::queries::OutageDetail;
use crate::flows::{BorderSeries, DirectionSeries};

/// Capacity taken out of service over a day (MW)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Unavailable {
    /// Average over the day
    pub avg: f64,
    /// Highest at any time of the day
    pub max: f64,
    /// Notices that apply during the day
    pub notices: usize,
    /// Notices left out because they do not give the unit's nominal power
    pub unknown: usize,
}

/// MW a notice takes out at `t`. Without a reported availability the unit is out completely,
/// as on the nuclear card (see [`crate::nuclear`]).
fn out_at(o: &OutageDetail, nominal: f64, t: i64) -> f64 {
    if o.start.is_none_or(|s| s > t) || o.end.is_none_or(|e| e <= t) {
        return 0.0;
    }
    let available = o
        .availability
        .iter()
        .find(|a| a.0 <= t && t < a.1)
        .map_or(0.0, |a| a.2);
    (nominal - available).max(0.0)
}

/// Capacity out of service in `[from, to)` according to `notices` (of one zone and production
/// type). The same plant can be reported both as a production unit (A77) and as its generation
/// units (A80), and a unit can have several notices at once, so at any time the largest notice
/// per unit counts, and the document type that takes out the most.
pub fn unavailable(notices: &[&OutageDetail], from: i64, to: i64) -> Unavailable {
    let during: Vec<&OutageDetail> = notices
        .iter()
        .copied()
        .filter(|o| o.start.is_some_and(|s| s < to) && o.end.is_some_and(|e| e > from))
        .collect();
    let known: Vec<(&OutageDetail, f64)> = during
        .iter()
        .filter_map(|o| Some((*o, o.nominal_mw?)))
        .collect();
    let mut res = Unavailable {
        notices: during.len(),
        unknown: during.len() - known.len(),
        ..Default::default()
    };
    if to <= from {
        return res;
    }
    // Nothing changes between two edges, so one sample per segment is exact
    let mut edges: Vec<i64> = known
        .iter()
        .flat_map(|(o, _)| {
            o.start
                .into_iter()
                .chain(o.end)
                .chain(o.availability.iter().flat_map(|a| [a.0, a.1]))
        })
        .filter(|t| *t > from && *t < to)
        .chain([from, to])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let mut sum = 0.0;
    for w in edges.windows(2) {
        let mut units: HashMap<(&str, &str), f64> = HashMap::new();
        for (o, nominal) in &known {
            let unit = o
                .psr_name
                .as_deref()
                .or(o.resource_name.as_deref())
                .unwrap_or(&o.id);
            let doc = o.document_type.as_deref().unwrap_or("");
            let v = units.entry((doc, unit)).or_default();
            *v = v.max(out_at(o, *nominal, w[0]));
        }
        let mut docs: HashMap<&str, f64> = HashMap::new();
        for ((doc, _), v) in units {
            *docs.entry(doc).or_default() += v;
        }
        let out = docs.into_values().fold(0.0, f64::max);
        sum += out * (w[1] - w[0]) as f64;
        res.max = res.max.max(out);
    }
    res.avg = sum / (to - from) as f64;
    res
}

/// One production type over the day (MW), compared with the day before
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Capacity {
    pub installed_mw: Option<f64>,
    /// Out of service, average of the day
    pub unavailable_mw: f64,
    /// Installed less unavailable, average of the day; `None` without installed capacity
    pub available_mw: Option<f64>,
    /// The lowest at any time of the day
    pub available_mw_min: Option<f64>,
    /// `available_mw` as a share of the installed capacity
    pub available_pct: Option<f64>,
    /// `available_mw` less the average of the day before
    pub change_mw: Option<f64>,
    pub notices: usize,
    pub notices_without_power: usize,
}

/// Available capacity per production group. `installed` and the notices of `day` and `prev`
/// use the same group names; a group appears when it has installed capacity or notices.
pub fn capacity(
    installed: &[(String, f64)],
    notices: &BTreeMap<String, Vec<&OutageDetail>>,
    day: (i64, i64),
    prev: (i64, i64),
) -> BTreeMap<String, Capacity> {
    let installed: BTreeMap<&str, f64> = installed
        .iter()
        .filter(|(_, v)| *v > 0.0)
        .map(|(g, v)| (g.as_str(), *v))
        .collect();
    let groups = installed
        .keys()
        .copied()
        .chain(notices.keys().map(String::as_str));
    let mut out = BTreeMap::new();
    for g in groups {
        if out.contains_key(g) {
            continue;
        }
        let rows = notices.get(g).map_or(&[][..], Vec::as_slice);
        let now = unavailable(rows, day.0, day.1);
        let cap = installed.get(g).copied();
        if cap.is_none() && now.notices == 0 {
            continue;
        }
        let left = |out: f64| cap.map(|c| (c - out).max(0.0));
        let available = left(now.avg);
        let before = left(unavailable(rows, prev.0, prev.1).avg);
        out.insert(
            g.to_string(),
            Capacity {
                installed_mw: cap,
                unavailable_mw: now.avg.round(),
                available_mw: available.map(f64::round),
                available_mw_min: left(now.max).map(f64::round),
                available_pct: available
                    .zip(cap)
                    .map(|(a, c)| (a / c * 1000.0).round() / 10.0),
                change_mw: available.zip(before).map(|(a, b)| (a - b).round()),
                notices: now.notices,
                notices_without_power: now.unknown,
            },
        );
    }
    out
}

/// An hour and its value
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct At {
    pub start: i64,
    pub value: f64,
}

/// Scheduled net export over some hours (MW, positive is export)
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exchange {
    /// Average of the hours with data
    pub net_export_mw: f64,
    /// Energy over those hours
    pub net_export_mwh: f64,
    pub hours: usize,
    /// Every hour of the day has data
    pub complete: bool,
    /// The hours with the highest and lowest net export
    pub max: At,
    pub min: At,
    pub export_hours: usize,
    pub import_hours: usize,
    /// `net_export_mw` less the day before, when both days are complete
    pub change_mw: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Neighbour {
    #[serde(flatten)]
    pub exchange: Exchange,
    /// ENTSO-e has a schedule for both directions; otherwise the missing one counts as 0
    pub both_directions: bool,
    /// Average day-ahead transfer capacity, for borders that publish one
    pub export_capacity_mw: Option<f64>,
    pub import_capacity_mw: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Planned {
    /// Sum over the neighbours, for the hours when all of `by_neighbour` have data
    pub net: Option<Exchange>,
    pub by_neighbour: BTreeMap<String, Neighbour>,
    /// Neighbours without any schedule for the day; `net` leaves them out
    pub missing: Vec<String>,
}

type Hours = Vec<(i64, Option<f64>)>;

fn exchange(day: &Hours, prev: &Hours) -> Option<Exchange> {
    let known = |h: &Hours| -> Vec<At> {
        h.iter()
            .filter_map(|&(start, v)| Some(At { start, value: v? }))
            .collect()
    };
    let mean = |v: &[At]| v.iter().map(|a| a.value).sum::<f64>() / v.len() as f64;
    let values = known(day);
    let first = *values.first()?;
    let complete = values.len() == day.len();
    let before = known(prev);
    let avg = mean(&values);
    // The first of equal hours
    let pick = |better: fn(f64, f64) -> bool| {
        values[1..]
            .iter()
            .fold(first, |b, a| if better(a.value, b.value) { *a } else { b })
    };
    Some(Exchange {
        net_export_mw: avg.round(),
        net_export_mwh: values.iter().map(|a| a.value).sum::<f64>().round(),
        hours: values.len(),
        complete,
        max: pick(|a, b| a > b),
        min: pick(|a, b| a < b),
        export_hours: values.iter().filter(|a| a.value > 0.0).count(),
        import_hours: values.iter().filter(|a| a.value < 0.0).count(),
        change_mw: (complete && !before.is_empty() && before.len() == prev.len())
            .then(|| (avg - mean(&before)).round()),
    })
}

/// Hourly plan for the day and the day before
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Net scheduled exchange per border
    pub net: BorderSeries,
    /// Scheduled exchange per direction
    pub schedule: DirectionSeries,
    /// Transfer capacity per direction
    pub capacity: DirectionSeries,
}

/// Scheduled exchange of `zone` with its `neighbours` in `day`. `None` without any schedule.
pub fn planned(
    plan: &Plan,
    zone: &str,
    neighbours: &[&str],
    day: (i64, i64),
    prev: (i64, i64),
) -> Option<Planned> {
    let hours = |times: &[i64], values: &[Option<f64>], sign: f64, r: (i64, i64)| -> Hours {
        times
            .iter()
            .zip(values)
            .filter(|(t, _)| **t >= r.0 && **t < r.1)
            .map(|(t, v)| (*t, v.map(|v| if v == 0.0 { 0.0 } else { v * sign })))
            .collect()
    };
    let direction = |s: &DirectionSeries, from: &str, to: &str| -> Option<f64> {
        let d = s.directions.iter().find(|d| d.from == from && d.to == to)?;
        let v: Vec<f64> = hours(&s.times, &d.values, 1.0, day)
            .into_iter()
            .filter_map(|h| h.1)
            .collect();
        (!v.is_empty()).then(|| (v.iter().sum::<f64>() / v.len() as f64).round())
    };
    let mut by_neighbour = BTreeMap::new();
    let mut missing = vec![];
    let mut parts: Vec<(Hours, Hours)> = vec![];
    for &n in neighbours {
        let found = plan.net.borders.iter().find_map(|b| {
            let sign = if b.a == zone && b.b == n {
                1.0
            } else if b.a == n && b.b == zone {
                -1.0
            } else {
                return None;
            };
            let part = |r| hours(&plan.net.times, &b.values, sign, r);
            let (d, p) = (part(day), part(prev));
            Some((exchange(&d, &p)?, d, p))
        });
        let Some((exchange, d, p)) = found else {
            missing.push(n.to_string());
            continue;
        };
        by_neighbour.insert(
            n.to_string(),
            Neighbour {
                exchange,
                both_directions: direction(&plan.schedule, zone, n).is_some()
                    && direction(&plan.schedule, n, zone).is_some(),
                export_capacity_mw: direction(&plan.capacity, zone, n),
                import_capacity_mw: direction(&plan.capacity, n, zone),
            },
        );
        parts.push((d, p));
    }
    // An hour counts only when every neighbour has it, so a gap does not look like a change
    let total = |pick: fn(&(Hours, Hours)) -> &Hours| -> Hours {
        let first = pick(parts.first().expect("a neighbour"));
        first
            .iter()
            .enumerate()
            .map(|(i, &(t, _))| (t, parts.iter().map(|p| pick(p)[i].1).sum()))
            .collect()
    };
    (!by_neighbour.is_empty()).then(|| Planned {
        net: exchange(&total(|p| &p.0), &total(|p| &p.1)),
        by_neighbour,
        missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::{border_series, direction_series, FlowRow};

    const H: i64 = 3_600_000;
    const D: i64 = 24 * H;

    fn notice(doc: &str, unit: &str, hours: (i64, i64), nominal: f64, left: f64) -> OutageDetail {
        let (s, e) = (D + hours.0 * H, D + hours.1 * H);
        OutageDetail {
            id: format!("{doc}-{unit}-{}", hours.0),
            ts: 0,
            revision: None,
            published: None,
            area: Some("SE3".into()),
            country: Some("sv".into()),
            business_type: None,
            document_type: Some(doc.into()),
            start: Some(s),
            end: Some(e),
            resource_name: None,
            location: None,
            psr_name: Some(unit.into()),
            psr_type: Some("Nuclear".into()),
            nominal_mw: Some(nominal),
            reason_code: None,
            reason_text: None,
            availability: vec![(s, e, left)],
        }
    }

    #[test]
    fn unavailable_is_weighted_by_time() {
        // Out for half the day, and 200 of 1000 MW for all of it and the days around
        let a = notice("A80", "F1", (12, 48), 1000.0, 0.0);
        let b = notice("A80", "F2", (-24, 48), 1000.0, 800.0);
        let u = unavailable(&[&a, &b], D, 2 * D);
        assert_eq!((u.avg, u.max, u.notices), (700.0, 1200.0, 2));
        // Outside the day
        assert_eq!(unavailable(&[&a], 0, D), Unavailable::default());
    }

    #[test]
    fn overlapping_notices_count_once() {
        let planned = notice("A80", "O3", (0, 24), 1400.0, 700.0);
        let forced = notice("A80", "O3", (0, 24), 1400.0, 0.0);
        let plant = notice("A77", "OKG", (0, 24), 1400.0, 0.0);
        let u = unavailable(&[&planned, &forced, &plant], D, 2 * D);
        assert_eq!((u.avg, u.max), (1400.0, 1400.0));
        let mut unknown = notice("A80", "X", (0, 24), 0.0, 0.0);
        unknown.nominal_mw = None;
        let u = unavailable(&[&unknown], D, 2 * D);
        assert_eq!((u.avg, u.notices, u.unknown), (0.0, 1, 1));
    }

    #[test]
    fn capacity_compares_with_the_day_before() {
        let a = notice("A80", "F1", (0, 24), 1000.0, 0.0);
        let gas = notice("A80", "G1", (0, 24), 300.0, 100.0);
        let old = notice("A80", "C1", (-24, 0), 300.0, 100.0);
        let notices = BTreeMap::from([
            ("nuclear".to_string(), vec![&a]),
            ("gas".to_string(), vec![&gas]),
            ("coal".to_string(), vec![&old]),
        ]);
        let installed = [("nuclear".to_string(), 7000.0), ("wind".into(), 5000.0)];
        let c = capacity(&installed, &notices, (D, 2 * D), (0, D));
        let n = &c["nuclear"];
        assert_eq!(n.available_mw, Some(6000.0));
        assert_eq!(n.available_mw_min, Some(6000.0));
        assert_eq!(n.available_pct, Some(85.7));
        assert_eq!(n.change_mw, Some(-1000.0));
        assert_eq!(c["wind"].available_mw, Some(5000.0));
        assert_eq!(c["wind"].change_mw, Some(0.0));
        // Notices without installed capacity give no availability
        assert_eq!(c["gas"].unavailable_mw, 200.0);
        assert_eq!(c["gas"].available_mw, None);
        // Neither installed capacity nor notices that day
        assert!(!c.contains_key("coal"));
    }

    fn plan(rows: &[FlowRow]) -> Plan {
        Plan {
            net: border_series(rows, 0, 2 * D),
            schedule: direction_series(rows, 0, 2 * D),
            capacity: DirectionSeries::default(),
        }
    }

    fn row(from: &str, to: &str, hour: i64, v: f64) -> FlowRow {
        (from.into(), to.into(), hour * H, H, v)
    }

    #[test]
    fn planned_exchange_per_neighbour() {
        let mut rows = vec![];
        for h in 0..48 {
            // 500 MW to FI the first day, 800 the second with a peak at 10; import from NO1
            let v = if h < 24 { 500.0 } else { 800.0 };
            rows.push(row("SE3", "FI", h, if h == 34 { 1040.0 } else { v }));
            rows.push(row("FI", "SE3", h, 0.0));
            rows.push(row("NO1", "SE3", h, 300.0));
        }
        let p = planned(
            &plan(&rows),
            "SE3",
            &["FI", "NO1", "DK1"],
            (D, 2 * D),
            (0, D),
        )
        .unwrap();
        let fi = &p.by_neighbour["FI"];
        assert!(fi.both_directions && fi.exchange.complete);
        assert_eq!(fi.exchange.net_export_mw, 810.0);
        assert_eq!(fi.exchange.net_export_mwh, 19_440.0);
        assert_eq!(fi.exchange.change_mw, Some(310.0));
        assert_eq!(
            fi.exchange.max,
            At {
                start: 34 * H,
                value: 1040.0
            }
        );
        let no = &p.by_neighbour["NO1"];
        assert!(!no.both_directions);
        assert_eq!(no.exchange.net_export_mw, -300.0);
        assert_eq!(
            (no.exchange.export_hours, no.exchange.import_hours),
            (0, 24)
        );
        let net = p.net.unwrap();
        assert_eq!((net.net_export_mw, net.change_mw), (510.0, Some(310.0)));
        assert_eq!(p.missing, ["DK1"]);
        // The other side sees the opposite sign
        let p = planned(&plan(&rows), "FI", &["SE3"], (D, 2 * D), (0, D)).unwrap();
        assert_eq!(p.by_neighbour["SE3"].exchange.net_export_mw, -810.0);
        assert_eq!(
            planned(&plan(&rows), "NO2", &["DK1"], (D, 2 * D), (0, D)),
            None
        );
    }

    #[test]
    fn gaps_are_not_changes() {
        let mut rows = vec![];
        for h in 0..48 {
            rows.push(row("SE3", "FI", h, 100.0));
            if h < 30 {
                rows.push(row("SE3", "NO1", h, 100.0));
            }
        }
        let p = planned(&plan(&rows), "SE3", &["FI", "NO1"], (D, 2 * D), (0, D)).unwrap();
        let no = &p.by_neighbour["NO1"].exchange;
        assert_eq!((no.hours, no.complete, no.change_mw), (6, false, None));
        let net = p.net.unwrap();
        assert_eq!((net.net_export_mw, net.hours), (200.0, 6));
        assert_eq!((net.complete, net.change_mw), (false, None));
    }
}
