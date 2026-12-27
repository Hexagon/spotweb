//! News pages (`/news`, `/news/{country}`, `/news/{id}`), the Atom feed, `/api/v2/news` and the
//! news lists shown on the start, country and zone pages. The items are pushed through the
//! local news service (`news_router`); see `crate::news`.
#![allow(clippy::result_large_err)]

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::pages::{
    base, finish, internal, ld_graph, not_found_page, public_base, render, set_modified, site_org,
    Head, Kind, PageResult,
};
use super::{data, detect_lang, query_lang, KeepSiteLang, WebState};
use crate::countries::{
    country as find_country, find_area, lang_tag, Country, COUNTRIES, LANGUAGES,
};
use crate::db::queries::{NewsFilter, NewsRow};
use crate::news;
use crate::timeutil::{local_date, market_tz, now_ms, ts, HOUR_MS};

/// Items on a list page and in a feed
const PAGE_SIZE: usize = 40;

/// Publication time as text in the market time zone (CET)
fn published_text(st: &WebState, lang: &str, ms: i64) -> String {
    let tz = market_tz();
    format!(
        "{} {}",
        news::date_short(&st.app.i18n, lang, local_date(&tz, ms)),
        ts(ms).to_zoned_datetime(tz).strftime("%H:%M")
    )
}

/// An item as the templates use it, with the text in `lang` or, as `fallback` allows, in
/// another language it was written in (`text_lang`, `foreign` when it is not `lang`)
fn card(st: &WebState, lang: &str, item: &NewsRow, fallback: news::Fallback) -> Option<Value> {
    let tl = news::text_lang(item, lang, fallback)?;
    let r = news::render(item, tl)?;
    Some(json!({
        "id": item.id,
        "url": news::path(item),
        "area": item.area,
        "country": item.country,
        "importance": item.importance,
        "ai_generated": news::ai_generated(item),
        "title": r.title,
        "summary": r.summary,
        "html": r.html,
        "text_lang": tl,
        "text_lang_tag": lang_tag(tl),
        "foreign": tl != lang,
        "published": published_text(st, lang, item.published),
        "published_iso": crate::timeutil::iso_secs(ts(item.published)),
        "updated_iso": crate::timeutil::iso_secs(ts(item.updated)),
    }))
}

fn cards(st: &WebState, lang: &str, items: &[NewsRow], fallback: news::Fallback) -> Vec<Value> {
    items
        .iter()
        .filter_map(|i| card(st, lang, i, fallback))
        .collect()
}

