//! Unavailability of transmission infrastructure between bidding zones (ENTSO-e A78): lines,
//! cables, transformers and substations that are out of service, planned or not.
//!
//! A notice states the capacity that is *available* in one direction of a border while the
//! work goes on. It does not state what is lost or what the capacity normally is, so a notice
//! alone does not show a reduction: 1 444 MW all the time may be the full capacity. Two things
//! help to read it. [`highest`] is the most any notice of the direction has stated, and
//! [`day`] compares the notices with what the market has scheduled over the border: a notice
//! that states less than the scheduled exchange does not bind as it is written.
//!
//! Some notices state a placeholder such as 9 999 699 MW. Values that are not [`plausible`]
//! are left out where the notices are read.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::timeutil::HOUR_MS;

pub const SOURCE: &str = "ENTSO-e, unavailability of transmission infrastructure (A78)";

/// No direction of a border carries anywhere near this much (MW)
pub const MAX_PLAUSIBLE_MW: f64 = 100_000.0;

/// Whether a stated capacity can be a capacity: not negative, and not a placeholder
pub fn plausible(mw: f64) -> bool {
    (0.0..=MAX_PLAUSIBLE_MW).contains(&mw)
}

/// A stretch of time with the same available capacity: `(start, end, MW)`, times in ms
pub type Block = (i64, i64, f64);

/// One notice (a TimeSeries of an A78 document) for one direction of a border
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Notice {
    /// Document id; the same work can be split into a document per day
    pub mrid: String,
    /// Index of the TimeSeries in the document
    pub ts: i64,
    pub revision: Option<i64>,
    /// `false` for a cancelled (A09) or withdrawn (A13) document
    pub active: bool,
    /// ENTSO-e business type: `A53` planned maintenance, `A54` unplanned outage
    pub business_type: Option<String>,
    pub published: Option<i64>,
    pub start: i64,
    pub end: i64,
    /// Name of the line, cable or station. It can be a line inside a country that limits the
    /// border, and is often missing.
    pub asset: Option<String>,
    /// ENTSO-e asset type: `B21` AC link, `B22` DC link, `B23` substation, `B24` transformer
    pub asset_type: Option<String>,
    pub location: Option<String>,
    pub reason_code: Option<String>,
    pub reason_text: Option<String>,
    /// Zones of the document (EIC), when it states them: `(from, to)`
    pub domains: Option<(String, String)>,
    /// Available capacity over time, in order and without overlap
    pub availability: Vec<Block>,
}

/// `planned`, `unplanned` or the code as it is
pub fn kind(business_type: &str) -> &str {
    match business_type {
        "A53" => "planned",
        "A54" => "unplanned",
        other => other,
    }
}

pub fn asset_type_description(code: &str) -> &str {
    match code {
        "B21" => "AC line",
        "B22" => "DC link",
        "B23" => "Substation",
        "B24" => "Transformer",
        other => other,
    }
}

/// Lowest and highest available capacity (MW) in a range, and the hours it is stated for
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stated {
    pub min: f64,
    pub max: f64,
    pub hours: f64,
}

fn hours(ms: i64) -> f64 {
    (ms as f64 / HOUR_MS as f64 * 10.0).round() / 10.0
}

fn stated(blocks: impl Iterator<Item = Block>) -> Option<Stated> {
    let mut out: Option<(f64, f64, i64)> = None;
    for (s, e, v) in blocks {
        out = Some(match out {
            Some((min, max, ms)) => (min.min(v), max.max(v), ms + (e - s)),
            None => (v, v, e - s),
        });
    }
    out.map(|(min, max, ms)| Stated {
        min,
        max,
        hours: hours(ms),
    })
}

impl Notice {
    /// The part of the availability that lies in `[from, to)`
    fn blocks(&self, from: i64, to: i64) -> impl Iterator<Item = Block> + '_ {
        self.availability.iter().filter_map(move |&(s, e, v)| {
            let (s, e) = (s.max(from), e.min(to));
            (s < e).then_some((s, e, v))
        })
    }

    /// What the notice states in `[from, to)`, `None` when it says nothing about it
    pub fn stated(&self, from: i64, to: i64) -> Option<Stated> {
        stated(self.blocks(from, to))
    }

    /// What the notice states over all its time
    pub fn stated_overall(&self) -> Option<Stated> {
        stated(self.availability.iter().copied())
    }

    pub fn overlaps(&self, from: i64, to: i64) -> bool {
        self.start < to && self.end > from
    }
}

