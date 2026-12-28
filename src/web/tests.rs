use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::db::{queries, Db};
use crate::timeutil::{day_range, today};
use crate::{App, Config};

fn test_app() -> App {
    test_app_with_news_token(Some("test-token-0123456789"))
}

fn test_app_with_news_token(news_token: Option<&str>) -> App {
    let db = Db::open_memory();
    let cfg = Config {
        public_url: Some("https://example.test".into()),
        adsense: None,
        ga_id: None,
        webpulse_id: None,
        schedule_tz: crate::timeutil::stockholm(),
        history_start: jiff::civil::date(2021, 1, 1),
        csp: crate::web::Csp::Enforce,
        api_rate_limit: None,
        trusted_proxies: vec![],
        news_bind: None,
        news_token: news_token.map(Into::into),
    };
    let app = App::new(db, cfg).unwrap();
    // Seed: SE1 today + tomorrow at 15 minutes, exchange rates
    let tz = crate::timeutil::stockholm();
    let mut c = app.db.conn().unwrap();
    let mut rows = vec![];
    for d in [
        crate::timeutil::add_days(today(&tz), -1),
        today(&tz),
        crate::timeutil::add_days(today(&tz), 1),
    ] {
        let (s, e) = day_range(&tz, d);
        let mut t = s;
        let mut i = 0.0;
        while t <= e {
            rows.push((t, "PT15M".to_string(), 50.0 + i));
            t += 900_000;
            i += 1.0;
        }
    }
    queries::upsert_spot(&mut c, "sv", "SE1", &rows).unwrap();
    let mut er = BTreeMap::new();
    er.insert("SEK".to_string(), 10.0);
    queries::insert_exchange_rates(&mut c, "2024-01-01", 1, &er).unwrap();
    app
}

async fn get(app: &App, uri: &str) -> (StatusCode, String, axum::http::HeaderMap) {
    let res = super::router(app.clone())
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).to_string(), headers)
}

async fn get_with_lang_cookie(
    app: &App,
    uri: &str,
    lang: &str,
) -> (StatusCode, String, axum::http::HeaderMap) {
    let res = super::router(app.clone())
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("cookie", format!("lang={lang}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).to_string(), headers)
}

#[tokio::test]
async fn spot_api_shape() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm()).to_string();
    let (s, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=hourly&area=se1&startDate={d}&endDate={d}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["status"], "ok");
    let data = v["data"].as_array().unwrap();
    assert!(data.len() >= 92, "{}", data.len());
    assert!(data[0]["time"].is_i64());
    assert_eq!(data[0]["price"], 50.0);
    assert!(data[0]["min"].is_number() && data[0]["max"].is_number());

    let (_, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=total&area=SE1&startDate={d}&endDate={d}&currency=SEK"),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["data"][0]["time"].is_null());
    assert!(v["data"][0]["price"].as_f64().unwrap() > 500.0);
    // Converted rows carry the rate they were converted with; EUR rows do not
    let r = v["data"][0]["rate"].as_f64().unwrap();
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=total&area=SE1&startDate={d}&endDate={d}"),
    )
    .await;
    let eur: Value = serde_json::from_str(&body).unwrap();
    assert!(eur["data"][0].get("rate").is_none());
    let eur = eur["data"][0]["price"].as_f64().unwrap();
    assert!(
        (v["data"][0]["price"].as_f64().unwrap() - eur * r).abs() < 1e-6,
        "{r}"
    );

    let (s, body, _) = get(&app, "/api/v2/spot?period=nope&area=SE1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(body.contains("Period not valid"));
    let (s, body, _) = get(&app, "/api/v2/spot?period=daily&area=SE1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(body.contains("Missing/invalid parameters"));
    // Exact interval that does not exist returns empty data
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}&interval=PT60M"),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"].as_array().unwrap().len(), 0);
    // Grouped periods fall back to the resolution the day has: the current month with
    // `interval=PT60M` and only 15 minute prices is the running average, not empty
    let t = today(&crate::timeutil::stockholm());
    let first = t.first_of_month();
    let (_, plain, _) = get(
        &app,
        &format!("/api/v2/spot?period=monthly&area=SE1&startDate={first}&endDate={d}"),
    )
    .await;
    let (_, hourly, _) = get(
        &app,
        &format!(
            "/api/v2/spot?period=monthly&area=SE1&startDate={first}&endDate={d}&interval=PT60M"
        ),
    )
    .await;
    let v: Value = serde_json::from_str(&hourly).unwrap();
    assert_eq!(v["data"].as_array().unwrap().len(), 1, "{hourly}");
    assert_eq!(hourly, plain);
}

#[tokio::test]
async fn cheapest_api() {
    let tz = crate::timeutil::stockholm();
    let app = test_app();
    let t = today(&tz);
    let tomorrow = crate::timeutil::add_days(t, 1);
    let start = day_range(&tz, tomorrow).0;
    let json = |b: &str| serde_json::from_str::<Value>(b).unwrap();

    // Prices rise through each day from 50, so the first hour of the day is the cheapest
    let (s, body, _) = get(
        &app,
        &format!("/api/v2/cheapest?area=se1&hours=1&from={tomorrow}&to={tomorrow}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["status"], "ok");
    assert_eq!(v["area"], "SE1");
    assert_eq!(v["currency"], "EUR");
    assert_eq!(v["found"], true);
    assert_eq!(v["active"], false);
    assert_eq!(v["start"], crate::timeutil::js_iso(start));
    assert_eq!(v["end"], crate::timeutil::js_iso(start + 3_600_000));
    assert_eq!(v["price"], 51.5);
    assert_eq!(v["windows"].as_array().unwrap().len(), 1);
    assert_eq!(v["data"].as_array().unwrap().len(), 4);
    assert_eq!(v["data"][0]["price"], 50.0);

    // Separate intervals: the first of each day (both 50); currency converts
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/cheapest?area=SE1&hours=0.5&consecutive=false&from={t}&to={tomorrow}&currency=SEK"),
    )
    .await;
    let v = json(&body);
    assert_eq!(v["start"], crate::timeutil::js_iso(day_range(&tz, t).0));
    assert_eq!(v["price"], 500.0);
    assert_eq!(v["windows"].as_array().unwrap().len(), 2);
    assert_eq!(v["end"], crate::timeutil::js_iso(start + 900_000));
    assert!(v["note"].is_string());
    // Consecutive over two days: the earliest of equal windows wins
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/cheapest?area=SE1&hours=0.5&from={t}&to={tomorrow}"),
    )
    .await;
    assert_eq!(
        json(&body)["start"],
        crate::timeutil::js_iso(day_range(&tz, t).0)
    );

    // The window must end by `to`
    let to = crate::timeutil::js_iso(start + 2 * 3_600_000);
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/cheapest?area=SE1&hours=1.5&from={tomorrow}&to={to}"),
    )
    .await;
    let v = json(&body);
    assert_eq!(v["data"].as_array().unwrap().len(), 6);
    assert_eq!(v["start"], crate::timeutil::js_iso(start));

    // No prices in range: ok, but nothing found
    let (s, body, _) = get(
        &app,
        "/api/v2/cheapest?area=SE1&hours=1&from=2020-01-01&to=2020-01-02",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v = json(&body);
    assert_eq!(v["found"], false);
    assert!(v["start"].is_null() && v["price"].is_null());
    assert_eq!(v["data"].as_array().unwrap().len(), 0);

    for bad in [
        "area=XX&hours=1",
        "area=SE1",
        "area=SE1&hours=0",
        "area=SE1&hours=1&consecutive=maybe",
        "area=SE1&hours=1&from=2024-01-01&to=2024-02-01",
        "area=SE1&hours=30&from=2024-01-01&to=2024-01-01",
        "area=SE1&hours=1&currency=XXX",
    ] {
        let (s, _, _) = get(&app, &format!("/api/v2/cheapest?{bad}")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn hass_api_shape() {
    let app = test_app();
    let (s, body, _) = get(
        &app,
        "/api/v2/hass?area=SE1&currency=SEK&decimals=3&factor=1.25&extra=0.1",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    for k in [
        "updated",
        "now",
        "avg",
        "min",
        "max",
        "avg_tomorrow",
        "min_tomorrow",
        "max_tomorrow",
        "avg_yesterday",
        "min_yesterday",
        "max_yesterday",
    ] {
        assert!(v[k].is_string(), "{k}");
    }
    assert_ne!(v["now"], "-");
    // min today: 50 EUR/MWh * 10 SEK = 0.5 SEK/kWh, +0.1, *1.25 = 0.75
    assert_eq!(v["min"], "0.750");
    let data = v["data"].as_array().unwrap();
    assert!(data.len() > 280);
    assert!(data[0]["st"].as_str().unwrap().ends_with(".000Z"));
    // Key order matches 1.x
    let keys: Vec<&str> = body.match_indices('"').map(|_| "").collect();
    assert!(!keys.is_empty());
    assert!(body.find("\"updated\"").unwrap() < body.find("\"data\"").unwrap());

    let (_, body, _) = get(&app, "/api/v2/hass?area=SE1&currency=ORE&decimals=1").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["min"], "50.0");

    let (s, _, _) = get(&app, "/api/v2/hass?area=SE1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn pages_render() {
    let app = test_app();
    for (uri, expect) in [
        ("/", "SE1"),
        ("/sv", "SE1"),
        ("/sv/SE1", "Norra Sverige"),
        ("/fi/FI", "Suomi"),
        ("/custom", "Custom period"),
        ("/help", "Table of Contents"),
        ("/homeassistant", "configuration.yaml"),
        ("/api", "/api/v2/cheapest"),
    ] {
        let (s, body, _) = get(&app, uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}: {body}");
        assert!(body.contains(expect), "{uri} missing {expect}");
        assert!(body.contains("sw-boot"), "{uri}");
    }
    let (_, body, _) = get(&app, "/sv/SE1").await;
    // Swedish page shows öre server side: 50 EUR/MWh * 10 = 0.5 SEK = 50.0 öre
    assert!(body.contains("data-eur=\"50\">50.0</span>"), "price span");
    assert!(body.contains("Elpriset just nu"));
}

#[tokio::test]
async fn redirects_static_and_404() {
    let app = test_app();
    let (s, _, h) = get(&app, "/fi").await;
    assert_eq!(s, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(h["location"], "/fi/FI");
    let (s, _, h) = get(&app, "/fi?lang=sv").await;
    assert_eq!(s, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(h["location"], "/fi/FI?lang=sv");
    for (from, to) in [
        ("/elomrade/SE3", "/sv/SE3"),
        ("/elomrade/se3", "/sv/SE3"),
        ("/sv/se3", "/sv/SE3"),
        ("/SV/SE3", "/sv/SE3"),
        ("/sv/SE3/", "/sv/SE3"),
        ("/de/de-lu?lang=en", "/de/DE-LU?lang=en"),
    ] {
        let (s, _, h) = get(&app, from).await;
        assert_eq!(s, StatusCode::PERMANENT_REDIRECT, "{from}");
        assert_eq!(h["location"], to, "{from}");
    }
    let (s, _, _) = get(&app, "/sv/se9").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, body, _) = get(&app, "/robots.txt").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("Sitemap: https://example.test/sitemap.xml"));
    assert!(body.contains("Disallow: /healthz"));
    let (s, _, h) = get(&app, "/assets/app.js").await;
    assert_eq!(s, StatusCode::OK);
    assert!(h["content-type"].to_str().unwrap().contains("javascript"));
    let (s, _, _) = get(&app, "/manifest.json").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = get(&app, "/xx").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = get(&app, "/sv/SE9").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, body, _) = get(&app, "/sitemap.xml").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("<loc>https://example.test/sv/SE1</loc>"));
    assert!(body.contains("<loc>https://example.test/sv</loc>"));
    assert!(!body.contains("<loc>https://example.test/fi</loc>"));
    // The start and country pages in every language, the language of the path only once
    assert!(body.contains("<loc>https://example.test/?lang=sv</loc>"));
    assert!(body.contains("<loc>https://example.test/sv?lang=pt</loc>"));
    assert!(body.contains("<loc>https://example.test/de/DE-LU?lang=sv</loc>"));
    assert!(body.contains("<loc>https://example.test/cz/CZ?lang=fi</loc>"));
    // Zones of a country with several: its languages and English
    assert!(body.contains("<loc>https://example.test/sv/SE1?lang=en</loc>"));
    assert!(!body.contains("<loc>https://example.test/sv/SE1?lang=sv</loc>"));
    assert!(!body.contains("<loc>https://example.test/sv/SE1?lang=pt</loc>"));
    assert!(body.contains("<loc>https://example.test/no/NO1</loc>"));
    assert!(!body.contains("<loc>https://example.test/no/NO1?lang=sv</loc>"));
    assert!(body.contains("<url><loc>https://example.test/help</loc></url>"));
    let (s, body, _) = get(&app, "/api/v2/status").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("latest_price"));
    // Test data does not reach tomorrow and has no generation, so data is not healthy
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["healthy"], false);
    assert!(v["problems"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "no generation data"));
    let (s, body, h) = get(&app, "/healthz/data").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("no generation data"));
    assert_eq!(h["cache-control"], "no-store");
}