/// Which list a page or feed shows
#[derive(Clone, Copy)]
pub enum Scope<'a> {
    Europe,
    Country(&'a str),
    Area(&'a str),
}

fn filter(scope: Scope, limit: usize, before: Option<i64>) -> NewsFilter {
    let mut f = NewsFilter {
        limit,
        before,
        ..Default::default()
    };
    match scope {
        // Global news only: items about no particular country
        Scope::Europe => f.country = Some(String::new()),
        Scope::Country(c) => f.country = Some(c.into()),
        Scope::Area(a) => f.area = Some(a.into()),
    }
    f
}

fn feed_path(scope: Scope) -> String {
    match scope {
        Scope::Europe => "/news/feed.xml".into(),
        Scope::Country(c) => format!("/news/feed.xml?country={c}"),
        Scope::Area(a) => format!("/news/feed.xml?area={a}"),
    }
}

/// The latest items for the news box of the country and zone pages, and the feed of
/// the page in `<head>`
pub(super) async fn latest(
    st: &WebState,
    lang: &str,
    scope: Scope<'_>,
    limit: usize,
    ctx: &mut Map<String, Value>,
) -> Result<(), Response> {
    let items = data::news(&st.app, filter(scope, limit, None))
        .await
        .map_err(internal)?;
    // Items not written in the visitor's language are shown in English when they have it
    let list = cards(st, lang, &items, news::Fallback::English);
    let mut more = match scope {
        Scope::Europe => "/news".to_string(),
        Scope::Country(c) => format!("/news/{c}"),
        Scope::Area(a) => format!(
            "/news/{}",
            find_area(a).map(|(c, _)| c.id).unwrap_or_default()
        ),
    };
    if list.iter().any(|c| c["foreign"] == json!(true)) {
        // The box shows items in other languages, so the list it links to does too
        more.push_str(ALL_LANGS_Q);
    }
    ctx.insert(
        "news".into(),
        json!({
            "items": list,
            "more": more,
            "show_country": false,
        }),
    );
    ctx.insert("feed".into(), json!(feed_url(scope, lang)));
    Ok(())
}

/// Items in the news box of the start page
const START_ITEMS: usize = 6;
/// Places in it kept for each group when the group has news from the last [`START_FRESH_MS`]:
/// the country of the zone, the visitor's language and Europe. The rest go to the newest.
const START_COUNTRY: usize = 2;
const START_LANG: usize = 2;
const START_GLOBAL: usize = 1;
/// Older items get no kept place, so a quiet group does not hold old news in the box
const START_FRESH_MS: i64 = 30 * 24 * HOUR_MS;

/// Items of the start page box, newest first and each once: `groups` are lists (newest first)
/// with the number of places kept for them, see [`START_ITEMS`]
fn mix<'a>(groups: &[(Vec<&'a NewsRow>, usize)], now: i64) -> Vec<&'a NewsRow> {
    let mut picked: Vec<&NewsRow> = vec![];
    let add = |picked: &mut Vec<&'a NewsRow>, i: &'a NewsRow| {
        if picked.len() < START_ITEMS && picked.iter().all(|p| p.id != i.id) {
            picked.push(i);
        }
    };
    for (rows, kept) in groups {
        for i in rows.iter().take(*kept) {
            if i.published >= now - START_FRESH_MS {
                add(&mut picked, i);
            }
        }
    }
    let newest_first =
        |a: &&NewsRow, b: &&NewsRow| b.published.cmp(&a.published).then_with(|| a.id.cmp(&b.id));
    let mut rest: Vec<&NewsRow> = groups.iter().flat_map(|g| g.0.iter().copied()).collect();
    rest.sort_by(newest_first);
    for i in rest {
        add(&mut picked, i);
    }
    picked.sort_by(newest_first);
    picked
}

/// The news box of the start page: news about Europe, about `country` (the zone shown on the
/// page, `None` when the visitor has not picked one and the language does not point to one)
/// and news written in the visitor's language, whatever country it is about
pub(super) async fn start(
    st: &WebState,
    lang: &str,
    country: Option<&'static Country>,
    ctx: &mut Map<String, Value>,
) -> Result<(), Response> {
    let get = |f: NewsFilter| async move { data::news(&st.app, f).await.map_err(internal) };
    let global = get(filter(Scope::Europe, START_ITEMS, None)).await?;
    let written = get(NewsFilter {
        lang: LANGUAGES.iter().copied().find(|l| *l == lang),
        limit: START_ITEMS,
        ..Default::default()
    })
    .await?;
    let local = match country {
        Some(c) => get(filter(Scope::Country(c.id), START_ITEMS, None)).await?,
        None => Default::default(),
    };
    // News about the country is shown in any language it has: the zone was asked for. News
    // about Europe is shown in the visitor's language or English.
    let any = news::Fallback::Any;
    let groups = [
        (local.iter().collect(), START_COUNTRY),
        (written.iter().collect(), START_LANG),
        (
            global
                .iter()
                .filter(|i| news::text_lang(i, lang, news::Fallback::English).is_some())
                .collect(),
            START_GLOBAL,
        ),
    ];
    let list: Vec<Value> = mix(&groups, now_ms())
        .into_iter()
        .filter_map(|i| card(st, lang, i, any))
        .collect();
    // The linked lists show other languages too when their latest news is in one
    let more = |path: String, items: &[NewsRow]| {
        let foreign = items
            .iter()
            .any(|i| news::text_lang(i, lang, news::Fallback::None).is_none());
        if foreign {
            path + ALL_LANGS_Q
        } else {
            path
        }
    };
    let i18n = &st.app.i18n;
    let country_link = country.filter(|_| !local.is_empty()).map(|c| {
        let cname = i18n.t(lang, &format!("countries.{}", c.id));
        json!({
            "url": more(format!("/news/{}", c.id), &local),
            "title": i18n.tf(lang, "pages.news.country_title", &[("country", &cname)]),
        })
    });
    ctx.insert(
        "news".into(),
        json!({
            "items": list,
            "more": more("/news".into(), &global),
            "country": country.map(|c| c.id).unwrap_or_default(),
            "country_link": country_link,
            "show_country": true,
        }),
    );
    ctx.insert("feed".into(), json!(feed_url(Scope::Europe, lang)));
    Ok(())
}