/// The lowest capacity any of the notices states at each time in `[from, to)`. Times that no
/// notice covers are left out.
pub fn lowest(notices: &[&Notice], from: i64, to: i64) -> Vec<Block> {
    let blocks: Vec<Block> = notices.iter().flat_map(|n| n.blocks(from, to)).collect();
    let mut edges: Vec<i64> = blocks.iter().flat_map(|b| [b.0, b.1]).collect();
    edges.sort_unstable();
    edges.dedup();
    let mut out: Vec<Block> = vec![];
    for w in edges.windows(2) {
        let low = blocks
            .iter()
            .filter(|b| b.0 <= w[0] && b.1 >= w[1])
            .map(|b| b.2)
            .reduce(f64::min);
        let Some(v) = low else { continue };
        match out.last_mut() {
            Some(last) if last.1 == w[0] && last.2 == v => last.1 = w[1],
            _ => out.push((w[0], w[1], v)),
        }
    }
    out
}

/// The most any of the notices states at any time: a hint of what the direction can carry,
/// not an official capacity
pub fn highest<'a>(notices: impl IntoIterator<Item = &'a Notice>) -> Option<f64> {
    notices
        .into_iter()
        .flat_map(|n| n.availability.iter().map(|b| b.2))
        .reduce(f64::max)
}

/// The scheduled exchange in the hours the notices cover
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Scheduled {
    /// Hours with both a notice and a schedule
    pub hours: usize,
    /// Highest scheduled exchange in those hours (MW)
    pub max_mw: f64,
    /// Hours where more is scheduled than the notices say is available
    pub hours_above_available: usize,
}

/// What the notices of one direction say about a day
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Day {
    /// Lowest and highest of [`lowest`] in the day, and the hours a notice covers
    pub available_mw: Stated,
    /// Hours at the lowest value
    pub hours_at_min: f64,
    /// `None` when nothing is scheduled yet in the hours the notices cover
    pub scheduled: Option<Scheduled>,
}

/// Summary of the notices of one direction in `[from, to)`. `schedule` is the scheduled exchange
/// of the same direction, `(start of the hour, MW)`. `None` when no notice covers the day.
pub fn day(notices: &[&Notice], from: i64, to: i64, schedule: &[(i64, f64)]) -> Option<Day> {
    let low = lowest(notices, from, to);
    let available_mw = stated(low.iter().copied())?;
    let at_min: i64 = low
        .iter()
        .filter(|b| b.2 == available_mw.min)
        .map(|b| b.1 - b.0)
        .sum();
    let mut scheduled: Option<Scheduled> = None;
    for &(h, mw) in schedule {
        let available = low
            .iter()
            .filter(|b| b.0 < h + HOUR_MS && b.1 > h)
            .map(|b| b.2)
            .reduce(f64::min);
        let Some(available) = available else { continue };
        let s = scheduled.get_or_insert(Scheduled {
            hours: 0,
            max_mw: mw,
            hours_above_available: 0,
        });
        s.hours += 1;
        s.max_mw = s.max_mw.max(mw);
        // Schedules are whole MW per hour, notices sometimes a fraction below
        if mw > available + 1.0 {
            s.hours_above_available += 1;
        }
    }
    Some(Day {
        available_mw,
        hours_at_min: hours(at_min),
        scheduled,
    })
}

/// Notices about the same asset, which ENTSO-e often gets as a document per day
#[derive(Debug, Clone, PartialEq)]
pub struct Work<'a> {
    pub first: &'a Notice,
    pub start: i64,
    pub end: i64,
    pub notices: usize,
    /// Lowest and highest stated in the range the works were asked for
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// When the lowest value first applies in that range
    pub lowest_from: Option<i64>,
}

