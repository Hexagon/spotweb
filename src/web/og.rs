//! Open Graph image of the start page map (`/og/map.png`): the price in every zone right now,
//! coloured like the map on the page, with title, time, legend and the site's address. Shared
//! links to the start page show it as their preview. Drawn with resvg from the same SVG as the
//! page (`templates/partials/map.svg`), in the light theme, with an embedded font (the static
//! builds have no system fonts).

use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde::Deserialize;

use crate::countries::{default_currency, default_decimals, COUNTRIES};
use crate::price::{process_price, PriceProps};
use crate::timeutil::now_ms;

use super::{data, Templates, WebState};

pub const WIDTH: u32 = 1200;
pub const HEIGHT: u32 = 630;
/// Width of the text column on the left
const PANEL: f64 = 440.0;
const FONT: &str = "Liberation Sans";
/// Smallest price range (EUR/MWh) the colour ramp spans, as on the page
const MIN_SPAN: f64 = 30.0;
const NORDIC: [&str; 4] = ["sv", "no", "fi", "dk"];

// Light theme of spotweb.css
const BG: &str = "#ffffff";
const TEXT: &str = "#1b2030";
const MUTED: &str = "#5c6578";
const PRIMARY: &str = "#1f5fd6";
const SEA: &str = "#f5f6f9";
const LAND: (&str, &str) = ("#e4e7ed", "#cfd4dd");
const NEIGHBOUR: (&str, &str) = ("#d9dde5", "#c3c9d4");
const NO_DATA: &str = "#cdd2dc";
const INK: &str = "#111522";
const NEGATIVE: &str = "#2f7ec7";
const RAMP: [&str; 6] = [
    "#fbefd6", "#f7d79a", "#f0b45a", "#d98a1f", "#a85f0c", "#6b3a06",
];

struct Shape {
    name: String,
    /// Label spot
    at: (f64, f64),
    /// Bounding box `[x, y, w, h]`
    bbox: [f64; 4],
    d: String,
}

struct MapSvg {
    land: String,
    neighbours: Vec<Shape>,
    zones: Vec<Shape>,
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let i = tag.find(&key)? + key.len();
    let j = tag[i..].find('"')?;
    Some(&tag[i..i + j])
}

/// Bounding box of a path of absolute `M`/`L`/`Z` commands, as `scripts/build_map.py` writes them
fn bbox(d: &str) -> [f64; 4] {
    let nums: Vec<f64> = d
        .split(|c: char| c.is_ascii_alphabetic() || c.is_whitespace() || c == ',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &[x, y] in nums.as_chunks::<2>().0 {
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    [x0, y0, x1 - x0, y1 - y0]
}

static MAP: LazyLock<MapSvg> = LazyLock::new(|| {
    let src = Templates::get("partials/map.svg").expect("map.svg is embedded");
    let src = String::from_utf8_lossy(&src.data).into_owned();
    let mut out = MapSvg {
        land: String::new(),
        neighbours: vec![],
        zones: vec![],
    };
    for tag in src.split("<path ").skip(1) {
        // Attributes are found by a leading space
        let tag = format!(" {}", &tag[..tag.find("/>").unwrap_or(tag.len())]);
        let tag = tag.as_str();
        let (Some(class), Some(d)) = (attr(tag, "class"), attr(tag, "d")) else {
            continue;
        };
        let shape = |name: &str| Shape {
            name: name.to_string(),
            at: (
                attr(tag, "data-x")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0),
                attr(tag, "data-y")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0),
            ),
            bbox: bbox(d),
            d: d.to_string(),
        };
        match class {
            "land" => out.land = d.to_string(),
            "neighbour" => out
                .neighbours
                .push(shape(attr(tag, "data-ext").unwrap_or(""))),
            "zone" => out.zones.push(shape(attr(tag, "data-area").unwrap_or(""))),
            _ => {}
        }
    }
    out
});