#[derive(Deserialize)]
pub struct LatestQuery {
    #[serde(default)]
    area: String,
}

/// `/news/latest?area=SE4&lang=sv`: the news box of the start page as html, for a zone picked
/// on the map. The page itself is rendered before the server knows the zone.
pub async fn latest_box(
    State(st): State<WebState>,
    uri: Uri,
    headers: HeaderMap,
    Query(q): Query<LatestQuery>,
) -> PageResult {
    let Some((country, _)) = find_area(&q.area) else {
        return Ok((StatusCode::NOT_FOUND, "unknown area").into_response());
    };
    let lang = detect_lang(&uri, &headers);
    let mut ctx = Map::new();
    ctx.insert("lang".into(), json!(lang));
    start(&st, &lang, Some(country), &mut ctx).await?;
    let mut res = render(&st, "news_box.html", Value::Object(ctx))?;
    res.headers_mut()
        .insert("x-robots-tag", header::HeaderValue::from_static("noindex"));
    res.extensions_mut().insert(KeepSiteLang);
    Ok(res)
}

fn feed_url(scope: Scope, lang: &str) -> String {
    let p = feed_path(scope);
    let sep = if p.contains('?') { '&' } else { '?' };
    format!("{p}{sep}lang={lang}")
}

/// Query that makes a news list show items in every language
const ALL_LANGS_Q: &str = "?all_langs=1";

#[derive(Deserialize, Default)]
pub struct ListQuery {
    before: Option<i64>,
    /// `1`: also items not written in the visitor's language, in English or another language
    all_langs: Option<String>,
}

impl ListQuery {
    fn all_langs(&self) -> bool {
        matches!(self.all_langs.as_deref(), Some("1" | "true" | "on"))
    }
}