#[tokio::test]
async fn assets_are_versioned_by_content_hash() {
    let app = test_app();
    let url = super::asset_url("assets/app.js");
    let (path, hash) = url.split_once("?v=").unwrap();
    assert_eq!(path, "/assets/app.js");
    assert_eq!(hash.len(), 24);
    // Pages link assets by hash; ApexCharts is only named for app.js to load on demand
    let (_, body, _) = get(&app, "/help").await;
    assert!(body.contains(&format!(r#"<script src="{url}""#)));
    assert!(body.contains(&format!(
        r#"href="{}""#,
        super::asset_url("assets/spotweb.css")
    )));
    assert!(body.contains(&format!(
        r#"data-apexcharts="{}""#,
        super::asset_url("assets/vendor/apexcharts.min.js")
    )));
    assert!(!body.contains(r#"<script src="/assets/vendor/apexcharts"#));
    // The current hash is immutable, anything else is cached for a week
    let (s, _, h) = get(&app, &url).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["cache-control"], "public, max-age=31536000, immutable");
    assert_eq!(h["etag"], format!("\"{hash}\""));
    let (_, _, h) = get(&app, "/assets/app.js?v=2.2.0").await;
    assert_eq!(h["cache-control"], "public, max-age=604800");
    let (_, _, h) = get(&app, "/assets/app.js").await;
    assert_eq!(h["cache-control"], "public, max-age=604800");
    // Outside /assets/ the hash changes nothing
    let (_, _, h) = get(&app, &super::asset_url("manifest.json")).await;
    assert_eq!(h["cache-control"], "public, max-age=3600");
}

#[test]
fn lang_detection() {
    use axum::http::{HeaderMap, HeaderValue, Uri};
    let lang = |uri: &'static str, h: &HeaderMap| super::detect_lang(&Uri::from_static(uri), h);
    let mut h = HeaderMap::new();
    assert_eq!(lang("/sv/SE1", &h), "sv");
    assert_eq!(lang("/", &h), "en");
    assert_eq!(lang("/cz/CZ", &h), "en");
    assert_eq!(lang("/pl/PL", &h), "pl");
    assert_eq!(lang("/it/IT-NORD", &h), "it");
    h.insert(
        "accept-language",
        HeaderValue::from_static("de-DE,de;q=0.9"),
    );
    // Visitors get their browser language, also on a url with a language
    assert_eq!(lang("/sv/SE1", &h), "de");
    assert_eq!(lang("/", &h), "de");
    assert_eq!(lang("/cz/CZ", &h), "de");
    assert_eq!(lang("/sv/SE1?lang=fi", &h), "fi");
    // A browser language we do not have falls back to the language of the url
    let mut cs = HeaderMap::new();
    cs.insert("accept-language", HeaderValue::from_static("cs-CZ"));
    assert_eq!(lang("/sv/SE1", &cs), "sv");
    assert_eq!(lang("/", &cs), "en");
    let mut pt = HeaderMap::new();
    pt.insert(
        "accept-language",
        HeaderValue::from_static("pt-BR,pt;q=0.9"),
    );
    assert_eq!(lang("/sv/SE1", &pt), "pt");
    // Crawlers see the language of the url, whatever they send in Accept-Language
    let mut bot = h.clone();
    bot.insert(
        "user-agent",
        HeaderValue::from_static(
            "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
        ),
    );
    assert_eq!(lang("/sv/SE1", &bot), "sv");
    assert_eq!(lang("/", &bot), "de");
    assert_eq!(lang("/sv/SE1?lang=fi", &bot), "fi");
    // Danish and Norwegian browsers, and q-values
    h.insert(
        "accept-language",
        HeaderValue::from_static("da-DK,da;q=0.9"),
    );
    assert_eq!(lang("/", &h), "dk");
    h.insert("accept-language", HeaderValue::from_static("nb-NO"));
    assert_eq!(lang("/", &h), "no");
    h.insert(
        "accept-language",
        HeaderValue::from_static("cs;q=1, en;q=0.2, fi;q=0.8"),
    );
    assert_eq!(lang("/", &h), "fi");
    // A language picked earlier wins over the url
    h.insert("cookie", HeaderValue::from_static("a=b; lang=es"));
    assert_eq!(lang("/sv/SE1", &h), "es");
    assert_eq!(lang("/sv/SE1?lang=fi", &h), "fi");
    assert_eq!(super::format_int(1234567.4, "en"), "1,234,567");
    assert_eq!(super::format_int(-1234.0, "de"), "-1.234");
}

#[tokio::test]
async fn start_page_map_and_flows_api() {
    let app = test_app();
    let now = crate::timeutil::now_ms();
    let hour = now - now.rem_euclid(3_600_000) - 3_600_000;
    {
        let mut c = app.db.conn().unwrap();
        queries::upsert_flows(&mut c, "SE3", "FI", &[(hour, "PT60M".into(), 1200.0)]).unwrap();
        queries::upsert_flows(&mut c, "FI", "SE3", &[(hour, "PT60M".into(), 200.0)]).unwrap();
        queries::upsert_flows(&mut c, "NO2", "NL", &[(hour, "PT60M".into(), 0.0)]).unwrap();
        queries::upsert_flows(&mut c, "NL", "NO2", &[(hour, "PT60M".into(), 700.0)]).unwrap();
    }

    let (s, body, headers) = get(&app, "/api/v2/flows").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(headers["access-control-allow-origin"], "*");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["status"], "ok");
    let data = v["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    let fi = data.iter().find(|f| f["to"] == "FI").unwrap();
    assert_eq!(
        (fi["from"].as_str(), fi["value"].as_f64()),
        (Some("SE3"), Some(1000.0))
    );
    let nl = data.iter().find(|f| f["from"] == "NL").unwrap();
    assert_eq!(
        (nl["to"].as_str(), nl["value"].as_f64()),
        (Some("NO2"), Some(700.0))
    );
    assert!(v["updated"].is_string());

    let (s, body, _) = get(&app, "/?lang=sv").await;
    assert_eq!(s, StatusCode::OK);
    // Map with every zone, a neighbour and the side panel
    for name in [
        "SE1", "SE3", "NO4", "DK2", "DE-LU", "ES", "EE", "LV", "LT", "CZ", "PT", "IT-NORD",
        "IT-SICI", "SK", "HU", "SI", "HR", "RO", "BG", "GR",
    ] {
        assert!(body.contains(&format!(r#"data-area="{name}""#)), "{name}");
    }
    assert!(body.contains(r#"data-area="NL""#));
    assert!(body.contains(r#"data-ext="GB""#));
    assert!(body.contains(r#"id="zone-panel""#));
    assert!(body.contains("Elpris och överföring just nu"));
    assert!(body.contains(r#"<option value="SE3" selected>"#));
    // Boot data carries zones, flows and neighbour names
    let boot = body
        .split(r#"<script id="sw-boot" type="application/json">"#)
        .nth(1)
        .unwrap();
    let boot: Value = serde_json::from_str(boot.split("</script>").next().unwrap()).unwrap();
    assert_eq!(boot["zones"]["SE1"]["country"], "sv");
    assert!(
        boot["zones"]["SE1"]["today"]["points"]
            .as_array()
            .unwrap()
            .len()
            >= 92
    );
    assert!(boot["zones"]["SE1"]["now"].is_number());
    // Seeded yesterday: 50 + 0, 1, 2 … per quarter, about 97.5 (other on DST days)
    let y = boot["zones"]["SE1"]["avg_yesterday"].as_f64().unwrap();
    assert!((94.0..=101.0).contains(&y), "{y}");
    assert_eq!(boot["flows"]["borders"].as_array().unwrap().len(), 2);
    // Hourly flows per border for the time slider, oriented as in BORDERS
    let fh = &boot["flow_hours"];
    let i = fh["times"]
        .as_array()
        .unwrap()
        .iter()
        .position(|t| t == hour)
        .unwrap();
    let se3 = fh["borders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["a"] == "SE3" && b["b"] == "FI")
        .unwrap();
    assert_eq!(se3["values"][i], 1000.0);
    let nl = fh["borders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["b"] == "NL")
        .unwrap();
    assert_eq!(
        (nl["a"].as_str(), nl["values"][i].as_f64()),
        (Some("NO2"), Some(-700.0))
    );
    assert!(body.contains("data-map-slider"));
    assert_eq!(boot["neighbours"]["GB"], "Great Britain");
    assert!(boot["neighbours"].get("NL").is_none());
    assert_eq!(boot["default_area"], "SE3");

    let (_, body, _) = get(&app, "/?lang=de").await;
    assert!(body.contains(r#"<option value="DE-LU" selected>"#));
}

#[tokio::test]
async fn flows_per_area_and_country() {
    let app = test_app();
    let now = crate::timeutil::now_ms();
    let hour = now - now.rem_euclid(3_600_000) - 3_600_000;
    {
        let mut c = app.db.conn().unwrap();
        queries::upsert_flows(&mut c, "SE3", "FI", &[(hour, "PT60M".into(), 1200.0)]).unwrap();
        queries::upsert_flows(&mut c, "FI", "SE3", &[(hour, "PT60M".into(), 200.0)]).unwrap();
        queries::upsert_flows(&mut c, "SE3", "SE4", &[(hour, "PT60M".into(), 900.0)]).unwrap();
        queries::upsert_flows(&mut c, "NO1", "SE3", &[(hour, "PT60M".into(), 300.0)]).unwrap();
    }
    let iso = crate::timeutil::js_iso(hour);

    let (s, body, _) = get(&app, "/api/v2/flows?area=se3").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["area"], "SE3");
    assert_eq!(v["unit"], "MW");
    assert_eq!(v["neighbours"], serde_json::json!(["FI", "NO1", "SE4"]));
    let row = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["time"] == iso.as_str())
        .unwrap();
    assert_eq!(row["flows"]["FI"], 1000.0);
    assert_eq!(row["flows"]["NO1"], -300.0);
    assert_eq!(row["flows"]["SE4"], 900.0);
    assert_eq!(row["net"], 1600.0);

    // Per country, borders inside the country left out
    let (s, body, _) = get(&app, "/api/v2/flows?country=sv").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["neighbours"], serde_json::json!(["fi", "no"]));
    let row = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["time"] == iso.as_str())
        .unwrap();
    assert_eq!(row["net"], 700.0);

    for bad in [
        "/api/v2/flows?area=XX",
        "/api/v2/flows?country=xx",
        "/api/v2/flows?area=SE3&start=2026-01-01&end=2026-03-01",
        "/api/v2/flows?area=SE3&start=2026-01-02&end=2026-01-01",
        "/api/v2/flows?area=SE3&start=nope",
    ] {
        let (s, _, _) = get(&app, bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Area and country pages carry the series and the list
    for page in ["/sv/SE3?lang=sv", "/sv?lang=sv"] {
        let (s, body, _) = get(&app, page).await;
        assert_eq!(s, StatusCode::OK, "{page}");
        assert!(body.contains("data-flows-list"), "{page}");
        assert!(body.contains(r#"data-chart="flows""#), "{page}");
        let boot = body
            .split(r#"<script id="sw-boot" type="application/json">"#)
            .nth(1)
            .unwrap();
        let boot: Value = serde_json::from_str(boot.split("</script>").next().unwrap()).unwrap();
        // Yesterday and today: 48 hours, 47 or 49 around DST changes
        let hours = boot["area_flows"]["times"].as_array().unwrap().len();
        assert!((46..=50).contains(&hours), "{page}: {hours}");
        assert!(
            !boot["area_flows"]["series"].as_array().unwrap().is_empty(),
            "{page}"
        );
        assert!(boot["flows"]["borders"].is_array(), "{page}");
    }
}

async fn get_if_none_match(
    app: &App,
    uri: &str,
    tag: &str,
) -> (StatusCode, String, axum::http::HeaderMap) {
    let res = super::router(app.clone())
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("if-none-match", tag)
                .header("accept-encoding", "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).to_string(), headers)
}

#[tokio::test]
async fn api_etag_and_not_modified() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm()).to_string();
    for uri in [
        format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}"),
        "/api/v2/hass?area=SE1&currency=SEK".to_string(),
        "/api/v2/flows".to_string(),
    ] {
        let (s, _, h) = get(&app, &uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        let tag = h["etag"].to_str().unwrap().to_string();
        assert!(tag.starts_with("W/\""), "{tag}");
        // hass has a fresh `updated` per request, but the same data gives the same tag
        let (s, body, h) = get_if_none_match(&app, &uri, &tag).await;
        assert_eq!(s, StatusCode::NOT_MODIFIED, "{uri}");
        assert!(body.is_empty());
        assert_eq!(h["etag"].to_str().unwrap(), tag);
        assert!(h.contains_key("cache-control"));
        assert_eq!(h["access-control-allow-origin"], "*");
        // Strong form and lists match too, other tags do not
        let strong = tag.trim_start_matches("W/");
        let (s, _, _) = get_if_none_match(&app, &uri, &format!("\"x\", {strong}")).await;
        assert_eq!(s, StatusCode::NOT_MODIFIED);
        let (s, body, _) = get_if_none_match(&app, &uri, "W/\"0000\"").await;
        assert_eq!(s, StatusCode::OK);
        assert!(!body.is_empty());
    }
    // Errors and pages get no ETag
    let (s, _, h) = get(&app, "/api/v2/spot?period=nope").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(!h.contains_key("etag"));
}

#[tokio::test]
async fn permalinks_and_share_buttons() {
    let app = test_app();
    let (s, body, h) = get(&app, "/sv/SE1?lang=de").await;
    assert_eq!(s, StatusCode::OK);
    // Each language version is its own page
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/sv/SE1?lang=de">"#));
    assert!(
        body.contains(r#"<meta property="og:url" content="https://example.test/sv/SE1?lang=de">"#)
    );
    assert!(h["set-cookie"].to_str().unwrap().starts_with("lang=de;"));
    let (_, body, h) = get(&app, "/sv/SE1").await;
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/sv/SE1">"#));
    assert!(h.get("set-cookie").is_none());
    assert!(body.contains(r#"content="https://example.test/img/og-image.png""#));
    let body = body.replace("&#x2f;", "/");
    assert!(body.contains(r#"data-share data-share-url="/sv/SE1""#));

    let (_, body, _) = get(&app, "/sv").await;
    let body = body.replace("&#x2f;", "/");
    for a in ["SE1", "SE2", "SE3", "SE4"] {
        assert!(
            body.contains(&format!(r#"data-share-url="/sv/{a}""#)),
            "{a}"
        );
    }

    let (_, body, _) = get(&app, "/").await;
    assert!(body.contains("data-share-zone"));

    // Custom keeps only its own parameters, in a fixed order
    let (_, body, _) = get(
        &app,
        "/custom?endDate=2024-01-31&area=SE3&utm_source=x&startDate=2024-01-01&period=daily",
    )
    .await;
    assert!(body.contains(
        r#"<link rel="canonical" href="https://example.test/custom?period=daily&amp;area=SE3&amp;startDate=2024-01-01&amp;endDate=2024-01-31">"#
    ));
    assert!(body.contains(r#"<meta name="robots" content="noindex, follow">"#));
    let (_, body, _) = get(&app, "/custom").await;
    assert!(!body.contains("noindex"));
    assert!(body.contains(r##"data-share-from="#custom-permalink""##));
}

/// Edge cases where 2.x must answer like 1.x did
#[tokio::test]
async fn api_v1_compat_edge_cases() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm()).to_string();
    let json = |b: &str| serde_json::from_str::<Value>(b).unwrap();

    // Repeated parameter: first value wins (URLSearchParams.get)
    let (s, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=total&period=nope&area=SE1&startDate={d}&endDate={d}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(json(&body)["data"][0]["time"].is_null());

    // Lower case and padded values are normalised, RFC 3339 dates accepted
    let (s, body, _) = get(
        &app,
        &format!(
            "/api/v2/spot?period=%20Daily%20&area=%20se1&startDate={d}T00:00:00&endDate={d}&interval=pt15m&currency=sek"
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["data"].as_array().unwrap().len(), 1);

    // Empty currency means no conversion
    let (_, body, _) = get(
        &app,
        &format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}&currency="),
    )
    .await;
    assert_eq!(json(&body)["data"][0]["price"], 50.0);

    // Unknown or missing area: an error like an unknown currency, not empty data
    for area in ["area=SE5&", "area=XX&", "area=&", ""] {
        let (s, body, _) = get(
            &app,
            &format!("/api/v2/spot?period=hourly&{area}startDate={d}&endDate={d}"),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{area}");
        assert_eq!(json(&body)["status"], "error");
        assert_eq!(json(&body)["details"], "Unknown area");
    }
    // Every area name stored by 1.x is still accepted, in any case
    for area in ["de-lu", "No5", "SE4", "dk1"] {
        let (s, body, _) = get(
            &app,
            &format!("/api/v2/spot?period=hourly&area={area}&startDate={d}&endDate={d}"),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{area}: {body}");
    }

    // hass: toFixed accepted up to 100 decimals
    let (s, body, _) = get(&app, "/api/v2/hass?area=SE1&currency=EUR&decimals=25").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body)["min"]
            .as_str()
            .unwrap()
            .split('.')
            .nth(1)
            .unwrap()
            .len(),
        25
    );
    let (s, _, _) = get(&app, "/api/v2/hass?area=SE1&currency=EUR&decimals=101").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = get(&app, "/api/v2/hass?area=SE1&currency=EUR&decimals=-1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // hass: parseFloat/parseInt prefixes, empty values fall back to defaults
    let (s, body, _) = get(
        &app,
        "/api/v2/hass?area=se1&currency=sek&multiplier=&extra=&factor=1,25&decimals=3.9",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // factor "1,25" -> 1, decimals "3.9" -> 3: 50 EUR/MWh * 10 = 0.500 SEK/kWh
    assert_eq!(json(&body)["min"], "0.500");
    let (s, _, _) = get(&app, "/api/v2/hass?area=SE1&currency=SEK&factor=abc").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // hass: öre as generated by the 1.x Home Assistant page for Swedish visitors
    let (_, body, _) = get(&app, "/api/v2/hass?area=SE1&currency=%C3%B6re&decimals=1").await;
    assert_eq!(json(&body)["min"], "50.0");

    // hass: unknown area is an error, not empty data
    let (s, body, _) = get(&app, "/api/v2/hass?area=SE5&currency=SEK").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["details"], "Unknown area");
}

#[tokio::test]
async fn api_attribution_and_range_limits() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm());
    let iso = |d: jiff::civil::Date| d.to_string();

    // Source is always given, the conversion note only when converted
    let (_, body, _) = get(
        &app,
        &format!(
            "/api/v2/spot?period=total&area=SE1&startDate={0}&endDate={0}",
            iso(d)
        ),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["source"].as_str().unwrap().contains("ENTSO-E"));
    assert!(v.get("note").is_none());
    let (_, body, _) = get(
        &app,
        &format!(
            "/api/v2/spot?period=total&area=SE1&startDate={0}&endDate={0}&currency=SEK",
            iso(d)
        ),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["note"].as_str().unwrap().contains("ECB"));
    let (_, body, _) = get(&app, "/api/v2/hass?area=SE1&currency=SEK").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["source"].as_str().unwrap().contains("ENTSO-E"));
    let (_, body, _) = get(&app, "/api/v2/flows").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["license"], "CC-BY-4.0");

    // Raw intervals: 31 days ok, 32 days refused
    let ok = format!(
        "/api/v2/spot?period=hourly&area=SE1&startDate={}&endDate={}",
        iso(crate::timeutil::add_days(d, -30)),
        iso(d)
    );
    assert_eq!(get(&app, &ok).await.0, StatusCode::OK);
    let (s, body, _) = get(
        &app,
        &format!(
            "/api/v2/spot?period=hourly&area=SE1&startDate={}&endDate={}",
            iso(crate::timeutil::add_days(d, -31)),
            iso(d)
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(body.contains("Date range too long"));
    // Daily: one year ok, more refused; monthly not limited
    let span = |p: &str, days: i64| {
        format!(
            "/api/v2/spot?period={p}&area=SE1&startDate={}&endDate={}",
            iso(crate::timeutil::add_days(d, -days)),
            iso(d)
        )
    };
    assert_eq!(get(&app, &span("daily", 365)).await.0, StatusCode::OK);
    assert_eq!(
        get(&app, &span("daily", 366)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(get(&app, &span("monthly", 2000)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn grouped_split_at_current_group_matches_unsplit() {
    use crate::price::{group, select_rows, Grouping, IntervalMode};
    let app = test_app();
    let tz = crate::timeutil::stockholm();
    // Hourly history for the last ~400 days, so every calendar grouping crosses "now"
    let (now_start, _) = day_range(&tz, crate::timeutil::add_days(today(&tz), -1));
    let from = now_start - 400 * 86_400_000;
    let rows: Vec<_> = (0..400 * 24)
        .map(|i| (from + i * 3_600_000, "PT60M".to_string(), (i % 97) as f64))
        .collect();
    queries::upsert_spot(&mut app.db.conn().unwrap(), "sv", "SE1", &rows).unwrap();
    let to = day_range(&tz, crate::timeutil::add_days(today(&tz), 1)).1;
    let mode = IntervalMode::Prefer("PT60M".into());
    let all = queries::spot_rows(&app.db.conn().unwrap(), "SE1", from, to).unwrap();
    for g in [
        Grouping::Daily,
        Grouping::Weekly,
        Grouping::Monthly,
        Grouping::Yearly,
    ] {
        let expected = group(&select_rows(&all, &mode, &tz), g, &tz);
        let got = super::data::spot_grouped(&app, "SE1", from, to, g, &mode, tz.clone(), None)
            .await
            .unwrap();
        assert_eq!(*got, expected, "{g:?}");
    }
}

#[tokio::test]
async fn http_stats_per_route() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm()).to_string();
    let (s, _, _) = get(
        &app,
        &format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Bad parameters are answered with 400
    get(&app, "/api/v2/spot?period=bogus&area=SE1").await;
    get(&app, "/healthz").await;
    get(&app, "/no/such/page/here").await;
    get(&app, "/robots.txt").await;
    let (s, body, _) = get(&app, "/api/v2/status").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    let routes = &v["http"]["routes"];
    assert_eq!(routes["/api/v2/spot"]["requests"], 2, "{routes}");
    assert_eq!(routes["/api/v2/spot"]["4xx"], 1, "{routes}");
    assert_eq!(routes["/healthz"]["requests"], 1, "{routes}");
    assert_eq!(routes["not found"]["4xx"], 1, "{routes}");
    assert!(routes["/api/v2/spot"]["p95_ms"].is_u64(), "{routes}");
    // The status request itself is counted once its response is done
    assert!(routes.get("/api/v2/status").is_none());
    assert_eq!(v["http"]["total"]["requests"], 5);
    assert_eq!(routes["/robots.txt"]["requests"], 1, "{routes}");
    get(&app, "/manifest.json").await;
    assert_eq!(app.http_stats.to_json()["routes"]["static"]["requests"], 1);
}

#[tokio::test]
async fn translated_pages_have_no_missing_keys() {
    let app = test_app();
    for lang in crate::countries::LANGUAGES {
        for page in ["help", "api", "homeassistant", "custom"] {
            let (s, body, _) = get(&app, &format!("/{page}?lang={lang}")).await;
            assert_eq!(s, StatusCode::OK);
            assert!(!body.contains("pages."), "{page} {lang} shows a raw key");
            assert!(
                !body.contains("&lt;i&gt;"),
                "{page} {lang} has escaped markup"
            );
        }
    }
    let (_, body, _) = get(&app, "/help?lang=sv").await;
    assert!(body.contains("<i>Faktiskt timpris"), "{body}");
    let (_, body, _) = get(&app, "/custom?lang=de").await;
    assert!(body.contains("<title>") && body.contains("Eigener Zeitraum"));
}

#[tokio::test]
async fn pages_send_nonce_csp() {
    let app = test_app();
    let (s, body, headers) = get(&app, "/sv/SE1").await;
    assert_eq!(s, StatusCode::OK);
    let csp = headers["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    let nonce = csp
        .split("'nonce-")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .unwrap();
    assert!(nonce.len() >= 32, "{csp}");
    assert!(csp.contains("'strict-dynamic'") && csp.contains("object-src 'none'"));
    // Every executable script carries the nonce; only JSON data blocks are inline
    for tag in body.split("<script").skip(1) {
        let tag = tag.split('>').next().unwrap();
        assert!(
            tag.contains(&format!("nonce=\"{nonce}\"")) || tag.contains("application/"),
            "script without nonce: {tag}"
        );
    }
    assert!(!body.contains(" onclick=") && !body.contains(" onload="));
    // A new nonce per response
    let (_, _, h2) = get(&app, "/sv/SE1").await;
    assert_ne!(
        h2["content-security-policy"],
        headers["content-security-policy"]
    );
    // Not on the API
    let (_, _, h) = get(&app, "/api/v2/status").await;
    assert!(h.get("content-security-policy").is_none());
}

/// The seven-segment font of the big price: self-hosted, linked by content hash from the pages
/// that show it, cached for good
#[tokio::test]
async fn digits_font_is_self_hosted_and_versioned() {
    let app = test_app();
    let url = super::asset_url("assets/fonts/spotweb-digits.woff2");
    assert!(url.contains("?v="), "{url}");
    for page in ["/sv/SE1", "/sv"] {
        let (s, body, _) = get(&app, page).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains(&format!(
                r#"<link rel="preload" href="{url}" as="font" type="font/woff2" crossorigin>"#
            )),
            "{page}"
        );
        assert!(body.contains(&format!(r#"src: url("{url}") format("woff2")"#)));
        assert!(body.contains("font-display: swap"));
        assert!(body.contains(r#"class="price-big""#));
    }
    // Only where the big price is shown
    let (_, body, _) = get(&app, "/help").await;
    assert!(!body.contains("spotweb-digits"));
    let (s, body, h) = get(&app, &url).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "font/woff2");
    assert_eq!(h["cache-control"], "public, max-age=31536000, immutable");
    assert!(body.len() < 8 * 1024, "subset font is {} bytes", body.len());
    assert!(super::is_static("assets/fonts/spotweb-digits.LICENSE.txt"));
}

/// Language versions, titles, descriptions and structured data
#[tokio::test]
async fn search_engine_metadata() {
    let app = test_app();
    let ld = |body: &str| -> Value {
        let s = body
            .split(r#"<script type="application/ld+json">"#)
            .nth(1)
            .unwrap();
        serde_json::from_str(s.split("</script>").next().unwrap()).unwrap()
    };

    // Swedish zone page: hreflang for every language, Swedish on the plain url
    let (_, body, _) = get(&app, "/sv/SE1").await;
    assert!(body.contains(r#"<html lang="sv">"#));
    assert!(
        body.contains(r#"<link rel="alternate" hreflang="sv" href="https://example.test/sv/SE1">"#)
    );
    assert!(body.contains(
        r#"<link rel="alternate" hreflang="da" href="https://example.test/sv/SE1?lang=dk">"#
    ));
    assert!(body.contains(
        r#"<link rel="alternate" hreflang="x-default" href="https://example.test/sv/SE1">"#
    ));
    assert!(body
        .contains("<title>Elpris SE1 (Norra Sverige) idag och imorgon - Elpriset just nu</title>"));
    assert!(body
        .contains(r#"<meta name="description" content="Spotpris SE1 Norra Sverige idag: medel "#));
    assert!(body.contains("<h1>SE1 - Norra Sverige</h1>"));
    let v = ld(&body);
    let graph = v["@graph"].as_array().unwrap();
    assert_eq!(v["@context"], "https://schema.org");
    assert_eq!(graph[1]["@type"], "WebPage");
    assert_eq!(graph[1]["url"], "https://example.test/sv/SE1");
    assert_eq!(graph[1]["inLanguage"], "sv");
    let ds = graph.iter().find(|n| n["@type"] == "Dataset").unwrap();
    // Google Search Console warns about datasets without a creator
    for role in ["creator", "publisher"] {
        assert_eq!(ds[role]["@type"], "Organization");
        assert_eq!(ds[role]["url"], "https://example.test/");
        assert!(!ds[role]["name"].as_str().unwrap().is_empty());
    }
    let today = &ds["variableMeasured"][0];
    assert_eq!(today["unitText"], "SEK/kWh");
    assert!(today["value"].is_number());
    assert!(today["minValue"].as_f64() <= today["value"].as_f64());
    assert!(ds["distribution"][0]["contentUrl"]
        .as_str()
        .unwrap()
        .ends_with("/api/v2/hass?area=SE1&currency=SEK"));

    // Danish version of the same page
    let (_, body, _) = get(&app, "/sv/SE1?lang=dk").await;
    assert!(body.contains(r#"<html lang="da">"#));
    assert_eq!(ld(&body)["@graph"][1]["inLanguage"], "da");

    // Start page follows the browser and is the x-default
    let (_, body, _) = get(&app, "/").await;
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/">"#));
    assert!(body
        .contains(r#"<link rel="alternate" hreflang="en" href="https://example.test/?lang=en">"#));
    assert!(body
        .contains(r#"<link rel="alternate" hreflang="x-default" href="https://example.test/">"#));

    // Country page has a heading of its own and prices per zone in the description
    let (_, body, _) = get(&app, "/sv/").await;
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/sv">"#));
    assert!(body.contains(r#"<h1 class="h2 page-title">Elpris i Sverige idag och imorgon</h1>"#));
    assert!(body.contains("medel per elområde: SE1 "));

    // Help, Home Assistant and the custom form are translated: one url per language
    let (_, body, _) = get(&app, "/help?lang=sv").await;
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/help?lang=sv">"#));
    assert!(body.contains(
        r#"<link rel="alternate" hreflang="fi" href="https://example.test/help?lang=fi">"#
    ));
    assert!(body.contains(
        r#"<link rel="alternate" hreflang="x-default" href="https://example.test/help">"#
    ));
    assert!(body.contains("<title>Hjälp - spotpris, skatter, installera appen och öppet API - Elpriset just nu</title>"));
    assert_eq!(ld(&body)["@graph"][1]["inLanguage"], "sv");
    let (_, body, _) = get(&app, "/homeassistant?lang=de").await;
    assert!(
        body.contains(r#"<meta name="description" content="Strom-Spotpreise in Home Assistant"#)
    );
    // A filled in custom form is one url, kept out of the index
    let (_, body, _) = get(&app, "/custom?lang=fi&area=SE3&period=daily").await;
    assert!(body.contains(r#"<meta name="robots" content="noindex, follow">"#));
    assert!(
        body.contains(
            r#"<link rel="canonical" href="https://example.test/custom?period=daily&amp;area=SE3">"#
        ),
        "{body}"
    );
    assert!(!body.contains("hreflang"));
    let (_, body, _) = get(&app, "/sitemap.xml").await;
    assert!(body.contains("<loc>https://example.test/homeassistant?lang=no</loc>"));

    // 404 is kept out of the index
    let (_, body, _) = get(&app, "/xx").await;
    assert!(body.contains(r#"<meta name="robots" content="noindex, follow">"#));
    assert!(!body.contains("canonical"));

    // llms.txt lists the API and every zone
    let (s, body, h) = get(&app, "/llms.txt").await;
    assert_eq!(s, StatusCode::OK);
    assert!(h["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain"));
    assert!(body.starts_with("# Electricity price right now\n\n> "));
    assert!(body.contains("https://example.test/api/v2/spot?period=daily&area=SE3"));
    assert!(body.contains("(https://example.test/sv/SE1)"));
    assert!(body.contains("(https://example.test/pt/PT)"));
}

#[tokio::test]
async fn slow_request_times_out_with_503_and_counts_as_5xx() {
    let app = test_app();
    let state = super::WebState {
        env: std::sync::Arc::new(super::template_env(&app)),
        app: app.clone(),
    };
    let slow = axum::Router::new().route(
        "/slow",
        axum::routing::get(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            "done"
        }),
    );
    let res = super::layers(slow, state, std::time::Duration::from_millis(20))
        .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let stats = app.http_stats.to_json();
    assert_eq!(stats["routes"]["/slow"]["5xx"], 1, "{stats}");
}

#[tokio::test]
async fn webpulse_script_only_when_configured() {
    let app = test_app();
    let (_, body, _) = get(&app, "/sv/SE1").await;
    assert!(!body.contains("webpulseanalytics"), "{body}");

    let mut cfg = app.cfg.clone();
    cfg.webpulse_id = Some("abc123".into());
    let app = App::new(Db::open_memory(), cfg).unwrap();
    let mut er = BTreeMap::new();
    er.insert("SEK".to_string(), 10.0);
    queries::insert_exchange_rates(&mut app.db.conn().unwrap(), "2024-01-01", 1, &er).unwrap();
    let (s, body, headers) = get(&app, "/sv/SE1").await;
    assert_eq!(s, StatusCode::OK);
    let nonce = headers["content-security-policy"]
        .to_str()
        .unwrap()
        .split("'nonce-")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .unwrap()
        .to_string();
    let tag = format!(
        "<script async src=\"https://track.webpulseanalytics.com/client/abc123\" \
         type=\"module\" nonce=\"{nonce}\">"
    );
    assert!(body.contains(&tag), "{body}");
}

#[tokio::test]
async fn api_rate_limit_answers_429_and_is_counted() {
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    let mut app = test_app();
    let inner = std::sync::Arc::get_mut(&mut app.0).unwrap();
    inner.api_rate_limiter = Some(super::ratelimit::RateLimiter::new(
        2,
        super::ratelimit::parse_trusted_proxies("127.0.0.1").unwrap(),
    ));
    let send = |peer: &str, uri: &str, xff: Option<&str>| {
        let mut req = Request::builder().uri(uri);
        if let Some(x) = xff {
            req = req.header("x-forwarded-for", x);
        }
        let mut req = req.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        super::router(app.clone()).oneshot(req)
    };
    for _ in 0..2 {
        let res = send("192.0.2.1:1000", "/api/v2/status", None)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
    let res = send("192.0.2.1:1001", "/api/v2/status", None)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.headers()["retry-after"], "30");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], "error");
    // Pages are not limited
    let res = send("192.0.2.1:1002", "/robots.txt", None).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    // X-Forwarded-For from an untrusted peer is ignored
    let res = send("192.0.2.1:1003", "/api/v2/status", Some("198.51.100.7"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    // Behind the trusted proxy every client has its own bucket
    for client in ["198.51.100.7", "198.51.100.7", "198.51.100.8"] {
        let res = send("127.0.0.1:2000", "/api/v2/status", Some(client))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{client}");
    }
    let res = send("127.0.0.1:2000", "/api/v2/status", Some("198.51.100.7"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);

    let stats = app.http_stats.to_json();
    let status = &stats["routes"]["/api/v2/status"];
    assert_eq!(status["requests"], 8, "{stats}");
    assert_eq!(status["4xx"], 3, "{stats}");
    assert_eq!(status["429"], 3, "{stats}");
}

#[tokio::test]
async fn panicking_handler_answers_500() {
    let app = test_app();
    let state = super::WebState {
        env: std::sync::Arc::new(super::template_env(&app)),
        app,
    };
    let r = axum::Router::new().route(
        "/boom",
        axum::routing::get(|| async {
            if true {
                panic!("boom");
            }
            "unreachable"
        }),
    );
    let res = super::layers(r, state, super::REQUEST_TIMEOUT)
        .oneshot(Request::builder().uri("/boom").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // The usual headers are still there
    assert!(res.headers().contains_key("x-content-type-options"));
}

#[tokio::test]
async fn reservoirs_api_and_card() {
    let app = test_app();
    {
        let mut c = app.db.conn().unwrap();
        // Weeks 44-46 of 2024 and 2025 for SE1 and SE2 (Monday 00:00 CET = Sunday 23:00 UTC)
        let week = 7 * 24 * 3_600_000i64;
        for (year, start, base) in [
            (2024, 1_730_070_000_000i64, 10_000.0),
            (2025, 1_761_519_600_000i64, 12_000.0),
        ] {
            for i in 0..3 {
                let p = start + i * week;
                assert_eq!(crate::reservoir::iso_week(p).unwrap().0, year);
                queries::upsert_reservoir(&mut c, "SE1", &[(p, base + i as f64 * 100.0)]).unwrap();
                queries::upsert_reservoir(&mut c, "SE2", &[(p, 2.0 * base)]).unwrap();
            }
        }
    }
    let (s, body, _) = get(&app, "/api/v2/reservoirs?area=se1").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["area"], "SE1");
    assert_eq!(v["data"]["year"], 2025);
    assert_eq!(v["data"]["latest"], 12.2);
    assert_eq!(v["data"]["change"], 0.1);
    assert_eq!(v["data"]["last_year"], 10.2);
    assert_eq!(v["data"]["years"], 1);
    // The country is the sum of its zones that report
    let (_, body, _) = get(&app, "/api/v2/reservoirs?country=sv").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"]["latest"], 36.2);
    let (_, body, _) = get(&app, "/api/v2/reservoirs?area=SE9").await;
    assert!(body.contains("Unknown area"), "{body}");
    // Cards on the pages of zones with data only
    let (_, page, _) = get(&app, "/sv/SE1").await;
    assert!(page.contains(r#"data-chart="reservoir""#));
    let (_, page, _) = get(&app, "/sv/SE3").await;
    assert!(!page.contains(r#"data-chart="reservoir""#));
}

#[tokio::test]
async fn forecast_api_and_card() {
    let app = test_app();
    // No forecasts: no card, an empty list
    let (_, page, _) = get(&app, "/sv/SE1").await;
    assert!(!page.contains(r#"data-chart="forecast""#));
    let (s, body, _) = get(&app, "/api/v2/forecast?area=SE1").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"].as_array().unwrap().len(), 0);

    // Tomorrow: load 1000-1230 MW, onshore wind 400 MW, solar 0 (prices rise during the day)
    let tz = crate::timeutil::stockholm();
    let tomorrow = crate::timeutil::add_days(today(&tz), 1);
    let (start, end) = day_range(&tz, tomorrow);
    let mut rows = vec![];
    let mut t = start;
    let mut i = 0.0;
    while t <= end {
        rows.push(("load", t, "PT60M".to_string(), 1000.0 + 10.0 * i));
        rows.push(("wind_onshore", t, "PT60M".to_string(), 400.0));
        rows.push(("solar", t, "PT60M".to_string(), 0.0));
        t += 3_600_000;
        i += 1.0;
    }
    queries::upsert_forecast(&mut app.db.conn().unwrap(), "SE1", &rows).unwrap();
    // As after the forecast job
    app.cache.invalidate("forecast");

    let (s, body, _) = get(&app, "/api/v2/forecast?area=se1").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["area"], "SE1");
    let d = &v["data"][0];
    assert_eq!(d["day"], tomorrow.to_string());
    assert_eq!(d["complete"], true);
    assert_eq!(d["hours"][0]["residual"], 600.0);
    assert_eq!(d["hours"][0]["start"], start);
    assert!(d["hours"][0]["price"].is_number());
    assert_eq!(d["wind"], 400.0);
    // Residual load and price both rise through the day
    assert_eq!(d["price_correlation"], 1.0);
    let (_, body, _) = get(&app, &format!("/api/v2/forecast?area=SE1&date={tomorrow}")).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"][0]["day"], tomorrow.to_string());
    let (s, _, _) = get(&app, "/api/v2/forecast?area=SE1&date=2099-01-01").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = get(&app, "/api/v2/forecast?area=XX").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Only tomorrow's load is known, but today has a residual load: the card shows today
    let today_start = day_range(&tz, today(&tz)).0;
    let rows: Vec<_> = (0..24)
        .flat_map(|h| {
            let t = today_start + h * 3_600_000;
            [
                ("load", t, "PT60M".to_string(), 900.0),
                ("wind_onshore", t, "PT60M".to_string(), 100.0),
            ]
        })
        .collect();
    queries::upsert_forecast(&mut app.db.conn().unwrap(), "SE1", &rows).unwrap();
    app.db
        .conn()
        .unwrap()
        .execute(
            "DELETE FROM forecast WHERE kind <> 'load' AND period >= ?1",
            [start],
        )
        .unwrap();
    app.cache.invalidate("forecast");
    let (_, page, _) = get(&app, "/sv/SE1").await;
    assert!(
        page.contains("Prognos för idag"),
        "today until tomorrow's wind and solar"
    );
    let wind: Vec<_> = (0..24)
        .map(|h| {
            (
                "wind_onshore",
                start + h * 3_600_000,
                "PT60M".to_string(),
                400.0,
            )
        })
        .collect();
    queries::upsert_forecast(&mut app.db.conn().unwrap(), "SE1", &wind).unwrap();
    app.cache.invalidate("forecast");

    // The card shows tomorrow
    let (_, page, _) = get(&app, "/sv/SE1").await;
    assert!(page.contains(r#"data-chart="forecast""#));
    assert!(page.contains("Prognos för imorgon"), "card title");
    assert!(page.contains("Priset följer residuallasten"));
    let (_, page, _) = get(&app, "/sv/SE2").await;
    assert!(!page.contains(r#"data-chart="forecast""#));
}

#[tokio::test]
async fn map_preview_image() {
    let app = test_app();
    let (s, _, h) = get(&app, "/og/map.png?lang=sv&view=europe").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "image/png");
    assert!(h["cache-control"].to_str().unwrap().contains("max-age=300"));
    // The start page points link previews at it, in the view of the link
    let (_, page, _) = get(&app, "/?lang=sv&view=europe").await;
    assert!(
        page.contains("/og/map.png?lang=sv&amp;view=europe&amp;t=")
            || page.contains("/og/map.png?lang=sv&view=europe&t="),
        "og:image"
    );
    assert!(page.contains(r#"<meta name="twitter:card" content="summary_large_image">"#));
    // Other pages keep the site's preview image
    let (_, page, _) = get(&app, "/sv/SE3?lang=sv").await;
    assert!(page.contains("/img/og-image.png") && !page.contains("/og/map.png"));
}

#[tokio::test]
async fn nuclear_card() {
    let app = test_app();
    {
        let mut c = app.db.conn().unwrap();
        let year = jiff::Timestamp::now()
            .to_zoned_datetime(crate::timeutil::stockholm())
            .year() as i64;
        // Last year's value is used until this year's is published
        queries::upsert_installed(
            &mut c,
            "SE3",
            year - 1,
            &[("B14".into(), 6900.0), ("B19".into(), 8000.0)],
        )
        .unwrap();
        let now = crate::timeutil::now_ms();
        // Generation is stored per zone id
        let period = now - now.rem_euclid(900_000) - 900_000;
        for (psr, v) in [("B14", 5400.0), ("B19", 2000.0)] {
            c.execute(
                "INSERT INTO generation (area, period, interval, psr, value)
                 VALUES ('BZN|SE3', ?1, 'PT15M', ?2, ?3)",
                rusqlite::params![period, psr, v],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO outage (mrid, ts, business_type, document_type, start_date, end_date, resource_name,
                country, psr_name, psr_nominal_power_unit, psr_nominal_power, psr_type)
             VALUES ('m1', 0, 'Planned maintenance', 'Generation unavailability', ?1, ?2, 'F3', 'sv',
                'Forsmark 3', 'MAW', 1200, 'Nuclear')",
            rusqlite::params![now - 3_600_000, now + 86_400_000],
        )
        .unwrap();
    }
    let (_, page, _) = get(&app, "/sv/SE3?lang=sv").await;
    assert!(page.contains("nuclear-card"), "no card");
    assert!(page.contains("<strong>5,7</strong> av 6,9 GW"), "available");
    assert!(page.contains("Forsmark 3"));
    assert!(page.contains("<strong>5,4 GW</strong>"), "production");
    // The country page too; no card where there is neither capacity nor outages
    let (_, page, _) = get(&app, "/sv?lang=sv").await;
    assert!(page.contains("nuclear-card"));
    let (_, page, _) = get(&app, "/no?lang=sv").await;
    assert!(!page.contains("nuclear-card"));

    // The same summary for the writer, with wind and solar against installed capacity
    let (s, body) = send(
        super::news_router(app.clone()),
        "GET",
        "/api/v2/local/zones?area=SE3",
        Some("test-token-0123456789"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let n = &v["nuclear"]["sv"];
    assert_eq!(n["installed"], 6900.0, "{v}");
    assert_eq!(n["available"], 5700.0);
    assert_eq!(n["production"], 5400.0);
    assert_eq!(n["units"][0]["name"], "Forsmark 3");
    let z = &v["data"][0];
    assert_eq!(z["installed"]["by_type_mw"]["wind"], 8000.0);
    assert_eq!(z["utilization"]["wind"]["pct"], 25.0);
    assert!(z["utilization"]["solar"].is_null());
    let (_, body) = send(
        super::news_router(app.clone()),
        "GET",
        "/api/v2/local/zones?country=no",
        Some("test-token-0123456789"),
        "",
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["nuclear"], json!({}));
}

#[tokio::test]
async fn local_outlook() {
    use crate::db::queries::PlanKind;
    let app = test_app();
    let tz = crate::timeutil::market_tz();
    let date = crate::timeutil::add_days(today(&tz), 1);
    let (start, last) = day_range(&tz, date);
    {
        let mut c = app.db.conn().unwrap();
        let year = i64::from(today(&tz).year());
        let installed = [("B14".to_string(), 7000.0), ("B19".into(), 4000.0)];
        queries::upsert_installed(&mut c, "SE3", year - 1, &installed).unwrap();
        let o = queries::NewOutage {
            mrid: "DOC1".into(),
            revision: Some(1),
            doc_status: Some("A05".into()),
            area: Some("SE3".into()),
            start_date: Some(start),
            end_date: Some(last + 1),
            psr_name: Some("Forsmark 3".into()),
            psr_type: Some("Nuclear".into()),
            psr_nominal_power: Some(1200.0),
            availability: vec![(start, last + 1, 200.0)],
            ..Default::default()
        };
        queries::replace_outages(&mut c, "sv", &[o], start).unwrap();
        let hours: Vec<_> = (start..last)
            .step_by(3_600_000)
            .map(|t| (t, "PT60M".to_string(), 900.0))
            .collect();
        queries::upsert_plan(&mut c, PlanKind::Schedule, "SE3", "FI", &hours).unwrap();
        queries::upsert_plan(&mut c, PlanKind::Capacity, "SE3", "FI", &hours).unwrap();
    }
    let get_local = |path: &'static str| {
        let router = super::news_router(app.clone());
        async move {
            let (s, body) = send(router, "GET", path, Some("test-token-0123456789"), "").await;
            (s, serde_json::from_str::<Value>(&body).unwrap())
        }
    };
    let (s, v) = get_local("/api/v2/local/outlook?area=SE3").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["day"], date.to_string());
    let z = &v["data"][0];
    let nuclear = &z["capacity"]["by_type"]["nuclear"];
    assert_eq!(nuclear["available_mw"], 6000.0, "{v}");
    assert_eq!(nuclear["change_mw"], -1000.0);
    assert_eq!(z["capacity"]["by_type"]["wind"]["available_pct"], 100.0);
    let fi = &z["planned_flows"]["by_neighbour"]["FI"];
    assert_eq!(fi["net_export_mw"], 900.0);
    assert_eq!(fi["complete"], true);
    assert_eq!(fi["export_capacity_mw"], 900.0);
    assert!(fi["import_capacity_mw"].is_null());
    let missing = z["planned_flows"]["missing"].as_array().unwrap();
    assert!(missing.contains(&json!("SE4")) && !missing.contains(&json!("FI")));

    // Every zone, also those without data
    let (s, v) = get_local("/api/v2/local/outlook").await;
    assert_eq!(s, StatusCode::OK);
    let no2 = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|z| z["area"] == "NO2")
        .unwrap();
    assert!(no2["capacity"].is_null() && no2["planned_flows"].is_null());
    let (s, _) = get_local("/api/v2/local/outlook?day=tomorrow").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn local_year() {
    let app = test_app();
    let get_local = |path: &'static str| {
        let router = super::news_router(app.clone());
        async move {
            let (s, body) = send(router, "GET", path, Some("test-token-0123456789"), "").await;
            (s, serde_json::from_str::<Value>(&body).unwrap())
        }
    };
    // SE1 has prices for yesterday, today and tomorrow; today is in this year
    let (s, v) = get_local("/api/v2/local/year?area=SE1").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let this_year = today(&crate::timeutil::market_tz()).year();
    assert_eq!(v["year"], this_year);
    assert_eq!(v["unit"], "EUR/MWh");
    let z = &v["data"][0];
    assert_eq!((&z["area"], &z["country"]), (&json!("SE1"), &json!("sv")));
    assert!(z["days"].as_u64().unwrap() >= 1, "{z}");
    assert!(z["avg"].as_f64().is_some() && z["priciest_day"]["avg"].as_f64().is_some());
    assert!(!z["months"].as_array().unwrap().is_empty());
    assert_eq!(z["negative_days"], 0);
    assert_eq!(v["overview"]["cheapest"]["area"], "SE1");
    // Zones without prices are left out
    let (_, v) = get_local("/api/v2/local/year").await;
    assert_eq!(v["overview"]["zones"], 1);
    for bad in [
        "/api/v2/local/year?year=1999",
        "/api/v2/local/year?year=9999",
        "/api/v2/local/year?year=this",
        "/api/v2/local/year?area=XX",
    ] {
        let (s, _) = get_local(bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Not on the public port
    let (s, _, _) = get(&app, "/api/v2/local/year").await;
    assert_ne!(s, StatusCode::OK);
}

#[tokio::test]
async fn local_transmission() {
    use crate::db::queries::PlanKind;
    use crate::transmission::Notice;
    const H: i64 = crate::timeutil::HOUR_MS;
    let app = test_app();
    let tz = crate::timeutil::market_tz();
    let date = crate::timeutil::add_days(today(&tz), 1);
    // Tomorrow in market time, 23 or 25 hours when the clocks change
    let (d0, last) = crate::timeutil::day_range(&tz, date);
    let len = (last + 1 - d0) / H;
    let notice = |mrid: &str, asset: Option<&str>, blocks: &[(i64, i64, f64)]| Notice {
        mrid: mrid.into(),
        revision: Some(3),
        active: true,
        business_type: Some("A53".into()),
        published: Some(d0 - 30 * H),
        start: blocks[0].0,
        end: blocks.last().unwrap().1,
        asset: asset.map(str::to_string),
        asset_type: asset.map(|_| "B21".into()),
        availability: blocks.to_vec(),
        ..Default::default()
    };
    let day = 24 * H;
    {
        let mut c = app.db.conn().unwrap();
        let export = [
            // Down to nothing for seven hours tomorrow
            notice(
                "T1",
                Some("Line 1"),
                &[
                    (d0 + 6 * H, d0 + 7 * H, 1444.0),
                    (d0 + 7 * H, d0 + 14 * H, 0.0),
                    (d0 + 14 * H, d0 + 16 * H, 1444.0),
                ],
            ),
            // All of tomorrow at 1 000 MW, without a name
            notice("T2", None, &[(d0 - 5 * day, d0 + 3 * day, 1000.0)]),
            // The same line again on two days next week, an unplanned outage after that
            notice(
                "T3",
                Some("Line 1"),
                &[(d0 + 5 * day, d0 + 5 * day + 10 * H, 1444.0)],
            ),
            notice(
                "T4",
                Some("Line 1"),
                &[(d0 + 6 * day, d0 + 6 * day + 10 * H, 500.0)],
            ),
            Notice {
                business_type: Some("A54".into()),
                asset_type: Some("B22".into()),
                ..notice("T5", Some("Cable 1"), &[(d0 + 8 * day, d0 + 9 * day, 0.0)])
            },
            // Too far ahead to be listed, and one that ended a month ago at 1 500 MW
            notice("T6", None, &[(d0 + 20 * day, d0 + 21 * day, 0.0)]),
            notice("T7", None, &[(d0 - 31 * day, d0 - 30 * day, 1500.0)]),
            // A cancelled one is not stored
            Notice {
                active: false,
                ..notice("T8", None, &[(d0, d0 + day, 1.0)])
            },
            // An older revision of T2 that paging returned as well
            Notice {
                revision: Some(2),
                ..notice("T2", None, &[(d0, d0 + day, 9999.0)])
            },
            // A transformer that has been at 1 200 MW for ten days and goes to nothing in two
            notice(
                "T10",
                Some("Trafo 1"),
                &[
                    (d0 - 10 * day, d0 + 2 * day, 1200.0),
                    (d0 + 2 * day, d0 + 4 * day, 0.0),
                ],
            ),
            // A placeholder and no capacity
            notice("T11", Some("Line 9"), &[(d0, d0 + day, 9_999_699.0)]),
        ];
        assert_eq!(
            queries::replace_transmission(&mut c, "NO2", "DE-LU", d0 - 2 * day, &export, 1)
                .unwrap(),
            9
        );
        // The most that has flowed out of NO2 on this border in the last year, and before it
        let flows = [
            (d0 - 400 * day, "PT60M".to_string(), 2000.0),
            (d0 - 100 * day, "PT60M".to_string(), 1600.0),
            (d0 - 3 * day, "PT15M".to_string(), 900.0),
        ];
        queries::upsert_flows(&mut c, "NO2", "DE-LU", &flows).unwrap();
        // The other direction only has something later
        let import = [notice("T9", None, &[(d0 + 2 * day, d0 + 3 * day, 700.0)])];
        queries::replace_transmission(&mut c, "DE-LU", "NO2", d0 - 2 * day, &import, 1).unwrap();
        // The market schedules 500 MW out of NO2 every hour tomorrow, also while T1 says 0
        let rows: Vec<(i64, String, f64)> = (0..len)
            .map(|h| (d0 + h * H, "PT60M".to_string(), 500.0))
            .collect();
        queries::upsert_plan(&mut c, PlanKind::Schedule, "NO2", "DE-LU", &rows).unwrap();
    }
    let get_local = |path: &'static str| {
        let router = super::news_router(app.clone());
        async move {
            let (s, body) = send(router, "GET", path, Some("test-token-0123456789"), "").await;
            (s, serde_json::from_str::<Value>(&body).unwrap())
        }
    };
    let (s, v) = get_local("/api/v2/local/transmission?area=NO2").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["day"], date.to_string());
    assert_eq!(v["unit"], "MW");
    assert!(v["source"].as_str().unwrap().contains("ENTSO-e"));
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
    let borders = v["data"][0]["borders"].as_array().unwrap();
    assert_eq!(borders.len(), 2, "{borders:?}");
    let b = &borders[0];
    assert_eq!(
        (&b["neighbour"], &b["direction"], &b["from"], &b["to"]),
        (
            &json!("DE-LU"),
            &json!("export"),
            &json!("NO2"),
            &json!("DE-LU")
        )
    );
    // The most any notice of the direction states, the one a month ago included and the
    // placeholder not, and the most that has flowed
    assert_eq!(b["highest_stated_mw"], 1500.0);
    assert_eq!(b["highest_flow_mw"], 1600.0);
    assert_eq!(b["reference_mw"], 1600.0);
    let d = &b["day"];
    // T2 covers the whole day, T1 takes it to 0 for seven hours
    assert_eq!(d["available_mw"], json!({ "min": 0.0, "max": 1000.0 }));
    assert_eq!(d["hours"], len as f64);
    assert_eq!(d["hours_at_min"], 7.0);
    assert_eq!(d["below_reference_mw"], 1600.0);
    // The day before T2 was the lowest, all day
    assert_eq!(
        d["prev_day"]["available_mw"],
        json!({ "min": 1000.0, "max": 1000.0 })
    );
    assert_eq!(d["change_mw"], -1000.0);
    assert_eq!(
        d["scheduled"],
        json!({ "hours": len, "max_mw": 500.0, "hours_above_available": 7 })
    );
    let notices = d["notices"].as_array().unwrap();
    let ids: Vec<&str> = notices.iter().map(|n| n["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["T1", "T2", "T10"]);
    let n = &notices[0];
    assert_eq!(n["id"], "T1");
    assert_eq!(n["type"], "planned");
    assert_eq!(n["asset"], "Line 1");
    assert_eq!(n["asset_type"], "AC line");
    assert_eq!(n["available_mw"], json!({ "min": 0.0, "max": 1444.0 }));
    assert_eq!(n["hours"], 10.0);
    assert_eq!(n["start"], d0 + 6 * H);
    // The other notice in the day, and over all its eight days
    assert_eq!(notices[1]["id"], "T2");
    assert_eq!(notices[1]["revision"], 3);
    assert!(notices[1]["asset"].is_null());
    assert_eq!(notices[1]["hours"], len as f64);
    assert_eq!(
        notices[1]["available_mw_whole_notice"],
        json!({ "min": 1000.0, "max": 1000.0 })
    );
    // The two weeks after. First the transformer, which is already out and states less later
    // on; T2 goes on too, but at the same level, so it is not listed
    let ahead = b["ahead"].as_array().unwrap();
    assert_eq!(ahead.len(), 3, "{ahead:?}");
    assert_eq!(ahead[0]["asset"], "Trafo 1");
    assert_eq!(ahead[0]["ongoing"], true);
    assert_eq!(
        ahead[0]["available_mw"],
        json!({ "min": 0.0, "max": 1200.0 })
    );
    assert_eq!(ahead[0]["lowest_from"], d0 + 2 * day);
    // Then the days of Line 1 as one work, and the cable
    assert_eq!(ahead[1]["asset"], "Line 1");
    assert_eq!(ahead[1]["ongoing"], false);
    assert_eq!(ahead[1]["notices"], 2);
    assert_eq!(ahead[1]["start"], d0 + 5 * day);
    assert_eq!(ahead[1]["end"], d0 + 6 * day + 10 * H);
    assert_eq!(
        ahead[1]["available_mw"],
        json!({ "min": 500.0, "max": 1444.0 })
    );
    assert_eq!(ahead[1]["lowest_from"], d0 + 6 * day);
    assert_eq!(ahead[2]["type"], "unplanned");
    assert_eq!(ahead[2]["asset_type"], "DC link");
    // Into NO2 nothing is out tomorrow, but something is on its way
    let b = &borders[1];
    assert_eq!(b["direction"], "import");
    assert_eq!(b["from"], "DE-LU");
    assert!(b["day"].is_null());
    // No flow has been measured in that direction, so the notice is all there is
    assert!(b["highest_flow_mw"].is_null());
    assert_eq!(b["reference_mw"], 700.0);
    assert_eq!(b["ahead"].as_array().unwrap().len(), 1);
    // The same border from the other side, where DE-LU imports from NO2
    let (_, v) = get_local("/api/v2/local/transmission?area=DE-LU").await;
    let borders = v["data"][0]["borders"].as_array().unwrap();
    let dirs: Vec<(&str, &str)> = borders
        .iter()
        .map(|b| {
            (
                b["neighbour"].as_str().unwrap(),
                b["direction"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(dirs, [("NO2", "export"), ("NO2", "import")]);
    assert_eq!(borders[1]["day"]["hours_at_min"], 7.0);
    // A zone without notices has no borders, and every zone is listed without a scope
    let (_, v) = get_local("/api/v2/local/transmission?area=SE3").await;
    assert_eq!(v["data"][0]["borders"], json!([]));
    let (_, v) = get_local("/api/v2/local/transmission").await;
    assert!(v["data"].as_array().unwrap().len() > 30);
    assert!(v["updated"].is_null());
    let (s, _) = get_local("/api/v2/local/transmission?day=tomorrow").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = get_local("/api/v2/local/transmission?area=XX").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Without the token there is nothing
    let router = super::news_router(app.clone());
    let (s, _) = send(router, "GET", "/api/v2/local/transmission", None, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn local_weather() {
    use crate::weather::Day;
    let app = test_app();
    let date = crate::timeutil::add_days(today(&crate::timeutil::market_tz()), 1);
    let day = |offset: i64, temp: f64, complete: bool| Day {
        date: crate::timeutil::add_days(date, offset),
        hours: if complete { 24 } else { 9 },
        complete,
        resolution: if offset > 2 { 6 } else { 1 },
        temp_avg: temp,
        temp_min: temp - 3.04,
        temp_max: temp + 2.96,
        wind_avg: Some(4.26),
        wind_max: Some(9.0),
        precipitation: (offset <= 2).then_some(1.24),
        cloud: Some(87.6),
    };
    {
        let mut c = app.db.conn().unwrap();
        // Ten days before, milder the further back; the coldest day of them four days ago
        let mut days: Vec<Day> = (-10..0).map(|o| day(o, -(o as f64), true)).collect();
        days[6].temp_avg = -9.5;
        // A day that was only partly stored does not count
        days[8] = day(-2, -30.0, false);
        days.extend([day(0, -8.26, true), day(1, -12.0, true), day(3, 2.0, false)]);
        queries::upsert_weather_days(&mut c, "SE3", &days, 1).unwrap();
        assert_eq!(queries::weather_days(&c, "SE3").unwrap(), days);
        // A shorter forecast takes away the days the longer one reached
        let last = crate::timeutil::add_days(date, 1).to_string();
        assert_eq!(
            queries::remove_weather_days_after(&c, "SE3", &last).unwrap(),
            1
        );
        queries::upsert_weather_days(&mut c, "SE3", &[day(3, 2.0, false)], 1).unwrap();
    }
    let get_local = |path: &'static str| {
        let router = super::news_router(app.clone());
        async move {
            let (s, body) = send(router, "GET", path, Some("test-token-0123456789"), "").await;
            (s, serde_json::from_str::<Value>(&body).unwrap())
        }
    };
    let (s, v) = get_local("/api/v2/local/weather?area=SE3").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["day"], date.to_string());
    assert_eq!(v["license"], "CC BY 4.0");
    assert!(v["source"].as_str().unwrap().contains("MET Norway"));
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
    let z = &v["data"][0];
    assert_eq!(z["forecast"], true);
    assert_eq!(z["points"][0]["name"], "Stockholm");
    assert_eq!(
        z["day"]["temperature_c"],
        json!({ "avg": -8.3, "min": -11.3, "max": -5.3 })
    );
    assert_eq!(z["day"]["wind_ms"], json!({ "avg": 4.3, "max": 9.0 }));
    assert_eq!(z["day"]["precipitation_mm"], 1.2);
    assert_eq!(z["day"]["cloud_pct"], 88.0);
    assert_eq!(z["day"]["resolution_hours"], 1);
    let h = &z["history"];
    // Nine complete days before it; the day before was 1.0
    assert_eq!(h["days"], 9);
    assert_eq!(
        h["prev_day"],
        json!({ "temperature_c": 1.0, "diff_c": -9.3 })
    );
    assert_eq!(h["prev_7_days"]["days"], 6);
    assert!(h["prev_30_days"].is_null(), "{h}");
    // As cold four days ago (-9.5), and as warm the day before
    assert_eq!(h["coldest_since"]["days"], 4);
    assert_eq!(h["coldest_since"]["temperature_c"], -9.5);
    assert_eq!(h["warmest_since"]["days"], 1);
    let ahead = z["ahead"].as_array().unwrap();
    assert_eq!(ahead.len(), 2);
    assert_eq!(ahead[0]["temperature_c"]["avg"], -12.0);
    assert_eq!(ahead[1]["complete"], false);
    assert_eq!(ahead[1]["resolution_hours"], 6);
    assert!(ahead[1]["precipitation_mm"].is_null());

    // The day after is the coldest of the history
    let path: &'static str = Box::leak(
        format!(
            "/api/v2/local/weather?area=se3&day={}",
            crate::timeutil::add_days(date, 1)
        )
        .into_boxed_str(),
    );
    let (_, v) = get_local(path).await;
    let h = &v["data"][0]["history"];
    assert_eq!(
        h["coldest_since"],
        json!({ "date": null, "days": 10, "record": true })
    );
    assert_eq!(h["prev_day"]["diff_c"], -3.7);

    // Every zone, also those without weather; a day long ago was no forecast
    let (s, v) = get_local("/api/v2/local/weather?day=2020-01-01").await;
    assert_eq!(s, StatusCode::OK);
    let zones = v["data"].as_array().unwrap();
    assert!(zones.len() > 30);
    let no2 = zones.iter().find(|z| z["area"] == "NO2").unwrap();
    assert!(no2["day"].is_null() && no2["history"].is_null());
    assert_eq!(no2["forecast"], false);
    assert_eq!(no2["ahead"], json!([]));
    assert!(v["updated"].is_null());
    let (s, _) = get_local("/api/v2/local/weather?day=tomorrow").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = get_local("/api/v2/local/weather?area=XX").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Not on the public port
    let (s, _, _) = get(&app, "/api/v2/local/weather").await;
    assert_ne!(s, StatusCode::OK);
}

#[tokio::test]
async fn planned_flows_api() {
    use crate::db::queries::PlanKind;
    let app = test_app();
    let tz = crate::timeutil::stockholm();
    let (start, _) = day_range(&tz, crate::timeutil::add_days(today(&tz), 1));
    {
        let mut c = app.db.conn().unwrap();
        let h = |v: f64| vec![(start, "PT60M".to_string(), v)];
        queries::upsert_plan(&mut c, PlanKind::Schedule, "SE3", "FI", &h(900.0)).unwrap();
        queries::upsert_plan(&mut c, PlanKind::Schedule, "FI", "SE3", &h(100.0)).unwrap();
        queries::upsert_plan(&mut c, PlanKind::Capacity, "SE3", "FI", &h(1200.0)).unwrap();
        assert_eq!(
            queries::max_plan_period(&c, PlanKind::Schedule, "SE3", "FI").unwrap(),
            Some(start)
        );
    }
    let (s, body, _) = get(&app, "/api/v2/flows?planned=true").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    let row = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["from"] == "SE3" && r["to"] == "FI")
        .cloned()
        .unwrap();
    assert_eq!(row["scheduled"], 800.0);
    assert_eq!(row["capacity"]["forward"], 1200.0);
    assert!(row["capacity"]["back"].is_null());
    // The start page hands the plan to the map
    let (_, page, _) = get(&app, "/").await;
    assert!(page.contains(r#""plan":{"schedule""#));
}

#[tokio::test]
async fn spot_api_converts_with_the_rate_of_each_day() {
    let app = test_app();
    let tz = crate::timeutil::stockholm();
    let (yesterday, today) = (crate::timeutil::add_days(today(&tz), -1), today(&tz));
    // SEK is 10 until today, 20 from today's ECB date
    let mut er = BTreeMap::new();
    er.insert("SEK".to_string(), 20.0);
    let p = today
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp()
        .as_millisecond();
    queries::insert_exchange_rates(&mut app.db.conn().unwrap(), &today.to_string(), p, &er)
        .unwrap();
    let data = |body: &str| -> Vec<f64> {
        let v: Value = serde_json::from_str(body).unwrap();
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["price"].as_f64().unwrap())
            .collect()
    };
    let q = format!("/api/v2/spot?period=daily&area=SE1&startDate={yesterday}&endDate={today}");
    let eur = data(&get(&app, &q).await.1);
    let (_, body, _) = get(&app, &format!("{q}&currency=SEK")).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["rates"], "daily");
    assert_eq!(v["currency"], "SEK");
    let daily = data(&body);
    assert_eq!(eur.len(), 2);
    assert!((daily[0] - eur[0] * 10.0).abs() < 1e-9, "{daily:?} {eur:?}");
    assert!((daily[1] - eur[1] * 20.0).abs() < 1e-9);
    // öre is SEK, and the old behaviour converts everything with the latest rate
    assert_eq!(
        data(&get(&app, &format!("{q}&currency=%C3%B6re")).await.1),
        daily
    );
    let latest = data(&get(&app, &format!("{q}&currency=SEK&rates=latest")).await.1);
    assert!((latest[0] - eur[0] * 20.0).abs() < 1e-9);
    // A month across the change averages the converted prices
    let m = format!(
        "/api/v2/spot?period=total&area=SE1&startDate={yesterday}&endDate={today}&currency=SEK"
    );
    let total = data(&get(&app, &m).await.1)[0];
    // Every interval weighs the same, and a day has 23 or 25 hours when the clocks change
    let hours = |d| {
        let (start, end) = crate::timeutil::day_range(&tz, d);
        ((end + 1 - start) / crate::timeutil::HOUR_MS) as f64
    };
    let (h0, h1) = (hours(yesterday), hours(today));
    assert!(
        (total - (daily[0] * h0 + daily[1] * h1) / (h0 + h1)).abs() < 1e-6,
        "{total}"
    );
    let (_, body, _) = get(&app, &format!("{q}&currency=SEK&rates=weekly")).await;
    assert!(body.contains("error"), "{body}");
}

async fn send(
    router: axum::Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = auth {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = router
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).to_string())
}

#[tokio::test]
async fn news_service_is_closed_without_a_token() {
    let item = r#"{"slug": "elpris-vinter", "country": "sv", "importance": 2,
        "texts": {"sv": {"title": "Elpriset i vinter", "paragraphs": ["Text."]}}}"#;
    // No token, or one too short to be a secret: nothing is let in, with or without a token
    for (configured, given) in [
        (None, None),
        (None, Some("test-token-0123456789")),
        (Some("short"), Some("short")),
        (Some("123456789012345"), Some("123456789012345")),
    ] {
        let app = test_app_with_news_token(configured);
        let local = || super::news_router(app.clone());
        for (method, uri, body) in [
            ("POST", "/api/v2/news", item),
            ("POST", "/api/v2/news?dry_run=1", item),
            ("DELETE", "/api/v2/news/2026-01-01-elpris-vinter", ""),
            ("GET", "/api/v2/local/zones", ""),
            ("GET", "/api/v2/local/weather", ""),
        ] {
            let (s, body) = send(local(), method, uri, given, body).await;
            assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{method} {uri}");
            assert!(body.contains("SPOTWEB_NEWS_TOKEN"), "{body}");
        }
        let (_, body, _) = get(&app, "/api/v2/news?country=sv&lang=sv").await;
        assert!(!body.contains("elpris-vinter"), "nothing was stored");
        // The public site is not affected
        let (s, _, _) = get(&app, "/").await;
        assert_eq!(s, StatusCode::OK);
    }
    // Sixteen characters is enough, and then the token decides
    let app = test_app_with_news_token(Some("1234567890123456"));
    let local = || super::news_router(app.clone());
    let (s, _) = send(local(), "GET", "/api/v2/local/zones", None, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(
        local(),
        "GET",
        "/api/v2/local/zones",
        Some("1234567890123456"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn pushed_news_shown() {
    let app = test_app();
    let push = |body: &'static str| {
        let app = app.clone();
        async move {
            let (s, body) = send(
                super::news_router(app),
                "POST",
                "/api/v2/news",
                Some("test-token-0123456789"),
                body,
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{body}");
            let v: Value = serde_json::from_str(&body).unwrap();
            v["id"].as_str().unwrap().to_string()
        }
    };
    let zone = push(
        r#"{"slug": "cold-week", "area": "SE1", "importance": 1,
        "texts": {"sv": {"title": "Kall vecka i SE1", "paragraphs": ["Elpriset stiger."]},
                  "en": {"title": "Cold week in SE1", "paragraphs": ["Prices rise."]}}}"#,
    )
    .await;
    let global = push(
        r#"{"slug": "europe-wind", "importance": 3,
        "texts": {"en": {"title": "Windy week in Europe", "paragraphs": ["Prices fall."]}}}"#,
    )
    .await;

    let (s, body, _) = get(&app, "/news/sv?lang=sv").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        body.contains(&format!("/news/{zone}")),
        "country list links the item"
    );
    assert!(
        !body.contains(&global),
        "global item not in the country list"
    );
    assert!(body.contains("application/atom+xml"));

    let (s, body, _) = get(&app, &format!("/news/{zone}?lang=sv")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("NewsArticle"));
    assert!(body.contains("Kall vecka i SE1"));
    // Importance 1: kept out of search results
    assert!(body.contains("noindex, follow"));
    assert!(body.contains("/sv/SE1"), "links the zone page");

    let (s, body, _) = get(&app, "/news/feed.xml?lang=en&area=SE1").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        body.starts_with("<?xml") && body.contains("<entry>"),
        "{body}"
    );
    assert!(body.contains(&format!("/news/{zone}?lang=en")));

    let (_, body, _) = get(&app, "/news/feed.xml?lang=en").await;
    assert!(body.contains(&format!("/news/{global}?lang=en")));
    assert!(
        !body.contains(&zone),
        "zone items stay out of the global news"
    );

    let (s, body, _) = get(&app, "/api/v2/news?area=SE1&lang=en").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    let item = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == zone)
        .unwrap()
        .clone();
    assert_eq!(item["ai_generated"], false, "default without the field");

    let (_, body, _) = get(&app, "/sv/SE1?lang=sv").await;
    assert!(
        body.contains(&format!("/news/{zone}")),
        "zone page shows its news"
    );
    let (_, body, _) = get(&app, "/?lang=en").await;
    assert!(
        body.contains("Windy week in Europe"),
        "start page shows global news"
    );
    assert!(
        body.contains("Cold week in SE1"),
        "start page fills up with local news"
    );
    assert!(
        !body.contains("AI-generated"),
        "no AI badge without the flag"
    );
    // English-only news is shown in English on the start page of other languages
    let (_, body, _) = get(&app, "/?lang=sv").await;
    assert!(
        body.contains("Windy week in Europe"),
        "English fallback on the start page"
    );
    assert!(body.contains(r#"lang="en""#));
    assert!(body.contains("/news?all_langs=1"), "links to all languages");
    let (_, body, _) = get(&app, "/news?lang=sv").await;
    assert!(!body.contains("Windy week in Europe"), "own language only");
    assert!(body.contains("Visa även nyheter på andra språk"));
    let (_, body, _) = get(&app, "/news?lang=sv&all_langs=1").await;
    assert!(body.contains("Windy week in Europe"), "all languages");
    assert!(body.contains("noindex"));
    assert!(body.contains(r#"aria-checked="true""#));

    // A list exists in the languages it has items in; empty, it is not indexed
    let (_, body, _) = get(&app, "/news/sv?lang=sv").await;
    assert!(!body.contains("noindex"));
    assert!(body.contains(r#"hreflang="en""#));
    assert!(!body.contains(r#"hreflang="fi""#));
    assert!(body.contains(r#"<link rel="canonical" href="https://example.test/news/sv?lang=sv">"#));
    let (_, body, _) = get(&app, "/news/sv?lang=fi").await;
    assert!(body.contains("noindex, follow"));
    assert!(!body.contains("hreflang"));
    let (_, body, _) = get(&app, "/news/de?lang=en").await;
    assert!(body.contains("noindex, follow"), "no items");

    let (_, body, _) = get(&app, "/sitemap.xml").await;
    assert!(body.contains("https://example.test/news/sv?lang=sv"));
    assert!(!body.contains("https://example.test/news/sv?lang=fi"));
    assert!(!body.contains("<loc>https://example.test/news/sv</loc>"));
    assert!(body.contains("https://example.test/news?lang=en"));
    assert!(!body.contains("https://example.test/news?lang=sv"));
    assert!(
        !body.contains("https://example.test/news/de"),
        "empty list left out"
    );
    assert!(
        body.contains(&format!("/news/{global}")),
        "indexable item in the sitemap"
    );
    assert!(!body.contains(&zone), "routine item not in the sitemap");

    let (s, _, _) = get(&app, "/news/2000-01-01-nothing").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// The start page box mixes news about Europe, about the country of the zone and in the
/// visitor's language
#[tokio::test]
async fn start_page_news_mix() {
    let app = test_app();
    let now = crate::timeutil::now_ms();
    let push = |slug: String, place: &str, langs: &[&str], days_ago: i64| {
        let texts: serde_json::Map<String, Value> = langs
            .iter()
            .map(|l| {
                let t = json!({ "title": format!("{slug} {l}"), "paragraphs": ["Text."] });
                (l.to_string(), t)
            })
            .collect();
        let mut item = json!({
            "slug": slug, "texts": texts, "published": now - days_ago * 24 * 3_600_000,
        });
        if !place.is_empty() {
            item["area"] = json!(place);
        }
        let app = app.clone();
        async move {
            let (s, body) = send(
                super::news_router(app),
                "POST",
                "/api/v2/news",
                Some("test-token-0123456789"),
                &item.to_string(),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{body}");
        }
    };
    for n in 1..=6 {
        push(format!("europe{n}"), "", &["en"], 10 + n).await;
    }
    for n in 1..=3 {
        push(format!("sweden{n}"), "SE3", &["sv", "en"], 3 + n).await;
    }
    push("poland".into(), "PL", &["pl"], 1).await;
    push("germany".into(), "DE-LU", &["de"], 20).await;

    let titles = |body: &str| -> Vec<String> {
        body.split(r#"<li class="news-entry"#)
            .skip(1)
            .map(|e| {
                let a = &e[e.find("<a ").unwrap()..e.find("</a>").unwrap()];
                a[a.find('>').unwrap() + 1..].to_string()
            })
            .collect()
    };
    // Swedish: the zone's country first in line, then Europe in English; no Polish
    let (_, body, _) = get(&app, "/?lang=sv").await;
    assert_eq!(
        titles(&body),
        [
            "sweden1 sv",
            "sweden2 sv",
            "sweden3 sv",
            "europe1 en",
            "europe2 en",
            "europe3 en"
        ]
    );
    assert!(body.contains(r#"data-news-country="sv""#));
    assert!(body.contains(r#"href="/news/sv""#), "links the country");
    assert!(body.contains(r#"href="/news?all_langs=1""#));

    // Zone in another country: its news in its own language, and still news in Swedish
    let (s, body, h) = get(&app, "/news/latest?area=PL&lang=sv").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(titles(&body)[0], "poland pl");
    assert!(titles(&body).contains(&"sweden1 sv".to_string()));
    assert!(titles(&body).contains(&"europe1 en".to_string()));
    assert!(body.contains(r#"data-news-country="pl""#));
    assert!(body.contains(r#"href="/news/pl?all_langs=1""#));
    assert!(h.get("set-cookie").is_none(), "site language kept");
    assert_eq!(h["x-robots-tag"], "noindex");
    // Older than all the others, but the picked country keeps its place
    let (_, body, _) = get(&app, "/news/latest?area=DE-LU&lang=sv").await;
    assert_eq!(titles(&body).len(), 6);
    assert_eq!(titles(&body)[5], "germany de");

    // English does not point to a country
    let (_, body, _) = get(&app, "/?lang=en").await;
    assert!(body.contains(r#"data-news-country="""#));
    assert!(titles(&body).contains(&"sweden1 en".to_string()));
    assert!(!body.contains("poland pl"));

    let (s, _, _) = get(&app, "/news/latest?area=XX").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = get(&app, "/news/latest").await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Without recent news about the country or in the language, old news gets no kept place
    push("finland".into(), "FI", &["fi"], 60).await;
    let (_, body, _) = get(&app, "/?lang=fi").await;
    assert_eq!(titles(&body).len(), 6);
    assert!(!body.contains("finland fi"));
}

#[tokio::test]
async fn news_push_is_local_only() {
    let app = test_app();
    // The public server has no write route
    let (s, _) = send(
        super::router(app.clone()),
        "POST",
        "/api/v2/news",
        Some("test-token-0123456789"),
        "{}",
    )
    .await;
    assert_ne!(s, StatusCode::OK);

    let local = || super::news_router(app.clone());
    let item = r#"{"slug": "elpris-vinter", "country": "sv", "importance": 2,
        "texts": {"sv": {"title": "Elpriset i vinter", "paragraphs": ["Första <b>stycket</b>."]}},
        "facts": {"source": "test"}, "ai_generated": true}"#;
    let (s, _) = send(local(), "POST", "/api/v2/news", None, item).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(
        local(),
        "POST",
        "/api/v2/news",
        Some("wrong-token-0123456789"),
        item,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // The sitemap keeps its news urls for a while, but not past a push
    let (_, body, _) = get(&app, "/sitemap.xml").await;
    assert!(!body.contains("/news/sv"));
    let (s, body) = send(
        local(),
        "POST",
        "/api/v2/news",
        Some("test-token-0123456789"),
        item,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let id = v["id"].as_str().unwrap().to_string();
    assert!(id.ends_with("-elpris-vinter"));
    let (_, body, _) = get(&app, "/sitemap.xml").await;
    assert!(body.contains("/news/sv?lang=sv"), "new list in the sitemap");
    let (_, body, _) = get(&app, "/api/v2/news?country=sv&lang=sv").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"][0]["id"], id);
    assert_eq!(v["data"][0]["ai_generated"], true);

    // Invalid slug
    let bad = item.replace("elpris-vinter", "Elpris vinter");
    let (s, _) = send(
        local(),
        "POST",
        "/api/v2/news",
        Some("test-token-0123456789"),
        &bad,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Only in Swedish: shown in Swedish, other languages are sent there
    let (s, body, _) = get(&app, &format!("/news/{id}?lang=sv")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        body.contains("Första &lt;b&gt;stycket&lt;/b&gt;."),
        "pushed text is escaped"
    );
    assert!(!body.contains(r#"hreflang="de""#));
    assert!(body.contains("AI-genererad"), "AI items are tagged visibly");
    assert!(body.contains("news-ai-note"));
    // No global news: the start page shows the local item, tagged as AI-generated
    let (_, body, _) = get(&app, "/?lang=sv").await;
    assert!(
        body.contains("Elpriset i vinter"),
        "start page shows local news"
    );
    assert!(body.contains("AI-genererad"));
    let (_, body, _) = get(&app, "/?lang=en").await;
    assert!(
        !body.contains("Elpriset i vinter"),
        "not in other languages"
    );
    // Asked in another language: the text in Swedish, the page in German, no redirect
    let (s, body, h) = get(&app, &format!("/news/{id}?lang=de")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("Elpriset i vinter"));
    assert!(body.contains(r#"<html lang="de""#));
    assert!(body.contains(&format!("/news/{id}?lang=sv")), "canonical");
    assert!(h.get("set-cookie").is_none(), "site language kept");
    // Opened in the item's language (search engine, feed): not remembered for the site
    let (_, body, h) = get_with_lang_cookie(&app, &format!("/news/{id}?lang=sv"), "de").await;
    assert!(h.get("set-cookie").is_none(), "site language kept");
    assert!(
        body.contains("?lang=en&amp;pick=1"),
        "language switch picks"
    );
    // Picked with the language switch: remembered
    let (s, body, h) = get(&app, &format!("/news/{id}?lang=en&pick=1")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("Elpriset i vinter"));
    assert!(h["set-cookie"].to_str().unwrap().starts_with("lang=en;"));
    let (_, body, _) = get(&app, "/news/sv?lang=sv").await;
    assert!(body.contains("Elpriset i vinter"));
    let (_, body, _) = get(&app, "/news/sv?lang=en").await;
    assert!(
        !body.contains("Elpriset i vinter"),
        "not listed in other languages"
    );
    let (_, body, _) = get(&app, "/news/sv?lang=en&all_langs=1").await;
    assert!(
        body.contains("Elpriset i vinter"),
        "listed with the switch on"
    );
    assert!(body.contains(r#"lang="sv""#));
    // Followed from a list without `?lang=`: shown in Swedish, the page stays in German
    let (s, body, h) = get_with_lang_cookie(&app, &format!("/news/{id}"), "de").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("Elpriset i vinter"));
    assert!(body.contains(&format!("/news/{id}?lang=sv")), "canonical");
    assert!(h.get("set-cookie").is_none(), "site language kept");

    let (s, _) = send(
        local(),
        "DELETE",
        &format!("/api/v2/news/{id}"),
        Some("test-token-0123456789"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = get(&app, &format!("/news/{id}?lang=sv")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn local_api_is_closed_and_answers() {
    let app = test_app();
    const TOKEN: &str = "test-token-0123456789";
    let local = || super::news_router(app.clone());
    let get_local = |uri: String| {
        let r = local();
        async move {
            let (s, body) = send(r, "GET", &uri, Some(TOKEN), "").await;
            assert_eq!(s, StatusCode::OK, "{uri}: {body}");
            serde_json::from_str::<Value>(&body).unwrap()
        }
    };

    // Not on the public port, and not without the token
    let (s, _, _) = get(&app, "/api/v2/local/day").await;
    assert_ne!(s, StatusCode::OK);
    let (s, _) = send(local(), "GET", "/api/v2/local/day", None, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(
        local(),
        "GET",
        "/api/v2/local/day?area=XX9",
        Some(TOKEN),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Day summary of SE1 (the only zone with prices) with its history
    let v = get_local("/api/v2/local/day".into()).await;
    let zones = v["data"].as_array().unwrap();
    assert_eq!(zones.len(), 1, "{v}");
    let z = &zones[0];
    assert_eq!(z["area"], "SE1");
    assert_eq!(z["complete"], true);
    assert_eq!(z["min"], 50.0);
    assert!(z["cheapest_hour"]["start"].is_i64());
    assert_eq!(z["history"]["days"], 1);
    assert!(z["history"]["prev_day"]["avg"].is_number());
    assert_eq!(v["overview"]["cheapest"]["area"], "SE1");

    // Outages with zone, publication time and MW
    let now = crate::timeutil::now_ms();
    let mut c = app.db.conn().unwrap();
    let o = queries::NewOutage {
        mrid: "DOC1".into(),
        revision: Some(1),
        doc_status: Some("A05".into()),
        published: Some(now - 3_600_000),
        area: Some("SE3".into()),
        business_type: Some("Unplanned outage".into()),
        start_date: Some(now - 3_600_000),
        end_date: Some(now + 48 * 3_600_000),
        resource_name: Some("Unit 1".into()),
        psr_type: Some("Nuclear".into()),
        psr_nominal_power: Some(1100.0),
        availability: vec![(now - 3_600_000, now + 48 * 3_600_000, 300.0)],
        ..Default::default()
    };
    queries::replace_outages(&mut c, "sv", &[o], now).unwrap();
    drop(c);
    let v = get_local("/api/v2/local/outages?area=SE3".into()).await;
    let o = &v["data"][0];
    assert_eq!(o["id"], "DOC1");
    assert_eq!(o["area"], "SE3");
    assert_eq!(o["published"], now - 3_600_000);
    assert_eq!(o["active"], true);
    assert_eq!(o["unavailable_mw_now"], 800.0);
    let v = get_local("/api/v2/local/outages?area=SE4".into()).await;
    assert!(v["data"].as_array().unwrap().is_empty());
    let v = get_local(format!(
        "/api/v2/local/outages?country=sv&published_since={now}"
    ))
    .await;
    assert!(v["data"].as_array().unwrap().is_empty());

    // Zone state
    let v = get_local("/api/v2/local/zones?area=SE1".into()).await;
    let z = &v["data"][0];
    assert_eq!(z["area"], "SE1");
    assert!(z["price_now"].is_number());
    assert_eq!(z["today"]["complete"], true);
    assert!(z["forecast"]["tomorrow"].is_null());
    assert!(z["neighbours"]
        .as_array()
        .unwrap()
        .contains(&Value::from("SE2")));

    // Dry run: checked and shown, not stored
    let item = r#"{"slug": "prov", "texts": {"en": {"title": "Test", "paragraphs": ["One."]}}}"#;
    let (s, body) = send(local(), "POST", "/api/v2/news?dry_run=1", Some(TOKEN), item).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["replaces"], false);
    assert_eq!(v["rendered"]["en"]["title"], "Test");
    let (_, body, _) = get(&app, "/api/v2/news").await;
    assert!(!body.contains("prov"), "dry run stores nothing");
}

#[tokio::test]
async fn month_api_is_public() {
    let app = test_app();
    let (s, body, h) = get(&app, "/api/v2/month?area=SE1").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(h["cache-control"], "public, max-age=300");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["unit"], "EUR/MWh");
    let z = &v["data"][0];
    assert_eq!(z["area"], "SE1");
    assert!(z["avg"].as_f64().unwrap() > 50.0);
    let (s, _, _) = get(&app, "/api/v2/month?month=2026-1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = get(&app, "/api/v2/month?area=XX9").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn status_never_shows_secrets() {
    let app = test_app();
    // The news token is registered by App::new; the ENTSO-e token would be too
    crate::secrets::register("entsoe-secret-5d1e0b");
    let leaks = [
        "error sending request for url (https://web-api.tp.entsoe.eu/api?securityToken=entsoe-secret-5d1e0b&documentType=A44)",
        "news push failed: Authorization: Bearer test-token-0123456789",
        "upstream said test-token-0123456789",
        "failed for url (https://x/api?someNewParam=raw-unknown-77&a=b)",
        "API_TOKEN=raw-env-value-31 not accepted",
    ];
    {
        let c = app.db.conn().unwrap();
        for (i, leak) in leaks.iter().enumerate() {
            let job = crate::jobs::Job::ALL[i].name();
            let id = queries::job_started(&c, job, 1).unwrap();
            let f = vec![queries::AreaFailure {
                area: "SE3".into(),
                error: (*leak).into(),
            }];
            queries::job_finished(&c, id, 2, queries::RunStatus::Partial, leak, &f).unwrap();
        }
        // A row stored raw, as by versions before 2.14.3
        let job = crate::jobs::Job::ALL[leaks.len()].name();
        let id = queries::job_started(&c, job, 1).unwrap();
        c.execute(
            "UPDATE job_run SET finished = 2, ok = 0, status = 'failed', message = ?2 WHERE id = ?1",
            rusqlite::params![id, leaks[0]],
        )
        .unwrap();
    }
    let (s, body, _) = get(&app, "/api/v2/status").await;
    assert_eq!(s, StatusCode::OK);
    for secret in [
        "entsoe-secret-5d1e0b",
        "test-token-0123456789",
        "raw-unknown-77",
        "raw-env-value-31",
        "securityToken",
    ] {
        assert!(!body.contains(secret), "{secret} in {body}");
    }
    let v: Value = serde_json::from_str(&body).unwrap();
    let jobs = v["jobs"].as_array().unwrap();
    assert!(jobs.len() > leaks.len(), "{body}");
    assert!(body.contains("https://web-api.tp.entsoe.eu/api)"), "{body}");
}

#[tokio::test]
async fn request_parameters_that_become_cache_keys_are_checked() {
    let app = test_app();
    let d = today(&crate::timeutil::stockholm());
    // `interval` is a resolution or `auto`, in any case
    for iv in ["PT15M", "pt60m", "auto", "PT1H"] {
        for uri in [
            format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}&interval={iv}"),
            format!("/api/v2/hass?area=SE1&currency=SEK&interval={iv}"),
            format!("/api/v2/cheapest?area=SE1&hours=1&interval={iv}"),
        ] {
            let (s, body, _) = get(&app, &uri).await;
            assert_eq!(s, StatusCode::OK, "{uri}: {body}");
        }
    }
    let long = "x".repeat(2000);
    for iv in ["PT15M%20x", "PT-15M", "PT15M;", "åäö", long.as_str()] {
        for uri in [
            format!("/api/v2/spot?period=hourly&area=SE1&startDate={d}&endDate={d}&interval={iv}"),
            format!("/api/v2/spot?period=monthly&area=SE1&startDate={d}&endDate={d}&interval={iv}"),
            format!("/api/v2/hass?area=SE1&currency=SEK&interval={iv}"),
            format!("/api/v2/cheapest?area=SE1&hours=1&interval={iv}"),
        ] {
            let (s, body, _) = get(&app, &uri).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
            assert!(body.contains("Interval not valid"), "{body}");
        }
    }

    // News: known countries and real days only
    let (s, body) = send(
        super::news_router(app.clone()),
        "POST",
        "/api/v2/news",
        Some("test-token-0123456789"),
        r#"{"slug":"checked-params","day":"2026-11-20","country":"sv","published":1000,
            "texts":{"en":{"title":"Checked","paragraphs":["Text."]}}}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    for (uri, found) in [
        ("/api/v2/news", true),
        ("/api/v2/news?country=sv", true),
        (
            "/api/v2/news?country=SV&day=2026-11-20&min_importance=-5",
            true,
        ),
        ("/api/v2/news?day=2026-11-21", false),
        ("/api/v2/news?country=", false),
        ("/api/v2/news?country=no", false),
        ("/api/v2/news?min_importance=99", false),
        ("/api/v2/news?before=1000", false),
        ("/api/v2/news?before=1001", true),
    ] {
        let (s, body, _) = get(&app, uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body.contains("checked-params"), found, "{uri}: {body}");
    }
    for uri in [
        "/api/v2/news?country=xx",
        "/api/v2/news?country=sweden",
        "/api/v2/news?day=yesterday",
        "/api/v2/news?day=2026-13-01",
    ] {
        let (s, body, _) = get(&app, uri).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}: {body}");
    }

    // A news page is only looked up for something that can be an id
    let (s, _, _) = get(&app, "/news/2026-11-20-checked-params").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = get(&app, "/news/2026-11-20-CHECKED-params").await;
    assert_eq!(s, StatusCode::OK, "ids are matched in lowercase");
    for id in [
        "2026-11-20-no-such-item",
        "x",
        "a_b_c_d_e",
        &"a".repeat(101),
    ] {
        let (s, _, _) = get(&app, &format!("/news/{id}")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{id}");
    }
    // Older pages of a list are read without the cache and still work
    let (s, body, _) = get(&app, "/news/sv?before=1001&all_langs=1").await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("Checked"), "{body}");
    let (s, body, _) = get(&app, "/news/sv?before=1000&all_langs=1").await;
    assert_eq!(s, StatusCode::OK);
    assert!(!body.contains("Checked"), "{body}");

    // Months: from the start of the history to this month
    let this = d.strftime("%Y-%m").to_string();
    for (month, status) in [
        (this.as_str(), StatusCode::OK),
        ("2021-01", StatusCode::OK),
        ("2020-12", StatusCode::BAD_REQUEST),
        ("0000-01", StatusCode::BAD_REQUEST),
        ("9999-12", StatusCode::BAD_REQUEST),
    ] {
        let (s, body, _) = get(&app, &format!("/api/v2/month?area=SE1&month={month}")).await;
        assert_eq!(s, status, "{month}: {body}");
    }
}

#[tokio::test]
async fn month_comparisons_share_one_history() {
    use jiff::ToSpan;
    let tz = crate::timeutil::stockholm();
    let this = today(&tz).first_of_month();
    let prev = this.checked_sub(1.month()).unwrap();
    let older = this.checked_sub(2.months()).unwrap();
    let seeded = || {
        let app = test_app();
        let mut c = app.db.conn().unwrap();
        let mut rows = vec![];
        for (month, price) in [(prev, 100.0), (older, 20.0)] {
            for day in [9, 10] {
                let (s, e) = day_range(&tz, month.checked_add((day - 1).days()).unwrap());
                let mut t = s;
                while t <= e {
                    rows.push((t, "PT15M".to_string(), price + day as f64));
                    t += 900_000;
                }
            }
        }
        queries::upsert_spot(&mut c, "sv", "SE1", &rows).unwrap();
        drop(c);
        app
    };
    let uri =
        |m: jiff::civil::Date| format!("/api/v2/month?area=SE1&month={}", m.strftime("%Y-%m"));

    // Asked first or after other months, a month gets the same answer
    let cold = seeded();
    let (s, cold_prev, _) = get(&cold, &uri(prev)).await;
    assert_eq!(s, StatusCode::OK, "{cold_prev}");
    let v: Value = serde_json::from_str(&cold_prev).unwrap();
    let z = &v["data"][0];
    assert!(z["days"].as_i64().unwrap() >= 2, "{cold_prev}");
    assert_eq!(z["prev_month"]["avg"], 29.5, "{cold_prev}");
    assert!(z["cheapest_day"]["avg"].as_f64().unwrap() <= 109.0);

    let app = seeded();
    let (s, body, _) = get(&app, &uri(this)).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let entries = app.cache.len();
    let (_, warm_prev, _) = get(&app, &uri(prev)).await;
    assert_eq!(warm_prev, cold_prev);
    let (s, body, _) = get(&app, &uri(older)).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["data"][0]["avg"], 29.5, "{body}");
    assert_eq!(v["data"][0]["days"], 2, "{body}");
    assert_eq!(
        app.cache.len(),
        entries,
        "other months are answered from the history that is already loaded"
    );
}