/// Group notices by asset and kind, earliest first, with what they state in `[from, to)`. A
/// notice without an asset name is a work of its own.
pub fn works<'a>(notices: &[&'a Notice], from: i64, to: i64) -> Vec<Work<'a>> {
    let mut named: BTreeMap<(&str, Option<&str>, Option<&str>), Work<'a>> = BTreeMap::new();
    let mut out = vec![];
    for &n in notices {
        let s = n.stated(from, to);
        let work = Work {
            first: n,
            start: n.start,
            end: n.end,
            notices: 1,
            min: s.map(|s| s.min),
            max: s.map(|s| s.max),
            lowest_from: s.and_then(|s| n.blocks(from, to).find(|b| b.2 == s.min).map(|b| b.0)),
        };
        let Some(asset) = n.asset.as_deref() else {
            out.push(work);
            continue;
        };
        let key = (asset, n.asset_type.as_deref(), n.business_type.as_deref());
        match named.get_mut(&key) {
            Some(w) => {
                if n.start < w.start {
                    w.first = n;
                }
                w.start = w.start.min(n.start);
                w.end = w.end.max(n.end);
                w.notices += 1;
                // The earliest time the lowest value of them all applies
                w.lowest_from = match (w.min, work.min) {
                    (Some(a), Some(b)) if b < a => work.lowest_from,
                    (Some(a), Some(b)) if b == a => w.lowest_from.min(work.lowest_from),
                    (None, _) => work.lowest_from,
                    _ => w.lowest_from,
                };
                w.min = [w.min, work.min].into_iter().flatten().reduce(f64::min);
                w.max = [w.max, work.max].into_iter().flatten().reduce(f64::max);
            }
            None => {
                named.insert(key, work);
            }
        }
    }
    out.extend(named.into_values());
    out.sort_by(|a, b| (a.start, a.end, &a.first.mrid).cmp(&(b.start, b.end, &b.first.mrid)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = HOUR_MS;

    fn notice(mrid: &str, asset: Option<&str>, availability: &[Block]) -> Notice {
        Notice {
            mrid: mrid.into(),
            active: true,
            business_type: Some("A53".into()),
            start: availability.first().map_or(0, |b| b.0),
            end: availability.last().map_or(0, |b| b.1),
            asset: asset.map(str::to_string),
            asset_type: Some("B21".into()),
            availability: availability.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn stated_in_a_range() {
        let n = notice(
            "a",
            None,
            &[
                (6 * H, 7 * H, 1444.0),
                (7 * H, 14 * H, 0.0),
                (14 * H, 16 * H, 1444.0),
            ],
        );
        assert_eq!(
            n.stated(0, 24 * H),
            Some(Stated {
                min: 0.0,
                max: 1444.0,
                hours: 10.0
            })
        );
        // Only the part inside the range counts
        assert_eq!(
            n.stated(15 * H, 48 * H),
            Some(Stated {
                min: 1444.0,
                max: 1444.0,
                hours: 1.0
            })
        );
        assert_eq!(n.stated(16 * H, 48 * H), None);
        assert!(n.overlaps(15 * H, 48 * H) && !n.overlaps(16 * H, 48 * H));
        assert_eq!(n.stated_overall().unwrap().hours, 10.0);
    }

    #[test]
    fn lowest_of_overlapping_notices() {
        let a = notice("a", None, &[(0, 10 * H, 1000.0)]);
        let b = notice("b", None, &[(4 * H, 6 * H, 300.0), (6 * H, 12 * H, 1200.0)]);
        let c = notice("c", None, &[(20 * H, 30 * H, 500.0)]);
        assert_eq!(
            lowest(&[&a, &b, &c], 0, 24 * H),
            vec![
                (0, 4 * H, 1000.0),
                (4 * H, 6 * H, 300.0),
                (6 * H, 10 * H, 1000.0),
                (10 * H, 12 * H, 1200.0),
                // Nothing is stated for 12-20, and the day ends at 24
                (20 * H, 24 * H, 500.0),
            ]
        );
        assert_eq!(highest([&a, &b, &c]), Some(1200.0));
        assert_eq!(highest(std::iter::empty::<&Notice>()), None);
        assert!(lowest(&[&c], 0, 20 * H).is_empty());
    }

    #[test]
    fn day_compared_with_the_schedule() {
        let n = notice(
            "a",
            None,
            &[
                (6 * H, 7 * H, 1444.0),
                (7 * H, 14 * H, 0.0),
                (14 * H, 16 * H, 1444.0),
            ],
        );
        // Nothing scheduled yet
        let d = day(&[&n], 0, 24 * H, &[]).unwrap();
        assert_eq!(
            d.available_mw,
            Stated {
                min: 0.0,
                max: 1444.0,
                hours: 10.0
            }
        );
        assert_eq!(d.hours_at_min, 7.0);
        assert_eq!(d.scheduled, None);
        // The market keeps to the notice: nothing while it is at 0
        let schedule: Vec<(i64, f64)> = (0..24)
            .map(|h| (h * H, if (7..14).contains(&h) { 0.0 } else { 1400.0 }))
            .collect();
        assert_eq!(
            day(&[&n], 0, 24 * H, &schedule).unwrap().scheduled,
            Some(Scheduled {
                hours: 10,
                max_mw: 1400.0,
                hours_above_available: 0
            })
        );
        // The market schedules 500 MW all day, also in the seven hours the notice says 0
        let schedule: Vec<(i64, f64)> = (0..24).map(|h| (h * H, 500.0)).collect();
        assert_eq!(
            day(&[&n], 0, 24 * H, &schedule).unwrap().scheduled,
            Some(Scheduled {
                hours: 10,
                max_mw: 500.0,
                hours_above_available: 7
            })
        );
        assert_eq!(day(&[&n], 24 * H, 48 * H, &schedule), None);
    }

    #[test]
    fn works_join_the_days_of_an_asset() {
        let d = 24 * H;
        let a1 = notice("a1", Some("Line 1"), &[(d + 6 * H, d + 16 * H, 1444.0)]);
        let a2 = notice(
            "a2",
            Some("Line 1"),
            &[(2 * d + 6 * H, 2 * d + 16 * H, 0.0)],
        );
        let b = notice("b", Some("Line 2"), &[(6 * H, 16 * H, 900.0)]);
        let x = notice("x", None, &[(3 * d, 4 * d, 2600.0)]);
        let y = notice("y", None, &[(3 * d, 5 * d, 1500.0)]);
        // An unplanned outage of the same line is another work
        let mut u = notice("u", Some("Line 1"), &[(5 * d, 6 * d, 0.0)]);
        u.business_type = Some("A54".into());
        let w = works(&[&a2, &x, &u, &a1, &y, &b], 0, 10 * d);
        let ids: Vec<(&str, usize)> = w
            .iter()
            .map(|w| (w.first.mrid.as_str(), w.notices))
            .collect();
        assert_eq!(ids, [("b", 1), ("a1", 2), ("x", 1), ("y", 1), ("u", 1)]);
        assert_eq!((w[1].start, w[1].end), (d + 6 * H, 2 * d + 16 * H));
        assert_eq!((w[1].min, w[1].max), (Some(0.0), Some(1444.0)));
        // The line is at its lowest from the second day
        assert_eq!(w[1].lowest_from, Some(2 * d + 6 * H));
        assert_eq!(w[0].lowest_from, Some(6 * H));
        // Only what is stated in the range counts, the times of the work are its own
        let w = works(&[&a1, &a2], 0, 2 * d);
        assert_eq!((w[0].min, w[0].max), (Some(1444.0), Some(1444.0)));
        assert_eq!((w[0].notices, w[0].end), (2, 2 * d + 16 * H));
        assert_eq!(w[0].lowest_from, Some(d + 6 * H));
    }

    #[test]
    fn placeholders_are_not_plausible() {
        assert!(plausible(0.0) && plausible(7300.0));
        assert!(!plausible(9_999_699.0) && !plausible(-1.0) && !plausible(f64::NAN));
    }

    #[test]
    fn codes() {
        assert_eq!(kind("A53"), "planned");
        assert_eq!(kind("A54"), "unplanned");
        assert_eq!(kind("A99"), "A99");
        assert_eq!(asset_type_description("B22"), "DC link");
        assert_eq!(asset_type_description("B99"), "B99");
    }
}