/// `/news`: global news (all of Europe)
pub async fn index(
    State(st): State<WebState>,
    uri: Uri,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> PageResult {
    list(&st, &uri, &headers, Scope::Europe, &q).await
}

/// `/news/{key}`: the items of a country, or one item
pub async fn key(
    State(st): State<WebState>,
    Path(key): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> PageResult {
    let key = key.to_ascii_lowercase();
    if let Some(c) = find_country(&key) {
        return list(&st, &uri, &headers, Scope::Country(c.id), &q).await;
    }
    if !news::valid_id(&key) {
        return Ok(not_found_page(&st, &uri, &headers).await);
    }
    article(&st, &key, &uri, &headers).await
}

async fn list(
    st: &WebState,
    uri: &Uri,
    headers: &HeaderMap,
    scope: Scope<'_>,
    q: &ListQuery,
) -> PageResult {
    let before = q.before;
    let all_langs = q.all_langs();
    let lang = detect_lang(uri, headers);
    let i18n = &st.app.i18n;
    let (h1, description) = match scope {
        Scope::Country(c) => {
            let cname = i18n.t(&lang, &format!("countries.{c}"));
            (
                i18n.tf(&lang, "pages.news.country_title", &[("country", &cname)]),
                i18n.tf(
                    &lang,
                    "pages.news.country_description",
                    &[("country", &cname)],
                ),
            )
        }
        _ => (
            i18n.t(&lang, "pages.news.title"),
            i18n.t(&lang, "pages.news.description"),
        ),
    };
    let head = Head {
        title: format!("{h1} - {}", i18n.t(&lang, "page.title")),
        description,
        // Older pages are reached through links; only the first page is indexed, and the
        // list in every language is the same news as on the item pages
        kind: if before.is_some() || all_langs {
            Kind::NoIndex
        } else {
            Kind::Localized
        },
    };
    let page = match scope {
        Scope::Country(c) => format!("news-{c}"),
        _ => "news".into(),
    };
    let (mut ctx, boot) = base(st, &lang, &page, head, uri, headers).await?;
    let items = data::news(&st.app, filter(scope, PAGE_SIZE, before))
        .await
        .map_err(internal)?;
    // The first page exists in the languages it has items in; empty, it is kept out of the index
    if before.is_none() && !all_langs {
        let langs = list_languages(&items);
        if langs.contains(&lang.as_str()) {
            let site = public_base(st, headers);
            let here = uri.path().trim_end_matches('/');
            let href = |l: &str| format!("{site}{here}?lang={l}");
            let mut alt: Vec<Value> = langs
                .iter()
                .map(|l| json!({ "hreflang": lang_tag(l), "href": href(l) }))
                .collect();
            if langs.len() == LANGUAGES.len() {
                alt.push(json!({ "hreflang": "x-default", "href": format!("{site}{here}") }));
            } else {
                let default = langs.iter().find(|l| **l == "en").unwrap_or(&langs[0]);
                alt.push(json!({ "hreflang": "x-default", "href": href(default) }));
                ctx.insert("canonical".into(), json!(href(&lang)));
            }
            ctx.insert("alternates".into(), json!(alt));
        } else {
            ctx.remove("alternates");
            ctx.insert("robots".into(), json!("noindex, follow"));
        }
    }
    let fallback = if all_langs {
        news::Fallback::Any
    } else {
        news::Fallback::None
    };
    let list = cards(st, &lang, &items, fallback);
    let older = (items.len() == PAGE_SIZE)
        .then(|| items.last().map(|i| i.published))
        .flatten();
    if let Some(first) = items.first() {
        set_modified(
            &mut ctx,
            &local_date(&market_tz(), first.updated).to_string(),
        );
    }
    // schema.org ItemList of the articles on the page
    let site = public_base(st, headers);
    let lang_q = query_lang(uri)
        .map(|l| format!("?lang={l}"))
        .unwrap_or_default();
    let elements: Vec<Value> = list
        .iter()
        .enumerate()
        .map(|(i, c)| {
            json!({
                "@type": "ListItem",
                "position": i + 1,
                "url": format!("{site}{}{lang_q}", c["url"].as_str().unwrap_or("")),
                "name": c["title"],
            })
        })
        .collect();
    ld_graph(&mut ctx).push(json!({ "@type": "ItemList", "itemListElement": elements }));
    ctx.insert("h1".into(), json!(h1));
    ctx.insert("items".into(), json!(list));
    ctx.insert("older".into(), json!(older));
    ctx.insert("all_langs".into(), json!(all_langs));
    ctx.insert(
        "langs_q".into(),
        json!(if all_langs { ALL_LANGS_Q } else { "" }),
    );
    let here = match scope {
        Scope::Country(c) => format!("/news/{c}"),
        _ => "/news".into(),
    };
    ctx.insert(
        "toggle_langs_url".into(),
        json!(if all_langs {
            here
        } else {
            format!("{here}{ALL_LANGS_Q}")
        }),
    );
    ctx.insert("feed".into(), json!(feed_url(scope, &lang)));
    if let Scope::Country(c) = scope {
        ctx.insert("country".into(), json!(find_country(c)));
    }
    ctx.insert(
        "news_countries".into(),
        json!(COUNTRIES.iter().map(|c| c.id).collect::<Vec<_>>()),
    );
    render(st, "news.html", finish(ctx, boot))
}

async fn article(st: &WebState, id: &str, uri: &Uri, headers: &HeaderMap) -> PageResult {
    let page = data::news_item(&st.app, id).await.map_err(internal)?;
    let Some((item, prev, next)) = page.as_ref() else {
        return Ok(not_found_page(st, uri, headers).await);
    };
    let lang = detect_lang(uri, headers);
    let langs = news::languages(item);
    if langs.is_empty() {
        return Ok(not_found_page(st, uri, headers).await);
    }
    // `?lang=` picks the language of the page and, when the item is written in it, of the text.
    // Asked for a language it is not written in, the text is in English (or its first
    // language) and the rest of the page in the asked language. Without `?lang=` the page is
    // in the visitor's language. Either way the site language is not changed (see
    // `KeepSiteLang`), so a link to an item in another language does not stick the visitor in it.
    let fb = news::Fallback::Any;
    let Some(c) = card(st, &lang, item, fb) else {
        return Ok(not_found_page(st, uri, headers).await);
    };
    let text_lang = c["text_lang"].as_str().unwrap_or("en").to_string();
    let i18n = &st.app.i18n;
    let title = c["title"].as_str().unwrap_or_default().to_string();
    let summary = c["summary"].as_str().unwrap_or_default();
    let description: String = if summary.chars().count() > 300 {
        summary.chars().take(297).collect::<String>() + "..."
    } else {
        summary.to_string()
    };
    let head = Head {
        title: format!("{title} - {}", i18n.t(&lang, "page.title")),
        description: description.clone(),
        kind: if news::indexable(item) {
            Kind::Localized
        } else {
            Kind::NoIndex
        },
    };
    let (mut ctx, boot) = base(st, &lang, "news-item", head, uri, headers).await?;
    let site = public_base(st, headers);
    if langs.len() < LANGUAGES.len() {
        // Only the languages it exists in; the default is English or the first of them
        let href = |l: &str| format!("{site}{}?lang={l}", news::path(item));
        let mut alt: Vec<Value> = langs
            .iter()
            .map(|l| json!({ "hreflang": lang_tag(l), "href": href(l) }))
            .collect();
        let default = langs.iter().find(|l| **l == "en").unwrap_or(&langs[0]);
        alt.push(json!({ "hreflang": "x-default", "href": href(default) }));
        ctx.insert("alternates".into(), json!(alt));
        ctx.insert("canonical".into(), json!(href(&text_lang)));
    }
    let url = ctx
        .get("canonical")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{site}{}", news::path(item)));
    let zone = find_area(&item.area);
    let mut about = vec![];
    let mut crumbs = vec![
        json!({ "@type": "ListItem", "position": 1, "name": i18n.t(&lang, "nav.index"), "item": format!("{site}/") }),
        json!({ "@type": "ListItem", "position": 2, "name": i18n.t(&lang, "pages.news.title"), "item": format!("{site}/news") }),
    ];
    let country = zone.map(|z| z.0).or_else(|| find_country(&item.country));
    if let Some(cty) = country {
        let cname = i18n.t(&lang, &format!("countries.{}", cty.id));
        crumbs.push(json!({ "@type": "ListItem", "position": 3, "name": cname, "item": format!("{site}/news/{}", cty.id) }));
        about.push(json!({ "@type": "Country", "name": cname }));
    }
    if let Some((cty, a)) = zone {
        about.push(json!({ "@type": "Place", "name": format!("{} - {}", a.name, a.long), "url": format!("{site}/{}/{}", cty.id, a.name) }));
    }
    crumbs.push(json!({ "@type": "ListItem", "position": crumbs.len() + 1, "name": title }));
    let org = site_org(i18n, &lang, &site);
    let article = json!({
        "@type": "NewsArticle",
        "@id": format!("{url}#article"),
        "headline": title,
        "description": description,
        "articleBody": summary,
        "datePublished": c["published_iso"],
        "dateModified": c["updated_iso"],
        "inLanguage": lang_tag(&text_lang),
        "mainEntityOfPage": { "@id": format!("{url}#webpage") },
        "image": format!("{site}/img/og-image.png"),
        "author": org,
        "publisher": org,
        "about": about,
        "isAccessibleForFree": true,
    });
    set_modified(
        &mut ctx,
        &local_date(&market_tz(), item.updated).to_string(),
    );
    ld_graph(&mut ctx).push(article);
    ld_graph(&mut ctx).push(json!({ "@type": "BreadcrumbList", "itemListElement": crumbs }));
    ctx.insert("og_type".into(), json!("article"));
    ctx.insert("item".into(), c);
    let link = |i: &Option<NewsRow>| {
        i.as_ref()
            .and_then(|i| card(st, &lang, i, fb))
            .map(|c| json!({ "url": c["url"], "title": c["title"] }))
    };
    ctx.insert("prev".into(), json!(link(prev)));
    ctx.insert("next".into(), json!(link(next)));
    if let Some((cty, a)) = zone {
        ctx.insert("zone".into(), json!({ "name": a.name, "long": a.long, "url": format!("/{}/{}", cty.id, a.name), "country": cty.id }));
    }
    if let Some(cty) = country {
        ctx.insert("news_country".into(), json!(cty.id));
    }
    ctx.insert(
        "feed".into(),
        json!(feed_url(
            match zone {
                Some((_, a)) => Scope::Area(a.name),
                None => Scope::Europe,
            },
            &lang
        )),
    );
    let mut res = render(st, "news_item.html", finish(ctx, boot))?;
    res.extensions_mut().insert(KeepSiteLang);
    Ok(res)
}

fn xml_escape(s: &str) -> String {
    news::html_escape(s)
}

#[derive(Deserialize, Default)]
pub struct FeedQuery {
    area: Option<String>,
    country: Option<String>,
}

/// `/news/feed.xml?lang=sv&area=SE3`: Atom feed for news readers, Home Assistant's feed reader
/// and the like. `country=` or `area=` give that country's or zone's news, without them the
/// global news.
pub async fn feed(
    State(st): State<WebState>,
    uri: Uri,
    headers: HeaderMap,
    Query(q): Query<FeedQuery>,
) -> Response {
    let lang = detect_lang(&uri, &headers);
    let zone = q.area.as_deref().and_then(find_area);
    let cty = q.country.as_deref().and_then(find_country);
    let scope = match (zone, cty) {
        (Some((_, a)), _) => Scope::Area(a.name),
        (None, Some(c)) => Scope::Country(c.id),
        _ => Scope::Europe,
    };
    let items = match data::news(&st.app, filter(scope, PAGE_SIZE, None)).await {
        Ok(i) => i,
        Err(e) => return internal(e),
    };
    let i18n = &st.app.i18n;
    let site = public_base(&st, &headers);
    let title = match scope {
        Scope::Area(a) => format!("{} - {a}", i18n.t(&lang, "pages.news.title")),
        Scope::Country(c) => i18n.tf(
            &lang,
            "pages.news.country_title",
            &[("country", &i18n.t(&lang, &format!("countries.{c}")))],
        ),
        Scope::Europe => i18n.t(&lang, "pages.news.title"),
    };
    let html_url = match scope {
        Scope::Area(a) => format!("/{}/{a}", find_area(a).map(|z| z.0.id).unwrap_or_default()),
        Scope::Country(c) => format!("/news/{c}"),
        Scope::Europe => "/news".into(),
    };
    let updated = items.iter().map(|i| i.updated).max().unwrap_or(0);
    let self_url = format!("{site}{}", feed_url(scope, &lang));
    let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    xml.push_str(&format!(
        r#"<feed xmlns="http://www.w3.org/2005/Atom" xml:lang="{}"><title>{}</title><subtitle>{}</subtitle><id>{}</id><link rel="self" type="application/atom+xml" href="{}"/><link rel="alternate" type="text/html" href="{}"/><updated>{}</updated><author><name>{}</name><uri>{site}/</uri></author><icon>{site}/icon-192x192.png</icon>"#,
        lang_tag(&lang),
        xml_escape(&title),
        xml_escape(&i18n.t(&lang, "pages.news.description")),
        xml_escape(&format!("{site}{}", feed_path(scope))),
        xml_escape(&self_url),
        xml_escape(&format!("{site}{html_url}?lang={lang}")),
        crate::timeutil::iso_secs(ts(updated)),
        xml_escape(&i18n.t(&lang, "page.title")),
    ));
    for item in items.iter() {
        let Some(r) = news::render(item, &lang) else {
            continue;
        };
        let link = format!("{site}{}?lang={lang}", news::path(item));
        let content: String = r.html.iter().map(|p| format!("<p>{p}</p>")).collect();
        xml.push_str(&format!(
            r#"<entry><id>{}</id><title>{}</title><link rel="alternate" type="text/html" href="{}"/><published>{}</published><updated>{}</updated><summary>{}</summary><content type="html">{}</content></entry>"#,
            xml_escape(&format!("{site}{}", news::path(item))),
            xml_escape(&r.title),
            xml_escape(&link),
            crate::timeutil::iso_secs(ts(item.published)),
            crate::timeutil::iso_secs(ts(item.updated)),
            xml_escape(&r.summary),
            xml_escape(&content),
        ));
    }
    xml.push_str("</feed>");
    (
        [
            (header::CONTENT_TYPE, "application/atom+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        xml,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct ApiQuery {
    lang: Option<String>,
    area: Option<String>,
    country: Option<String>,
    day: Option<String>,
    min_importance: Option<i64>,
    before: Option<i64>,
    limit: Option<usize>,
}

fn api_json(status: StatusCode, body: Value) -> Response {
    let mut res = (status, axum::Json(body)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::HeaderValue::from_static("*"),
    );
    let cache = if status.is_success() {
        "public, max-age=300"
    } else {
        "no-store"
    };
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(cache),
    );
    res
}

fn api_err(status: StatusCode, msg: &str) -> Response {
    api_json(status, json!({ "status": "error", "details": msg }))
}

/// `GET /api/v2/news`: items newest first that exist in `lang` (default English), with their
/// text and the facts the writer sent (`data.facts`)
pub async fn api_list(State(st): State<WebState>, Query(q): Query<ApiQuery>) -> Response {
    let lang = q
        .lang
        .as_deref()
        .and_then(|l| LANGUAGES.iter().find(|x| **x == l))
        .copied()
        .unwrap_or("en");
    let area = match q.area.as_deref() {
        Some(a) => match find_area(a) {
            Some((_, a)) => Some(a.name.to_string()),
            None => return api_err(StatusCode::BAD_REQUEST, "unknown area"),
        },
        None => None,
    };
    // An empty `country=` gives the news about no particular country
    let country = match q.country.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(String::new()),
        Some(c) => match find_country(&c.to_ascii_lowercase()) {
            Some(c) => Some(c.id.to_string()),
            None => return api_err(StatusCode::BAD_REQUEST, "unknown country"),
        },
    };
    let day = match q.day.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(d) => match d.parse::<jiff::civil::Date>() {
            Ok(d) => Some(d.to_string()),
            Err(_) => return api_err(StatusCode::BAD_REQUEST, "day must be YYYY-MM-DD"),
        },
    };
    let f = NewsFilter {
        area,
        country,
        lang: None,
        day,
        // Items have importance 1-3
        min_importance: q.min_importance.unwrap_or(0).clamp(0, 4),
        before: q.before,
        limit: q.limit.unwrap_or(20).clamp(1, 100),
    };
    let Ok(items) = data::news(&st.app, f).await else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, "Query failed");
    };
    let out: Vec<Value> = items
        .iter()
        .filter_map(|i| {
            let r = news::render(i, lang)?;
            Some(json!({
                "id": i.id, "area": i.area, "country": i.country, "day": i.day,
                "published": i.published, "updated": i.updated, "importance": i.importance,
                "url": news::path(i), "title": r.title, "summary": r.summary,
                "ai_generated": news::ai_generated(i), "data": i.data,
            }))
        })
        .collect();
    api_json(
        StatusCode::OK,
        json!({ "status": "ok", "lang": lang, "data": out }),
    )
}