static FONTS: LazyLock<resvg::usvg::FontdbResolver> = LazyLock::new(|| {
    resvg::usvg::FontdbResolver::new(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_font_data(include_bytes!("fonts/LiberationSans-Regular.ttf").to_vec());
        db.load_font_data(include_bytes!("fonts/LiberationSans-Bold.ttf").to_vec());
        db.set_sans_serif_family(FONT);
        db
    })
});

fn country_of(area: &str) -> Option<&'static str> {
    COUNTRIES
        .iter()
        .find(|c| c.areas.iter().any(|a| a.name == area))
        .map(|c| c.id)
}

/// The views of the page: the Nordic zones (padded to show the Baltic ones) or all zones
pub fn view_box(view: &str) -> [f64; 4] {
    let nordic = view != "europe";
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for z in &MAP.zones {
        if nordic && !country_of(&z.name).is_some_and(|c| NORDIC.contains(&c)) {
            continue;
        }
        let b = z.bbox;
        x0 = x0.min(b[0]);
        y0 = y0.min(b[1]);
        x1 = x1.max(b[0] + b[2]);
        y1 = y1.max(b[1] + b[3]);
    }
    let (w, h) = (x1 - x0, y1 - y0);
    if nordic {
        [x0 - 70.0, y0 - 15.0, w + 120.0, h + 75.0]
    } else {
        [x0 - 60.0, y0 - 15.0, w + 100.0, h + 30.0]
    }
}

fn hex(c: &str) -> [f64; 3] {
    [1, 3, 5].map(|i| u8::from_str_radix(&c[i..i + 2], 16).unwrap_or(0) as f64)
}

