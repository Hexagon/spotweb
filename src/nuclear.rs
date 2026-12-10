//! Nuclear power available in a country right now: installed capacity (A68) less what the
//! current unavailability notices (A77/A80) take out, with the units that are out.

use std::collections::HashMap;

use serde::Serialize;

use crate::db::queries::OutageRow;

/// `psr_type` of nuclear units in stored outages (see `entsoe::psr_type_description`)
const NUCLEAR: &str = "Nuclear";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Unit {
    pub name: String,
    pub planned: bool,
    /// MW out of service now
    pub unavailable: f64,
    pub nominal: Option<f64>,
    pub end: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    /// Installed nuclear capacity (MW), when the zones report it
    pub installed: Option<f64>,
    /// MW out of service now, from the outages
    pub unavailable: f64,
    /// `installed - unavailable`, never below zero
    pub available: Option<f64>,
    /// Share of the installed capacity that is available, 0–100
    pub available_pct: Option<f64>,
    /// Latest measured nuclear generation (MW)
    pub production: Option<f64>,
    /// Units out of service, largest first
    pub units: Vec<Unit>,
}

/// MW a notice takes out: the nominal power less what stays available during the outage
fn unavailable(o: &OutageRow) -> f64 {
    match o.psr_nominal_power {
        Some(n) => (n - o.available.unwrap_or(0.0)).max(0.0),
        None => 0.0,
    }
}

/// `current` are the outages going on now. The same plant can be reported both as a
/// production unit (A77) and as its generation units (A80), and a unit can have several
/// notices at once (maintenance with an unplanned extension), so the notices are counted per
/// document type with the largest notice per unit, and the document type that takes out the
/// most is used. `None` when the country has neither nuclear capacity nor nuclear outages.
pub fn summarize(
    installed: Option<f64>,
    current: &[OutageRow],
    production: Option<f64>,
) -> Option<Summary> {
    let mut by_doc: HashMap<&str, HashMap<String, Unit>> = HashMap::new();
    for o in current
        .iter()
        .filter(|o| o.psr_type.as_deref() == Some(NUCLEAR))
    {
        let name = o
            .psr_name
            .clone()
            .or_else(|| o.resource_name.clone())
            .unwrap_or_default();
        let unit = Unit {
            name: name.clone(),
            planned: o.business_type.as_deref() == Some("Planned maintenance"),
            unavailable: unavailable(o),
            nominal: o.psr_nominal_power,
            end: o.end_date,
            reason: o.reason_text.clone(),
        };
        let units = by_doc
            .entry(o.document_type.as_deref().unwrap_or(""))
            .or_default();
        match units.get(&name) {
            Some(u) if u.unavailable >= unit.unavailable => {}
            _ => {
                units.insert(name, unit);
            }
        }
    }
    let total = |u: &HashMap<String, Unit>| u.values().map(|u| u.unavailable).sum::<f64>();
    let mut docs: Vec<_> = by_doc.into_iter().collect();
    // Largest total first; ties by document type for a stable choice
    docs.sort_by(|a, b| total(&b.1).total_cmp(&total(&a.1)).then(a.0.cmp(b.0)));
    let mut units: Vec<Unit> = docs
        .into_iter()
        .next()
        .map(|(_, u)| u.into_values().filter(|u| u.unavailable > 0.0).collect())
        .unwrap_or_default();
    units.sort_by(|a, b| {
        b.unavailable
            .total_cmp(&a.unavailable)
            .then(a.name.cmp(&b.name))
    });
    let installed = installed.filter(|v| *v > 0.0);
    if installed.is_none() && units.is_empty() {
        return None;
    }
    let out: f64 = units.iter().map(|u| u.unavailable).sum();
    let available = installed.map(|i| (i - out).max(0.0));
    Some(Summary {
        installed,
        unavailable: out,
        available,
        available_pct: installed
            .zip(available)
            .map(|(i, a)| (a / i * 100.0).round()),
        production: production.filter(|v| *v > 0.0),
        units,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outage(
        doc: &str,
        name: &str,
        planned: bool,
        nominal: f64,
        available: Option<f64>,
    ) -> OutageRow {
        OutageRow {
            start_date: Some(0),
            end_date: Some(1),
            resource_name: Some(format!("{name} resource")),
            business_type: Some(
                if planned {
                    "Planned maintenance"
                } else {
                    "Unplanned outage"
                }
                .into(),
            ),
            document_type: Some(doc.into()),
            location: None,
            country: Some("sv".into()),
            psr_name: Some(name.into()),
            psr_nominal_power: Some(nominal),
            psr_nominal_power_unit: Some("MAW".into()),
            psr_type: Some("Nuclear".into()),
            reason_code: None,
            reason_text: None,
            available,
        }
    }

    #[test]
    fn none_without_nuclear() {
        let mut hydro = outage("A80", "Harsprånget", true, 400.0, None);
        hydro.psr_type = Some("Hydro Water Reservoir".into());
        assert_eq!(summarize(None, &[hydro.clone()], None), None);
        assert_eq!(summarize(Some(0.0), &[hydro], Some(0.0)), None);
    }

    #[test]
    fn available_is_installed_less_outages() {
        let rows = [
            outage("A80", "Forsmark 3", true, 1170.0, None),
            // Running at reduced power: only the missing part counts
            outage("A80", "Ringhals 4", false, 1130.0, Some(800.0)),
        ];
        let s = summarize(Some(7000.0), &rows, Some(5400.0)).unwrap();
        assert_eq!(s.unavailable, 1500.0);
        assert_eq!(s.available, Some(5500.0));
        assert_eq!(s.available_pct, Some(79.0));
        assert_eq!(s.production, Some(5400.0));
        assert_eq!(
            s.units.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
            ["Forsmark 3", "Ringhals 4"]
        );
        assert!(s.units[0].planned && !s.units[1].planned);
    }

    #[test]
    fn same_unit_counted_once() {
        let rows = [
            // Two notices for one unit (maintenance, then an unplanned extension)
            outage("A80", "Oskarshamn 3", true, 1400.0, None),
            outage("A80", "Oskarshamn 3", false, 1400.0, Some(700.0)),
            // The same plant as a production unit: not added on top
            outage("A77", "Oskarshamn 3", true, 1400.0, None),
        ];
        let s = summarize(Some(7000.0), &rows, None).unwrap();
        assert_eq!(s.unavailable, 1400.0);
        assert_eq!(s.units.len(), 1);
        assert!(s.units[0].planned);
    }

    #[test]
    fn outages_without_installed_capacity() {
        let s = summarize(
            None,
            &[outage("A77", "Olkiluoto 3", false, 1600.0, None)],
            None,
        )
        .unwrap();
        assert_eq!(s.installed, None);
        assert_eq!(s.available, None);
        assert_eq!(s.unavailable, 1600.0);
    }

    #[test]
    fn never_below_zero() {
        let s = summarize(
            Some(1000.0),
            &[outage("A80", "X", true, 1600.0, None)],
            None,
        )
        .unwrap();
        assert_eq!(s.available, Some(0.0));
        assert_eq!(s.available_pct, Some(0.0));
    }
}