/// Why a request to the local news service is refused
pub(super) const NO_TOKEN_SET: &str =
    "the news service is closed: SPOTWEB_NEWS_TOKEN is not set or too short";
pub(super) const BAD_TOKEN: &str = "missing or wrong token";

/// Checks the news token of a request (`Authorization: Bearer …`), compared in constant time.
/// Loopback is not a boundary on a machine that runs other things, so without a token of at
/// least [`crate::NEWS_TOKEN_MIN`] characters in the configuration every request is refused.
pub(super) fn check_token(
    st: &WebState,
    headers: &HeaderMap,
) -> Result<(), (StatusCode, &'static str)> {
    let Some(token) = st.app.cfg.usable_news_token() else {
        return Err((StatusCode::SERVICE_UNAVAILABLE, NO_TOKEN_SET));
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let same = given.is_some_and(|given| {
        given.len() == token.len()
            && given
                .bytes()
                .zip(token.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    });
    if same {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, BAD_TOKEN))
    }
}

#[derive(Deserialize, Default)]
pub struct PushQuery {
    dry_run: Option<String>,
}

/// `POST /api/v2/news` on the local news service: add or replace a pushed item (see
/// [`news::PushedItem`]). Lets an editor or an external (AI) writer on the server publish news.
/// With `?dry_run=1` the item is checked and returned as it would be shown, but not stored.
pub async fn api_push(
    State(st): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<PushQuery>,
    body: axum::body::Bytes,
) -> Response {
    if let Err((status, why)) = check_token(&st, &headers) {
        return api_err(status, why);
    }
    let pushed: news::PushedItem = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    let row = match news::pushed_row(pushed, now_ms()) {
        Ok(r) => r,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, &e),
    };
    let id = row.id.clone();
    if matches!(q.dry_run.as_deref(), Some("1" | "true" | "yes")) {
        let check = row.id.clone();
        let existing = match st
            .app
            .db
            .run(move |c| Ok(crate::db::queries::news_get(c, &check)?))
            .await
        {
            Ok(e) => e,
            Err(_) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, "Query failed"),
        };
        let texts: Map<String, Value> = news::languages(&row)
            .iter()
            .filter_map(|l| Some((l.to_string(), json!(news::render(&row, l)?))))
            .collect();
        return api_json(
            StatusCode::OK,
            json!({
                "status": "ok",
                "dry_run": true,
                "id": id,
                "url": format!("/news/{id}"),
                "replaces": existing.is_some(),
                "indexed": news::indexable(&row),
                "item": row,
                "rendered": texts,
            }),
        );
    }
    let res = st
        .app
        .db
        .run(move |c| Ok(crate::db::queries::upsert_news(c, &[row])?))
        .await;
    st.app.cache.invalidate("news");
    match res {
        Ok(_) => api_json(
            StatusCode::OK,
            json!({ "status": "ok", "id": id, "url": format!("/news/{id}") }),
        ),
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "storing pushed news failed");
            api_err(StatusCode::INTERNAL_SERVER_ERROR, "Query failed")
        }
    }
}