fn ramp_color(f: f64) -> String {
    let x = f.clamp(0.0, 1.0) * (RAMP.len() - 1) as f64;
    let i = (x.floor() as usize).min(RAMP.len() - 2);
    let (a, b, k) = (hex(RAMP[i]), hex(RAMP[i + 1]), x - i as f64);
    let c: Vec<String> = (0..3)
        .map(|j| format!("{:02x}", (a[j] + (b[j] - a[j]) * k).round() as u8))
        .collect();
    format!("#{}", c.concat())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// What the image shows, already in the visitor's language and currency
pub struct Scene {
    pub view: String,
    pub title: String,
    pub when: String,
    pub unit: String,
    pub cheap: String,
    pub expensive: String,
    pub negative: String,
    pub host: String,
    /// EUR/MWh now per zone
    pub prices: Vec<(String, f64)>,
    /// EUR/MWh -> text in the currency of the image
    pub fmt: Box<dyn Fn(f64) -> String + Send + Sync>,
}

pub fn svg(s: &Scene) -> String {
    let w = WIDTH as f64;
    let h = HEIGHT as f64;
    // Text in a column on the left, the map at full height on the right
    let (mx, mw) = (PANEL, w - PANEL);
    let vb = view_box(&s.view);
    // Image pixels per map unit, for text sizes and the level of detail of labels
    let scale = (mw / vb[2]).min(h / vb[3]);
    let price = |n: &str| s.prices.iter().find(|p| p.0 == n).map(|p| p.1);
    let vals: Vec<f64> = s.prices.iter().map(|p| p.1).collect();
    let lo = vals.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let (mut slo, mut shi) = (lo.max(0.0), hi.max(0.0));
    if !vals.is_empty() && shi - slo < MIN_SPAN {
        let pad = (MIN_SPAN - (shi - slo)) / 2.0;
        slo -= pad;
        shi += pad;
        if slo < 0.0 {
            shi -= slo;
            slo = 0.0;
        }
    }
    let frac = |v: f64| (v - slo) / (shi - slo);

    let mut o = String::with_capacity(200_000);
    o.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT}">"#
    ));
    o.push_str(&format!(r#"<rect width="{w}" height="{h}" fill="{BG}"/>"#));
    o.push_str(&format!(
        r#"<rect x="{mx}" width="{mw}" height="{h}" fill="{SEA}"/>"#
    ));
    // Map
    let px = |v: f64| v / scale;
    o.push_str(&format!(
        r#"<svg x="{mx}" y="0" width="{mw}" height="{h}" viewBox="{} {} {} {}" preserveAspectRatio="xMidYMid meet">"#,
        vb[0], vb[1], vb[2], vb[3]
    ));
    // Land and neighbours reach beyond the view box; draw them over the whole visible area
    o.push_str(&format!(
        r#"<path d="{}" fill="{}" stroke="{}" stroke-width="{}"/>"#,
        MAP.land,
        LAND.0,
        LAND.1,
        px(0.6)
    ));
    for n in &MAP.neighbours {
        o.push_str(&format!(
            r#"<path d="{}" fill="{}" stroke="{}" stroke-width="{}"/>"#,
            n.d,
            NEIGHBOUR.0,
            NEIGHBOUR.1,
            px(0.6)
        ));
    }
    for z in &MAP.zones {
        let fill = match price(&z.name) {
            Some(v) if v < 0.0 => NEGATIVE.to_string(),
            Some(v) => ramp_color(frac(v)),
            None => NO_DATA.to_string(),
        };
        o.push_str(&format!(
            r#"<path d="{}" fill="{fill}" stroke="{BG}" stroke-width="{}" stroke-linejoin="round"/>"#,
            z.d,
            px(1.2)
        ));
    }
    // Labels: name and price where the zone is large enough in the image, else the name
    let halo = |sw: f64| {
        format!(
            r#"stroke="rgba(255,255,255,.92)" stroke-width="{}" stroke-linejoin="round" paint-order="stroke""#,
            px(sw)
        )
    };
    // Larger zones first; a label that would cover one already placed is shortened to the
    // name, or left out
    let mut order: Vec<&Shape> = MAP.zones.iter().collect();
    order.sort_by(|a, b| (b.bbox[2] * b.bbox[3]).total_cmp(&(a.bbox[2] * a.bbox[3])));
    let mut placed: Vec<[f64; 4]> = vec![];
    let free = |r: [f64; 4], placed: &[[f64; 4]]| {
        placed.iter().all(|p| {
            r[0] + r[2] <= p[0] || p[0] + p[2] <= r[0] || r[1] + r[3] <= p[1] || p[1] + p[3] <= r[1]
        })
    };
    for z in order {
        let (bw, bh) = (z.bbox[2] * scale, z.bbox[3] * scale);
        let (x, y) = z.at;
        // Label spot in image pixels (relative to the map's corner)
        let (cx, cy) = ((x - vb[0]) * scale, (y - vb[1]) * scale);
        let p = price(&z.name)
            .map(|v| (s.fmt)(v))
            .unwrap_or_else(|| "-".into());
        let chars = |t: &str| t.chars().count() as f64;
        let full = [
            cx - chars(&p).max(chars(&z.name)) * 5.0,
            cy - 17.0,
            chars(&p).max(chars(&z.name)) * 10.0,
            34.0,
        ];
        let short = [
            cx - chars(&z.name) * 3.3,
            cy - 7.0,
            chars(&z.name) * 6.6,
            13.0,
        ];
        if bw >= 40.0 && bh >= 30.0 && free(full, &placed) {
            placed.push(full);
            o.push_str(&format!(
                r#"<text x="{x}" y="{}" font-size="{}" font-weight="700" fill="{MUTED}" text-anchor="middle" {}>{}</text>"#,
                y - px(6.0),
                px(12.0),
                halo(3.5),
                esc(&z.name)
            ));
            o.push_str(&format!(
                r#"<text x="{x}" y="{}" font-size="{}" font-weight="700" fill="{INK}" text-anchor="middle" {}>{}</text>"#,
                y + px(11.0),
                px(17.0),
                halo(4.0),
                esc(&p)
            ));
        } else if bw >= 18.0 && bh >= 12.0 && free(short, &placed) {
            placed.push(short);
            o.push_str(&format!(
                r#"<text x="{x}" y="{}" font-size="{}" font-weight="700" fill="{MUTED}" text-anchor="middle" {}>{}</text>"#,
                y + px(4.0),
                px(10.0),
                halo(3.0),
                esc(&z.name)
            ));
        }
    }
    o.push_str("</svg>");
    o.push_str(&format!(
        r##"<path d="M{mx} 0V{h}" stroke="#d6dbe5" stroke-width="1"/>"##
    ));

    // Left column. Widths are estimated (no text measuring here): about 0.55 em per character.
    let width = |s: &str, size: f64| s.chars().count() as f64 * size * 0.55;
    let fit = |s: &str, max: f64, size: f64| size.min(max / width(s, 1.0)).floor();
    let text = |x: f64, y: f64, s: &str, size: f64, color: &str, weight: u16| {
        format!(
            r#"<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" fill="{color}">{}</text>"#,
            esc(s)
        )
    };
    let col = PANEL - 80.0;
    let size = fit(&s.title, col, 44.0);
    o.push_str(&text(40.0, 96.0, &s.title, size, TEXT, 700));
    o.push_str(&text(
        40.0,
        140.0,
        &s.when,
        fit(&s.when, col, 24.0),
        MUTED,
        400,
    ));

    // Legend: the part of the ramp in use, its ends and the range
    let (f0, f1) = (frac(lo.max(0.0)), frac(hi.max(0.0)));
    o.push_str(r#"<defs><linearGradient id="ramp">"#);
    for (i, x) in [0.0, 0.25, 0.5, 0.75, 1.0].iter().enumerate() {
        o.push_str(&format!(
            r#"<stop offset="{}" stop-color="{}"/>"#,
            i as f64 / 4.0,
            ramp_color(f0 + (f1 - f0) * x)
        ));
    }
    o.push_str("</linearGradient></defs>");
    let ly = 300.0;
    o.push_str(&format!(
        r##"<rect x="40" y="{ly}" width="{col}" height="22" rx="11" fill="url(#ramp)" stroke="#d6dbe5"/>"##
    ));
    o.push_str(&text(40.0, ly + 52.0, &s.cheap, 20.0, MUTED, 400));
    o.push_str(&format!(
        r#"<text x="{}" y="{}" font-size="20" fill="{MUTED}" text-anchor="end">{}</text>"#,
        40.0 + col,
        ly + 52.0,
        esc(&s.expensive)
    ));
    if !vals.is_empty() {
        let range = format!("{} – {} {}", (s.fmt)(lo), (s.fmt)(hi), s.unit);
        o.push_str(&text(
            40.0,
            ly - 24.0,
            &range,
            fit(&range, col, 26.0),
            TEXT,
            700,
        ));
    }
    if lo < 0.0 {
        o.push_str(&format!(
            r#"<rect x="40" y="{}" width="20" height="20" rx="4" fill="{NEGATIVE}"/>"#,
            ly + 78.0
        ));
        o.push_str(&text(70.0, ly + 95.0, &s.negative, 20.0, MUTED, 400));
    }
    // The address, so the image leads back to the site
    o.push_str(&text(
        40.0,
        h - 48.0,
        &s.host,
        fit(&s.host, col, 34.0),
        PRIMARY,
        700,
    ));
    o.push_str("</svg>");
    o
}

pub fn render_png(svg: &str) -> anyhow::Result<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let opt = usvg::Options {
        font_family: FONT.to_string(),
        ..Default::default()
    };
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &opt, &resolvers)?;
    let mut pix = tiny_skia::Pixmap::new(WIDTH, HEIGHT).ok_or_else(|| anyhow::anyhow!("pixmap"))?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pix.as_mut());
    Ok(pix.encode_png()?)
}

#[derive(Deserialize)]
pub struct Params {
    view: Option<String>,
}

/// `GET /og/map.png?lang=sv&view=nordic`: rendered at most once per language, view and quarter
/// hour, and cached by browsers and link previews for five minutes
pub async fn map_png(
    State(st): State<WebState>,
    Query(q): Query<Params>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let lang = super::detect_lang(&uri, &headers);
    let view = match q.view.as_deref() {
        Some("europe") => "europe",
        Some(_) => "nordic",
        None if NORDIC.contains(&lang.as_str()) => "nordic",
        None => "europe",
    };
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_string);
    let host = st
        .app
        .cfg
        .public_url
        .as_deref()
        .and_then(|u| u.split("://").nth(1))
        .map(|u| u.trim_end_matches('/').to_string())
        .or(host)
        .unwrap_or_default();
    let now = now_ms();
    let slot = now - now.rem_euclid(15 * 60_000);
    let app = st.app.clone();
    let key = format!("og:{lang}:{view}:{host}:{slot}");
    let png = st
        .app
        .cache
        .get_or_load_weighed(
            "spotprice",
            key,
            Duration::from_secs(5 * 60),
            |png: &Vec<u8>| png.len(),
            || async move {
                let scene = scene(&app, &lang, view, host).await?;
                tokio::task::spawn_blocking(move || render_png(&svg(&scene))).await?
            },
        )
        .await;
    match png {
        Ok(png) => {
            let mut res = (*png).clone().into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=300"),
            );
            res
        }
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "map image failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn scene(app: &crate::App, lang: &str, view: &str, host: String) -> anyhow::Result<Scene> {
    let now = data::now_prices(app).await?;
    let er = data::exchange_rates(app).await?;
    let i18n = &app.i18n;
    // Without an exchange rate (a new installation) the prices are shown in EUR
    let (currency, rate) = match er.rate(default_currency(lang)) {
        Some(r) => (default_currency(lang), r),
        None => ("EUR", 1.0),
    };
    let props = PriceProps {
        extra: 0.0,
        multiplier: 1.0,
        factor: 1.0,
        decimals: default_decimals(currency),
        price_factor: false,
        sub_unit: currency == "öre",
    };
    let tz = crate::countries::country(lang)
        .map(|c| c.timezone())
        .unwrap_or_else(crate::timeutil::stockholm);
    let t = Timestamp::now().to_zoned_datetime(tz);
    let month = i18n.t(lang, &format!("months.{}", t.month() - 1));
    let when = format!(
        "{} {} {} {}",
        t.day(),
        month,
        t.strftime("%H:%M"),
        t.strftime("%Z")
    );
    Ok(Scene {
        view: view.to_string(),
        title: i18n.t(lang, "map.title_short"),
        when,
        unit: format!("{currency}/kWh"),
        cheap: i18n.t(lang, "map.cheap"),
        expensive: i18n.t(lang, "map.expensive"),
        negative: i18n.t(lang, "map.negative"),
        host,
        prices: now.areas.iter().map(|(k, v)| (k.clone(), *v)).collect(),
        fmt: Box::new(move |v| process_price(Some(v * rate), &props)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_is_parsed() {
        assert!(!MAP.land.is_empty());
        assert!(MAP.zones.len() >= 39, "{}", MAP.zones.len());
        assert!(MAP.zones.iter().any(|z| z.name == "SE3" && z.at.0 > 0.0));
        let n = view_box("nordic");
        let e = view_box("europe");
        assert!(n[2] < e[2] && n[3] < e[3]);
    }

    #[test]
    fn renders_png() {
        let scene = Scene {
            view: "nordic".into(),
            title: "Elpris just nu".into(),
            when: "11 december 14:15 CET".into(),
            unit: "öre/kWh".into(),
            cheap: "Billigt".into(),
            expensive: "Dyrt".into(),
            negative: "Negativt pris".into(),
            host: "example.org".into(),
            prices: vec![
                ("SE3".into(), 95.0),
                ("SE4".into(), -3.0),
                ("FI".into(), 40.0),
            ],
            fmt: Box::new(|v| format!("{:.1}", v / 10.0)),
        };
        let s = svg(&scene);
        assert!(s.contains("example.org") && s.contains(NEGATIVE));
        let png = render_png(&s).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }
}