/// `DELETE /api/v2/news/{id}` on the local news service: remove a pushed item
pub async fn api_delete(
    State(st): State<WebState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err((status, why)) = check_token(&st, &headers) {
        return api_err(status, why);
    }
    let res = st
        .app
        .db
        .run(move |c| Ok(crate::db::queries::news_delete(c, &id)?))
        .await;
    st.app.cache.invalidate("news");
    match res {
        Ok(0) => api_err(StatusCode::NOT_FOUND, "no item with that id"),
        Ok(_) => api_json(StatusCode::OK, json!({ "status": "ok" })),
        Err(_) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "Query failed"),
    }
}

/// Languages a list page shows items in: those of the items on its first page. In the
/// others it is empty (`noindex`).
fn list_languages(items: &[NewsRow]) -> Vec<&'static str> {
    LANGUAGES
        .iter()
        .copied()
        .filter(|l| items.iter().any(|i| news::languages(i).contains(l)))
        .collect()
}

/// A path in the sitemap, the day it last changed and the languages it exists in
pub type SitemapUrl = (String, Option<String>, Vec<&'static str>);

/// How long the news urls of the sitemap are kept. Publishing or removing an item empties the
/// `news` realm, so this only bounds how late an item drops out when it turns 30 days old.
const SITEMAP_TTL: Duration = Duration::from_secs(600);

/// News urls for the sitemap: the list pages in the languages they have items in, and the
/// indexable items of the last 30 days, with the day they last changed and their languages.
/// Cached, since it takes a query per country and nothing in the request changes the answer.
pub async fn sitemap_urls(st: &WebState) -> anyhow::Result<Arc<Vec<SitemapUrl>>> {
    st.app
        .cache
        .get_or_load_weighed(
            "news",
            "sitemap".to_string(),
            SITEMAP_TTL,
            |urls: &Vec<SitemapUrl>| urls.iter().map(|u| u.0.len() + 96).sum(),
            || load_sitemap_urls(st),
        )
        .await
}

async fn load_sitemap_urls(st: &WebState) -> anyhow::Result<Vec<SitemapUrl>> {
    let lists = st
        .app
        .db
        .run(move |c| {
            let mut out = vec![];
            let scopes = std::iter::once(Scope::Europe)
                .chain(COUNTRIES.iter().map(|c| Scope::Country(c.id)));
            for scope in scopes {
                let items = crate::db::queries::news_list(c, &filter(scope, PAGE_SIZE, None))?;
                let langs = list_languages(&items);
                if langs.is_empty() {
                    continue;
                }
                let path = match scope {
                    Scope::Country(id) => format!("/news/{id}"),
                    _ => "/news".to_string(),
                };
                let lastmod = items
                    .iter()
                    .map(|i| i.updated)
                    .max()
                    .map(|u| local_date(&market_tz(), u).to_string());
                out.push((path, lastmod, langs));
            }
            Ok(out)
        })
        .await?;
    let mut out = lists;
    let since = now_ms() - 30 * 24 * crate::timeutil::HOUR_MS;
    let items = st
        .app
        .db
        .run(move |c| {
            Ok(crate::db::queries::news_list(
                c,
                &NewsFilter {
                    limit: 1000,
                    ..Default::default()
                },
            )?)
        })
        .await?;
    for i in items
        .iter()
        .filter(|i| i.published >= since && news::indexable(i))
    {
        out.push((
            news::path(i),
            Some(local_date(&market_tz(), i.updated).to_string()),
            news::languages(i),
        ));
    }
    Ok(out)
}
