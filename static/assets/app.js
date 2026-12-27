/* spotweb 2 client. No build step, no framework.
 * Settings are stored in localStorage with the same keys as spotweb 1.x. */
(() => {
  "use strict";

  // Only set while the script runs for the first time, so read it before anything else
  const thisScript = document.currentScript;
  const apexSrc = thisScript ? thisScript.dataset.apexcharts : "";
  const apexNonce = thisScript ? thisScript.nonce : "";

  const bootEl = document.getElementById("sw-boot");
  if (!bootEl) return;
  const boot = JSON.parse(bootEl.textContent);
  const lang = boot.lang;
  const LOCALES = { sv: "sv-SE", nl: "nl-NL", no: "nb-NO", fi: "fi-FI", dk: "da-DK", es: "es-ES", fr: "fr-FR", de: "de-DE", it: "it-IT", pl: "pl-PL", pt: "pt-PT", en: "en-GB" };
  const locale = LOCALES[lang] || "en-GB";
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));

  const t = (key) => {
    const k = key.startsWith("common.") ? key : "common." + key;
    let v = boot.i18n;
    for (const p of k.split(".")) v = v && v[p];
    return typeof v === "string" ? v : key;
  };

  // ---------------------------------------------------------------- settings
  const store = {
    get: (k) => { try { return localStorage.getItem(k); } catch (_e) { return null; } },
    set: (k, v) => { try { localStorage.setItem(k, v); } catch (_e) { /* private mode */ } },
  };
  const defaultCurrency = (l) => ({ sv: "öre", no: "NOK", dk: "DKK", pl: "PLN" })[l] || "EUR";
  const defaultDecimals = (c) => (c === "öre" ? 1 : c === "EUR" ? 3 : 2);
  const num = (v, d) => { const n = parseFloat(v); return Number.isFinite(n) ? n : d; };

  const prefs = {};
  const loadPrefs = () => {
    prefs.currency = store.get("sw_currency") || defaultCurrency(lang);
    prefs.multiplier = num(store.get("sw_multiplier"), 1);
    prefs.factor = num(store.get("sw_factor"), 1);
    prefs.extra = num(store.get("sw_extra"), 0);
    prefs.decimals = Math.max(0, Math.min(10, Math.round(num(store.get("sw_decimals"), defaultDecimals(prefs.currency)))));
    prefs.pricefactor = store.get("sw_pricefactor") === "true";
  };
  loadPrefs();

  const rate = (cur) => {
    const c = cur === "öre" ? "SEK" : cur;
    if (c === "EUR") return 1;
    const r = boot.er && boot.er.entries ? boot.er.entries[c] : undefined;
    return r === undefined ? NaN : r;
  };

  /** ISO code of a currency setting (öre is shown in SEK/100) */
  const isoCur = (c) => (c === "öre" ? "SEK" : c);
  /** How prices are shown: currency (öre for SEK/100), with fees and factors or not, decimals */
  const prefsDisplay = () => ({ cur: prefs.currency, factor: prefs.pricefactor, decimals: prefs.decimals });
  /** currency/MWh (already converted to `d.cur`) -> number per kWh as shown (same math as 1.x processPrice) */
  const displayNum = (mwh, d) => {
    if (mwh === null || mwh === undefined || Number.isNaN(mwh)) return null;
    let p = mwh / 1000;
    if (d.factor) p = (p * prefs.multiplier + prefs.extra) * prefs.factor;
    if (d.cur === "öre") p *= 100;
    return Number.isFinite(p) ? p : null;
  };
  /** EUR/MWh -> price per kWh in the selected currency, converted with the latest rate (for today and tomorrow) */
  const priceNum = (eurMwh) => (eurMwh === null || eurMwh === undefined ? null : displayNum(eurMwh * rate(prefs.currency), prefsDisplay()));
  /** Price already converted to the selected currency (`fetchSpot(…, prefsIso())`), formatted */
  const prefsIso = () => isoCur(prefs.currency);
  const priceC = (mwh, d = prefsDisplay()) => { const p = displayNum(mwh, d); return p === null ? "-" : p.toFixed(d.decimals); };
  const priceCRounded = (mwh, d = prefsDisplay()) => { const p = displayNum(mwh, d); return p === null ? null : Number(p.toFixed(d.decimals)); };
  const price = (eurMwh) => {
    const p = priceNum(eurMwh);
    return p === null ? "-" : p.toFixed(prefs.decimals);
  };
  const priceRounded = (eurMwh) => {
    const p = priceNum(eurMwh);
    return p === null ? null : Number(p.toFixed(prefs.decimals));
  };
  const unit = () => prefs.currency + "/kWh";
  /** "Spot price" or "Custom price", depending on whether fees and factors are applied */
  const priceKind = () => t(prefs.pricefactor ? "price_kind.custom" : "price_kind.spot");
  const mwFmt = new Intl.NumberFormat(locale, { maximumFractionDigits: 0 });
  const mw = (v) => (v === null || v === undefined || Number.isNaN(v) ? "" : mwFmt.format(v));
  const timeFmt = new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" });
  const dayFmt = new Intl.DateTimeFormat(locale, { weekday: "short", day: "numeric", month: "short" });
  const hhmm = (ms) => timeFmt.format(new Date(ms));

  // --------------------------------------------------------------- rendering
  const renderStatic = () => {
    $$("[data-eur]").forEach((el) => { el.textContent = price(parseFloat(el.dataset.eur)); });
    $$("[data-unit]").forEach((el) => { el.textContent = unit(); });
    $$("[data-unit-currency]").forEach((el) => { el.textContent = prefs.currency === "öre" ? "SEK" : prefs.currency; });
    $$("[data-er-rate]").forEach((el) => { const r = rate(prefs.currency); el.textContent = Number.isFinite(r) ? r : "-"; });
    $$("[data-pref-show]").forEach((el) => { el.textContent = prefs[el.dataset.prefShow]; });
    const hint = t(prefs.pricefactor ? "price_kind.custom_hint" : "price_kind.spot_hint");
    $$("[data-price-kind]").forEach((el) => {
      el.textContent = priceKind();
      el.classList.toggle("is-custom", prefs.pricefactor);
      el.title = hint;
    });
    document.body.classList.toggle("pricefactor", prefs.pricefactor);
    document.body.classList.toggle("currency-eur", prefs.currency === "EUR");
    const warn = $("#pricefactor-warning");
    if (warn) {
      const show = prefs.pricefactor && !prefs.extra && (prefs.factor === 1 || !prefs.factor) && store.get("sw_warning_dismissed") !== "yes";
      warn.classList.toggle("hidden", !show);
    }
  };

  /** Rows `[[time, price, duration]]` for an area, used to roll "now" forward without reloading */
  const nowFromRows = (rows, now) => {
    const r = (rows || []).find((x) => x[0] <= now && x[0] + x[2] > now);
    return r ? r[1] : null;
  };
  // Today's and tomorrow's rows of an area overview (`boot.area`, `boot.areas[i]`, `boot.zones[n]`)
  const dayRows = (d) => (d && d.points ? d.points.map((p) => [p[0], p[1], d.interval]) : []);
  const areaRows = (a) => (a ? dayRows(a.today).concat(dayRows(a.tomorrow)) : []);
  /** Price of an area at `now` from whatever the page has loaded, `null` when it has nothing */
  const areaNow = (name, now) => {
    const sources = [boot.upcoming && boot.upcoming[name], boot.zones && areaRows(boot.zones[name])];
    for (const a of boot.areas || (boot.area ? [boot.area] : [])) if (a.name === name) sources.push(areaRows(a));
    for (const rows of sources) {
      const v = nowFromRows(rows, now);
      if (v !== null) return v;
    }
    return null;
  };
  // Whether a price shown on the page is not known for the current interval: the page's data
  // has run out (open since yesterday, or the tab slept), see the live updates at the end
  let missingNow = false;

  const renderNow = () => {
    const now = Date.now();
    const byArea = {};
    missingNow = false;
    $$("[data-now-area]").forEach((el) => {
      const n = el.dataset.nowArea;
      const v = (byArea[n] = areaNow(n, now));
      if (v !== null) el.innerHTML = `<span class="p" data-eur="${v}">${price(v)}</span>`;
      else missingNow = true;
    });
    $$("[data-now-country]").forEach((el) => {
      const c = (boot.countries || []).find((x) => x.id === el.dataset.nowCountry);
      if (!c) return;
      const vals = c.areas.map((a) => (a.name in byArea ? byArea[a.name] : areaNow(a.name, now))).filter((v) => v !== null);
      if (vals.length) {
        const v = vals.reduce((a, b) => a + b, 0) / vals.length;
        el.innerHTML = `<span class="p" data-eur="${v}">${price(v)}</span>`;
      }
    });
  };

  // ------------------------------------------------------------------ charts
  const charts = {};
  // Theme colors come from CSS variables in spotweb.css, which switch with prefers-color-scheme
  const lightMq = window.matchMedia ? window.matchMedia("(prefers-color-scheme: light)") : null;
  let theme = {};
  const readTheme = () => {
    const cs = getComputedStyle(document.documentElement);
    const v = (name) => cs.getPropertyValue(name).trim();
    theme = {
      mode: lightMq && lightMq.matches ? "light" : "dark",
      areas: [1, 2, 3, 4, 5].map((i) => `rgba(${v("--c" + i)},.9)`),
      text: v("--chart-text"), grid: v("--chart-grid"), zero: v("--chart-zero"),
      now: v("--chart-now"), nowText: v("--chart-now-text"), nowBg: v("--chart-now-bg"),
      c1: v("--chart-1"), c2: v("--chart-2"), c3: v("--chart-3"), zone: v("--chart-zone"),
      negative: v("--chart-negative"), positive: v("--chart-positive"),
    };
    const ramp = (name, fallback) => {
      const r = v(name).split(",").map((x) => x.trim()).filter((x) => /^#[0-9a-f]{6}$/i.test(x));
      return r.length >= 2 ? r : fallback;
    };
    theme.ramp = ramp("--ramp", ["#2b2418", "#ffd58a"]);
    theme.rampGreen = ramp("--ramp-green", ["#1f2a22", "#b5e39b"]);
    theme.rampCo2 = ramp("--ramp-co2", ["#1d2a24", "#ff6a4a"]);
    theme.rampBalance = ramp("--ramp-balance", ["#e0685f", "#2c2f3a", "#5fc07a"]);
  };
  readTheme();
  const areaColor = (a) => theme.areas[(a.color - 1) % theme.areas.length];
  const PSR_COLORS = {
    nuclear_0: "#f6c344", water_0: "#1890ff", water_1: "#0b4d8c", wind_0: "#7fd8ff", wind_1: "#3d8aa8", solar_0: "#ffe14d",
    gas_0: "#ff8a3d", coal_0: "#8d6e63", oil_0: "#6d4c41", peat_0: "#a1887f", other_0: "#9e9e9e", other_1: "#616161",
  };
  const baseChart = () => ({
    chart: { foreColor: theme.text, toolbar: { show: false }, height: 330, animations: { enabled: false }, background: "transparent", zoom: { enabled: false } },
    theme: { mode: theme.mode },
    yaxis: { forceNiceScale: true, labels: { formatter: (v) => (v === null || v === undefined ? "" : Number(v).toFixed(Math.min(prefs.decimals, 2))) } },
    xaxis: { type: "datetime", labels: { datetimeUTC: false } },
    legend: { show: true },
    stroke: { width: 3, curve: "stepline" },
    dataLabels: { enabled: false },
    tooltip: { theme: theme.mode, x: { format: "yyyy-MM-dd HH:mm" } },
    grid: { borderColor: theme.grid },
  });
  const nowAnnotation = (x) => ({
    xaxis: [{ x, borderColor: theme.now, label: { style: { color: theme.nowText, background: theme.nowBg }, text: t("chart.now") } }],
  });
  const minY = (series) => {
    let m = 0;
    for (const s of series) for (const p of s.data) if (p.y !== null && p.y < m) m = p.y;
    return m;
  };
  // Text alternative for a chart: per series lowest-highest value and average
  const chartSummary = (el, series, fmt) => {
    const head = el.closest("section");
    const title = head && head.querySelector("h1, h2, h3") ? head.querySelector("h1, h2, h3").textContent.trim() : "";
    const parts = series.map((s) => {
      const ys = (s.data || []).map((p) => p.y).filter((v) => typeof v === "number" && Number.isFinite(v));
      if (!ys.length) return "";
      const avg = ys.reduce((a, v) => a + v, 0) / ys.length;
      const f = s.fmt || fmt;
      return `${s.name}: ${f(Math.min(...ys))} – ${f(Math.max(...ys))}, ${t("a11y.average")} ${f(avg)}`;
    }).filter(Boolean);
    return [title, ...parts].filter(Boolean).join(". ");
  };
  const priceFmt = (v) => `${new Intl.NumberFormat(locale, { minimumFractionDigits: prefs.decimals, maximumFractionDigits: prefs.decimals }).format(v)} ${unit()}`;
  const mwText = (v) => `${mw(v)} MW`;
  // ApexCharts (about 540 kB) is loaded on demand, when the first chart of the page comes into
  // view. The page's nonce is passed on for browsers without 'strict-dynamic'.
  let apexLoading = null;
  const loadApex = () => {
    if (typeof ApexCharts !== "undefined") return Promise.resolve();
    if (!apexLoading) {
      apexLoading = new Promise((resolve, reject) => {
        const s = document.createElement("script");
        s.src = apexSrc;
        if (apexNonce) s.nonce = apexNonce;
        s.async = true;
        s.onload = () => resolve();
        s.onerror = () => { apexLoading = null; s.remove(); reject(new Error("Could not load ApexCharts")); };
        document.head.appendChild(s);
      });
    }
    return apexLoading;
  };
  // Latest options of charts that are not drawn yet, and the chart elements that have been in view
  const pending = {};
  const seen = new WeakSet();
  const showChart = (id) => loadApex().then(() => {
    const p = pending[id];
    if (!p) return;
    delete pending[id];
    const [el, options, fmt] = p;
    if (charts[id]) { charts[id].destroy(); delete charts[id]; }
    el.innerHTML = "";
    el.setAttribute("role", "img");
    el.setAttribute("aria-label", chartSummary(el, options.series, fmt));
    charts[id] = new ApexCharts(el, options);
    charts[id].render();
  }).catch((e) => console.error(e));
  const chartObserver = "IntersectionObserver" in window ? new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      chartObserver.unobserve(e.target);
      seen.add(e.target);
      showChart(e.target.dataset.chart);
    }
  }, { rootMargin: "200px" }) : null;
  const draw = (id, options, fmt = priceFmt) => {
    const el = $(`[data-chart="${id}"]`);
    if (!el || !apexSrc) return;
    const hasData = (options.series || []).some((s) => s.data && s.data.length);
    if (!hasData) {
      delete pending[id];
      if (charts[id]) { charts[id].destroy(); delete charts[id]; }
      el.innerHTML = `<div class="chart-empty muted">-</div>`;
      el.setAttribute("role", "img");
      el.setAttribute("aria-label", t("a11y.no_data"));
      return;
    }
    pending[id] = [el, options, fmt];
    if (seen.has(el) || !chartObserver) showChart(id);
    else chartObserver.observe(el);
  };
  const toSeries = (points, shift = 0) => points.map((p) => ({ x: p[0] + shift, y: priceRounded(p[1]) }));
  const unitTooltip = (o) => { o.tooltip.y = { formatter: (v) => (v === null || v === undefined ? "-" : `${Number(v).toFixed(prefs.decimals)} ${unit()}`) }; return o; };

  const currentSlot = (a) => {
    const now = Date.now();
    const r = areaRows(a).find((x) => x[0] <= now && x[0] + x[2] > now);
    return r ? r[0] : now;
  };

  const chartAreaToday = () => {
    const a = boot.area;
    if (!a) return;
    const day = 24 * 3600 * 1000;
    const series = [{ name: t("chart.today"), data: toSeries(a.today.points) }];
    if (a.tomorrow.points.length) {
      // Overlay tomorrow on today's axis, like 1.x
      const shift = a.today.points.length ? a.today.points[0][0] - a.tomorrow.points[0][0] : -day;
      series.push({ name: t("chart.tomorrow"), data: toSeries(a.tomorrow.points, shift) });
    }
    const o = unitTooltip(baseChart());
    o.series = series;
    o.colors = [theme.c1, theme.c2];
    o.yaxis.min = minY(series);
    o.xaxis.labels.format = "HH:mm";
    o.tooltip.x.format = "HH:mm";
    o.annotations = nowAnnotation(currentSlot(a));
    draw("area-today", o);
  };

  const chartAllAreas = (which) => {
    if (!boot.areas) return;
    const series = boot.areas.map((a) => ({ name: a.name, data: toSeries(a[which].points) }));
    const o = unitTooltip(baseChart());
    o.series = series;
    o.colors = boot.areas.map((a) => areaColor(a));
    o.yaxis.min = minY(series);
    o.xaxis.labels.format = "HH:mm";
    if (which === "today") o.annotations = nowAnnotation(currentSlot(boot.areas[0]));
    draw("all-" + which, o);
  };

  const chartProduction = () => {
    const p = boot.production;
    if (!p) return;
    const o = baseChart();
    o.chart.type = "bar";
    o.chart.stacked = true;
    o.plotOptions = { bar: { columnWidth: "95%" } };
    o.stroke = { width: 0 };
    o.fill = { opacity: 0.85 };
    o.series = p.series.map((s) => ({ name: t("generation.psr_" + s.key), data: s.data.map((v, i) => ({ x: p.times[i], y: v })) }));
    o.colors = p.series.map((s) => PSR_COLORS[s.key] || "#9e9e9e");
    o.yaxis = { labels: { formatter: (v) => mw(v) } };
    o.tooltip.y = { formatter: (v) => (mw(v) ? `${mw(v)} MW` : "") };
    o.annotations = { yaxis: [{ y: 0, borderColor: theme.zero, strokeDashArray: 0 }] };
    draw("production", o, mwText);
  };

  const chartNet = () => {
    if (!boot.net) return;
    const o = baseChart();
    o.chart.type = "bar";
    o.stroke = { width: 0 };
    o.plotOptions = { bar: { columnWidth: "95%", colors: { ranges: [{ from: -1e9, to: 0, color: theme.negative }, { from: 0, to: 1e9, color: theme.positive }] } } };
    o.series = [{ name: t("chart.net_production"), data: boot.net.map((r) => ({ x: r[0], y: r[1] })) }];
    o.yaxis = { labels: { formatter: (v) => mw(v) } };
    o.tooltip.y = { formatter: (v) => (mw(v) ? `${mw(v)} MW` : "") };
    o.legend = { show: false };
    draw("net", o, mwText);
  };

  // Power flows of an area or country: net export per neighbour (negative is import)
  const zoneCountry = {};
  for (const c of boot.countries || []) for (const a of c.areas || []) zoneCountry[a.name] = c.id;
  const flowItems = (inside, group) => {
    const by = {};
    for (const f of (boot.flows && boot.flows.borders) || []) {
      const fi = inside(f.from), ti = inside(f.to);
      if (fi === ti) continue;
      const other = group(fi ? f.to : f.from);
      by[other] = (by[other] || 0) + (fi ? f.value : -f.value);
    }
    return Object.entries(by).map(([name, value]) => ({ name, value })).sort((a, b) => Math.abs(b.value) - Math.abs(a.value));
  };
  // `label(name)` gives the HTML for the neighbour, usually a link
  const flowListHtml = (items, label) => {
    if (!items.length) return `<li class="muted">${t("map.no_flows")}</li>`;
    const max = Math.max(1, ...items.map((f) => Math.abs(f.value)));
    return items.map((f) => {
      const v = Math.abs(f.value), none = v < 1, imp = !none && f.value < 0;
      const dir = none ? "" : imp ? t("map.import") : t("map.export");
      return `<li class="${none ? "" : imp ? "is-import" : "is-export"}"><span class="flow-dir" aria-hidden="true">${none ? "·" : imp ? "&larr;" : "&rarr;"}</span>${label(f.name)}<span class="muted small">${esc(dir)}</span><span class="flow-bar"><span style="width:${(v / max) * 50}%"></span></span><span class="num">${mw(v)} MW</span></li>`;
    }).join("");
  };
  const flowNetText = (items) => {
    if (!items.length) return "";
    const net = items.reduce((a, f) => a + f.value, 0);
    return `· ${net < 0 ? t("map.net_import") : t("map.net_export")} ${mw(Math.abs(net))} MW`;
  };
  const flowsUpdatedText = () => {
    const upd = boot.flows && boot.flows.updated;
    return upd ? `${t("map.flows_updated")} ${dayFmt.format(new Date(upd))} ${hhmm(upd)}` : t("map.no_flows");
  };
  // Neighbours on a country page are countries, or a zone that is not ours (GB, IT)
  const zoneCountryIds = new Set(Object.values(zoneCountry));
  const neighbourName = (n) => (boot.area || !zoneCountryIds.has(n) ? n : t("countries." + n));
  const neighbourHref = (n) => {
    if (!boot.area) return zoneCountryIds.has(n) ? `/${n}` : null;
    return zoneCountry[n] ? `/${zoneCountry[n]}/${encodeURIComponent(n)}` : null;
  };

  const flowCard = () => {
    const el = $("[data-flows-list]");
    if (!el || !boot.flows) return;
    const inside = boot.area ? (z) => z === boot.area.name : (z) => zoneCountry[z] === boot.country.id;
    const group = boot.area ? (z) => z : (z) => zoneCountry[z] || z;
    const items = flowItems(inside, group);
    el.innerHTML = flowListHtml(items, (n) => {
      const href = neighbourHref(n);
      return href ? `<a href="${esc(href)}">${esc(neighbourName(n))}</a>` : `<span>${esc(neighbourName(n))}</span>`;
    });
    $("[data-flows-total]").textContent = flowNetText(items);
    $("[data-flows-updated]").textContent = flowsUpdatedText();
  };

  const FLOW_COLORS = ["#4e79a7", "#f28e2b", "#59a14f", "#e15759", "#76b7b2", "#edc948", "#b07aa1", "#ff9da7", "#9c755f", "#bab0ac"];
  const chartFlows = () => {
    const f = boot.area_flows;
    if (!f || !f.series) return;
    const o = baseChart();
    o.chart.type = "line";
    o.chart.stacked = true;
    o.chart.stackOnlyBar = true;
    o.plotOptions = { bar: { columnWidth: "95%" } };
    const pts = (vals) => vals.map((v, i) => ({ x: f.times[i], y: v }));
    o.series = f.series.map((s) => ({ name: neighbourName(s.name), type: "bar", data: pts(s.values) }));
    if (o.series.length) o.series.push({ name: t("map.flow_sum"), type: "line", data: pts(f.net) });
    o.colors = f.series.map((_s, i) => FLOW_COLORS[i % FLOW_COLORS.length]).concat([theme.text]);
    o.stroke = { width: f.series.map(() => 0).concat([2]), curve: "stepline" };
    o.fill = { opacity: f.series.map(() => 0.85).concat([1]) };
    o.yaxis = { labels: { formatter: (v) => mw(v) } };
    o.tooltip.shared = true;
    o.tooltip.intersect = false;
    o.tooltip.y = { formatter: (v) => (v === null || v === undefined ? "" : `${mw(v)} MW`) };
    o.annotations = { yaxis: [{ y: 0, borderColor: theme.zero, strokeDashArray: 0 }] };
    draw("flows", o, mwText);
  };

  // API helpers
  const isoDate = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const apiCache = {};
  /** Prices in `cur`/MWh. Other currencies than EUR are converted by the server with the ECB rate of each day,
   * so history is not converted with today's rate. */
  const fetchSpot = (area, period, start, end, cur = "EUR") => {
    const q = { area, period, startDate: start, endDate: end };
    if (cur !== "EUR") q.currency = cur;
    const url = `/api/v2/spot?${new URLSearchParams(q)}`;
    if (!apiCache[url]) {
      // A failed request is forgotten, so the next draw tries again
      apiCache[url] = fetch(url)
        .then((r) => { if (r.status >= 500) throw new Error(`${url}: HTTP ${r.status}`); return r.json(); })
        .then((j) => (j.status === "ok" ? j.data : []))
        .catch((e) => { delete apiCache[url]; throw e; });
    }
    return apiCache[url];
  };
  const tomorrowIso = () => { const d = new Date(); d.setDate(d.getDate() + 1); return isoDate(d); };
  const monthName = (ms) => { const d = new Date(ms); return `${t("months." + d.getMonth())} ${d.getFullYear()}`; };

  // Long-term tables: EUR as published, the local currency of the country, or the selected currency.
  // `sw_longterm_currency` is "EUR" or "local"; unset follows the selected currency.
  const localCur = () => (boot.country && boot.country.currency) || "EUR";
  const longtermCur = () => {
    const v = store.get("sw_longterm_currency");
    if (v === "EUR") return "EUR";
    if (v === "local") return localCur();
    return prefsIso();
  };
  /** How the long-term table shows `cur`: like the settings when it is the selected currency, else the plain spot price */
  const longtermDisplay = (cur) => (cur === prefsIso() ? prefsDisplay() : { cur, factor: false, decimals: defaultDecimals(cur) });
  const longtermControls = (cur) => {
    const box = $("[data-longterm-currency]");
    if (!box) return;
    const choices = [...new Set(["EUR", localCur(), prefsIso()])];
    const seg = $(".segmented", box);
    seg.classList.toggle("hidden", choices.length < 2);
    seg.innerHTML = choices.map((c) => `<button type="button" data-cur="${esc(c)}" aria-pressed="${c === cur}">${esc(c)}</button>`).join("");
    const d = longtermDisplay(cur);
    const u = `${d.cur}/kWh`;
    let note;
    if (cur === "EUR") note = t("longtermchart.note_eur");
    else note = t("longtermchart.note_converted").replace("{currency}", cur);
    if (prefs.pricefactor && !d.factor) note += " " + t("longtermchart.note_no_fees");
    const el = $("[data-longterm-note]", box);
    el.textContent = `${t("longtermchart.values_in")} ${u}. ${note}`;
    el.classList.toggle("is-converted", cur !== "EUR");
    box.hidden = false;
  };
  let longtermRedraw = null;
  document.addEventListener("click", (e) => {
    const b = e.target.closest && e.target.closest("[data-longterm-currency] button[data-cur]");
    if (!b) return;
    const c = b.dataset.cur;
    if (c === "EUR") store.set("sw_longterm_currency", "EUR");
    else if (c === localCur()) store.set("sw_longterm_currency", "local");
    else { try { localStorage.removeItem("sw_longterm_currency"); } catch (_e) { /* private mode */ } }
    if (longtermRedraw) safe(longtermRedraw);
  });

  /** Formats and units for the long-term chart, following the table's currency choice. With converted prices,
   * `rows` (the server's monthly rows, which carry the average rate) adds the exchange rate on a second axis. */
  const longtermChart = (id, series, colors, d, rows) => {
    const u = `${d.cur}/kWh`;
    const nf = new Intl.NumberFormat(locale, { minimumFractionDigits: d.decimals, maximumFractionDigits: d.decimals });
    const fmt = (v) => `${nf.format(v)} ${u}`;
    const o = baseChart();
    const priceAxis = o.yaxis;
    priceAxis.labels.formatter = (v) => (v === null || v === undefined ? "" : Number(v).toFixed(Math.min(d.decimals, 2)));
    priceAxis.min = minY(series);
    o.series = series;
    o.colors = colors;
    o.stroke = { width: 2, curve: "smooth" };
    o.tooltip.x.format = "MMM yyyy";
    const priceTip = (v) => (v === null || v === undefined ? "-" : `${Number(v).toFixed(d.decimals)} ${u}`);
    o.tooltip.y = { formatter: priceTip };
    const iso = isoCur(d.cur);
    const rated = iso !== "EUR" && (rows || []).filter((r) => typeof r.rate === "number" && Number.isFinite(r.rate));
    if (rated && rated.length) {
      const ru = `${iso}/EUR`;
      const rf = new Intl.NumberFormat(locale, { minimumFractionDigits: 4, maximumFractionDigits: 4 });
      const rateFmt = (v) => `${rf.format(v)} ${ru}`;
      const rateName = `${t("longtermchart.rate")} (${ru})`;
      o.series = series.concat([{ name: rateName, fmt: rateFmt, data: rated.map((r) => ({ x: r.time, y: r.rate })) }]);
      o.colors = colors.concat([theme.text]);
      o.stroke = { width: series.map(() => 2).concat([1.5]), curve: "smooth", dashArray: series.map(() => 0).concat([5]) };
      priceAxis.seriesName = series.map((s) => s.name);
      const dec = Math.max(...rated.map((r) => r.rate)) >= 100 ? 0 : 2;
      o.yaxis = [priceAxis, {
        seriesName: rateName, opposite: true, forceNiceScale: true,
        title: { text: ru, style: { color: theme.text, fontWeight: 400 } },
        labels: { formatter: (v) => (v === null || v === undefined ? "" : Number(v).toFixed(dec)) },
      }];
      const n = series.length;
      o.tooltip.y = { formatter: (v, ctx) => (ctx && ctx.seriesIndex === n ? (v === null || v === undefined ? "-" : rateFmt(v)) : priceTip(v)) };
    }
    draw(id, o, fmt);
  };

  const longtermArea = async (a) => {
    const cur = longtermCur(), d = longtermDisplay(cur);
    const data = await fetchSpot(a.name, "monthly", "2021-01-01", tomorrowIso(), cur);
    // Months as rows, years as columns
    const years = [...new Set(data.map((r) => new Date(r.time).getFullYear()))].sort();
    const cell = (y, m) => { const r = data.find((x) => { const z = new Date(x.time); return z.getFullYear() === y && z.getMonth() === m; }); return r ? priceC(r.price, d) : "-"; };
    let html = `<thead><tr><th>${t("longtermchart.month")}</th>${years.map((y) => `<th class="num">${y}</th>`).join("")}</tr></thead><tbody>`;
    for (let m = 0; m < 12; m++) html += `<tr><td>${t("months." + m)}</td>${years.map((y) => `<td class="num">${cell(y, m)}</td>`).join("")}</tr>`;
    $("#longterm-table").innerHTML = html + "</tbody>";
    longtermControls(cur);
    longtermChart("longterm-area", [{ name: a.name, data: data.map((r) => ({ x: r.time, y: priceCRounded(r.price, d) })) }], [theme.c1], d, data);
  };

  const chartLongTermArea = async () => {
    const a = boot.area;
    if (!a || !$('[data-chart="longterm-area"]')) return;
    longtermRedraw = () => longtermArea(a);
    await longtermArea(a);
  };

  const longtermCountry = async () => {
    const cur = longtermCur(), d = longtermDisplay(cur);
    const sets = await Promise.all(boot.areas.map((a) => fetchSpot(a.name, "monthly", "2021-01-01", tomorrowIso(), cur)));
    const months = [...new Set(sets.flat().map((r) => r.time))].sort((a, b) => b - a);
    let html = `<thead><tr><th>${t("longtermchart.month")}</th>${boot.areas.map((a) => `<th class="num">${a.name}</th>`).join("")}</tr></thead><tbody>`;
    for (const m of months) {
      html += `<tr><td>${monthName(m)}</td>${sets.map((s) => { const r = s.find((x) => x.time === m); return `<td class="num">${r ? priceC(r.price, d) : "-"}</td>`; }).join("")}</tr>`;
    }
    $("#longterm-table").innerHTML = html + "</tbody>";
    longtermControls(cur);
    longtermChart("longterm-country",
      boot.areas.map((a, i) => ({ name: a.name, data: sets[i].map((r) => ({ x: r.time, y: priceCRounded(r.price, d) })) })),
      boot.areas.map((a) => areaColor(a)), d, sets.reduce((a, b) => (b.length > a.length ? b : a), []));
  };

  const chartLongTermCountry = async () => {
    if (!boot.areas || !$('[data-chart="longterm-country"]')) return;
    longtermRedraw = longtermCountry;
    await longtermCountry();
  };

  const chartThirtyDays = async () => {
    const a = boot.area;
    if (!a || !$('[data-chart="thirty-days"]')) return;
    const start = new Date(Date.now() - 30 * 24 * 3600 * 1000);
    const compare = $("#compare-select") ? $("#compare-select").value : "";
    const names = [a.name].concat(compare ? [compare] : []);
    const sets = await Promise.all(names.map((n) => fetchSpot(n, "daily", isoDate(start), tomorrowIso(), prefsIso())));
    const o = unitTooltip(baseChart());
    o.series = names.map((n, i) => ({ name: n, data: sets[i].map((r) => ({ x: r.time, y: priceCRounded(r.price) })) }));
    o.stroke = { width: 2, curve: "smooth" };
    o.colors = [theme.c1, theme.c3];
    o.tooltip.x.format = "yyyy-MM-dd";
    o.yaxis.min = minY(o.series);
    const midnight = new Date(); midnight.setHours(0, 0, 0, 0);
    o.annotations = nowAnnotation(midnight.getTime());
    draw("thirty-days", o);
  };

  // Cheapest unbroken run of at least `hours` among `rows` ([start, price, ms]) that end after
  // now, like /api/v2/cheapest with consecutive=true
  const cheapestRun = (rows, hours) => {
    const now = Date.now();
    const ahead = rows.filter((r) => r[0] + r[2] > now);
    const ms = hours * 3600 * 1000;
    let best = null;
    for (let i = 0; i < ahead.length; i++) {
      let sum = 0, dur = 0, j = i;
      while (j < ahead.length && dur < ms) {
        if (j > i && ahead[j][0] !== ahead[j - 1][0] + ahead[j - 1][2]) break;
        sum += ahead[j][1] * ahead[j][2]; dur += ahead[j][2]; j++;
      }
      if (dur >= ms && (!best || sum / dur < best.avg)) best = { start: ahead[i][0], end: ahead[i][0] + dur, avg: sum / dur };
    }
    return best;
  };
  const cheapestHtml = (rows, withUnit = true) => [[1, "overview.cheapest_hour"], [3, "overview.cheapest_3h"]].map(([h, key]) => {
    const b = cheapestRun(rows, h);
    return b ? `${t(key)}: <strong>${dayFmt.format(new Date(b.start))} ${hhmm(b.start)}&ndash;${hhmm(b.end)}</strong> (${price(b.avg)}${withUnit ? ` ${unit()}` : ""})` : "";
  }).filter(Boolean).join("<br>");

  /** Today/tomorrow table with bars, plus the cheapest periods ahead */
  const priceTable = () => {
    const a = boot.area;
    const table = $("#price-table");
    if (!a || !table) return;
    const rows = areaRows(a).concat(a.tomorrow.points.map((p) => [p[0], p[1], a.tomorrow.interval]));
    if (!rows.length) { table.innerHTML = ""; return; }
    const vals = rows.map((r) => r[1]);
    const lo = Math.min(...vals), hi = Math.max(...vals);
    const now = Date.now();
    let html = `<thead><tr><th>${t("chart.time")}</th><th class="num">${priceKind()} <small>(${unit()})</small></th><th></th></tr></thead><tbody>`;
    let lastDay = "";
    for (const r of rows) {
      const day = dayFmt.format(new Date(r[0]));
      if (day !== lastDay) { html += `<tr><th colspan="3">${day}</th></tr>`; lastDay = day; }
      const frac = hi > lo ? (r[1] - lo) / (hi - lo) : 0.5;
      const hue = Math.round(120 - 120 * frac);
      const cur = r[0] <= now && r[0] + r[2] > now ? ' class="current"' : "";
      html += `<tr${cur}><td>${hhmm(r[0])}&ndash;${hhmm(r[0] + r[2])}</td><td class="num">${price(r[1])}</td><td style="width:40%"><span class="bar" style="width:${Math.max(2, frac * 100)}%;background:hsl(${hue},70%,50%)"></span></td></tr>`;
    }
    table.innerHTML = html + "</tbody>";
    const curRow = $("tr.current", table);
    if (curRow && table.parentElement) table.parentElement.scrollTop = Math.max(0, curRow.offsetTop - 60);

    const box = $("#cheapest");
    if (box) box.innerHTML = cheapestHtml(rows);
  };

  // ----------------------------------------------------------- custom page
  const custom = async () => {
    const form = $("#custom-form");
    if (!form) return;
    const run = async () => {
      const fd = new FormData(form);
      const params = new URLSearchParams({ area: fd.get("area"), period: fd.get("period"), startDate: fd.get("startDate"), endDate: fd.get("endDate") });
      // Converted by the server with the rate of each day
      const conv = new URLSearchParams(params);
      if (prefsIso() !== "EUR") conv.set("currency", prefsIso());
      const res = await fetch(`/api/v2/spot?${conv}`).then((r) => r.json());
      const data = res.status === "ok" ? res.data : [];
      const err = $("#custom-error");
      if (err) { err.textContent = res.status === "ok" ? "" : res.details || t("custom.error"); err.classList.toggle("hidden", res.status === "ok"); }
      $("#custom-result").classList.remove("hidden");
      $("#custom-permalink").href = `/custom?${params}`;
      $("#custom-json").href = `/api/v2/spot?${params}`;
      const avg = data.length ? data.reduce((a, r) => a + r.price, 0) / data.length : null;
      $("#custom-avg").textContent = `${priceC(avg)} ${unit()}`;
      $("#custom-min").textContent = `${priceC(data.length ? Math.min(...data.map((r) => r.min)) : null)} ${unit()}`;
      $("#custom-max").textContent = `${priceC(data.length ? Math.max(...data.map((r) => r.max)) : null)} ${unit()}`;
      const fmt = (ms) => (ms === null ? t("custom.total") : new Date(ms).toLocaleString(locale));
      let html = `<thead><tr><th>${t("custom.datetime")}</th><th class="num">${priceKind()}</th><th class="num">${t("custom.min")}</th><th class="num">${t("custom.max")}</th><th>${t("customize.unit")}</th></tr></thead><tbody>`;
      const shown = data.slice(0, 5000);
      for (const r of shown) html += `<tr><td>${fmt(r.time)}</td><td class="num">${priceC(r.price)}</td><td class="num">${priceC(r.min)}</td><td class="num">${priceC(r.max)}</td><td>${unit()}</td></tr>`;
      $("#custom-table").innerHTML = html + "</tbody>";
      const csv = [`# Source: ${res.source || "ENTSO-E Transparency Platform (https://transparency.entsoe.eu/)"}. ${prefsIso() === "EUR" ? "EUR, not converted" : `Converted to ${unit()} with the ECB reference rate of each day by spotweb`}`, prefs.pricefactor
        ? `# Custom price: ((spot * ${prefs.multiplier}) + ${prefs.extra}) * ${prefs.factor}`
        : "# Spot price, without fees or taxes", "time,price,min,max,unit"].concat(data.map((r) => [r.time === null ? "" : new Date(r.time).toISOString(), priceC(r.price), priceC(r.min), priceC(r.max), unit()].join(","))).join("\n");
      $("#custom-csv").href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
      const o = unitTooltip(baseChart());
      o.series = [{ name: fd.get("area"), data: data.filter((r) => r.time !== null).map((r) => ({ x: r.time, y: priceCRounded(r.price) })) }];
      o.stroke = { width: 2, curve: fd.get("period") === "hourly" ? "stepline" : "smooth" };
      o.colors = [theme.c1];
      o.yaxis.min = minY(o.series);
      draw("custom", o);
    };
    form.addEventListener("submit", (e) => { e.preventDefault(); history.replaceState(null, "", `/custom?${new URLSearchParams(new FormData(form))}`); run(); });
    customRun = run;
    if (boot.form && boot.form.auto) run();
  };
  let customRun = null;

  // ---------------------------------------------------- home assistant page
  const hass = () => {
    const el = $("#hass-conf");
    if (!el) return;
    const sel = $("#ha-area");
    const area = sel.value;
    const interval = sel.selectedOptions[0].dataset.interval;
    const cur = prefs.currency === "öre" ? "SEK" : prefs.currency;
    const extra = prefs.pricefactor ? prefs.extra : 0;
    const factor = prefs.pricefactor ? prefs.factor : 1;
    const multiplier = prefs.pricefactor ? prefs.multiplier : 1;
    const decimals = Math.max(prefs.decimals, 3);
    el.textContent = `rest:
  - scan_interval: 180
    resource: ${el.dataset.base}/api/v2/hass?currency=${cur}&area=${area}&multiplier=${multiplier}&extra=${extra}&factor=${factor}&decimals=${decimals}&interval=${interval}
    sensor:
      - name: "Spotprice Now"
        unique_id: "56k_spotprice_now"
        value_template: "{{ value_json.now }}"
        availability: "{{ value_json.now | is_number }}"
        unit_of_measurement: "${cur}/kWh"
        state_class: "measurement"
        json_attributes:
          - data
          - avg
          - min
          - max
          - avg_tomorrow
          - min_tomorrow
          - max_tomorrow
          - avg_yesterday
          - min_yesterday
          - max_yesterday`;
    // The chart shows prices in the minor unit (öre, cent) where the currency has a common one
    const sub = { SEK: "öre", NOK: "øre", DKK: "øre", EUR: "c", PLN: "gr", CZK: "h", RON: "bani", GBP: "p", CHF: "Rp" }[cur];
    const scale = sub ? 100 : 1;
    const chartUnit = `${sub || cur}/kWh`;
    // Colour thresholds at 70 and 120 EUR/MWh spot, with the same fees and factors as the sensor
    const threshold = (eurMwh) => {
      const p = ((eurMwh * rate(cur)) / 1000 * multiplier + extra) * factor * scale;
      return Number.isFinite(p) ? Number(p.toFixed(sub ? 0 : 2)) : eurMwh;
    };
    const mul = scale === 1 ? "" : ` * ${scale}`;
    $("#apex-conf").textContent = `type: custom:apexcharts-card
experimental:
  color_threshold: true
graph_span: 2day
update_interval: 2m
now:
  show: true
  label: Now
  color: gray
span:
  offset: '+0day'
  start: day
yaxis:
  - id: primary
    decimals: ${sub ? 0 : 2}
    min: '~0'
header:
  show: true
  title: Electricity Price - Today and tomorrow
  show_states: true
  colorize_states: true
all_series_config:
  color_threshold:
    - value: 0
      color: green
    - value: ${threshold(70)}
      color: orange
    - value: ${threshold(120)}
      color: red
  unit: '${chartUnit}'
  type: line
  stroke_width: 0
  show:
    legend_value: false
    in_header: true
    header_color_threshold: true
series:
  - entity: sensor.spotprice_now
    type: column
    name: Right now
    show:
      extremas: true
      in_header: before_now
    data_generator: >
      return entity.attributes.data.map(e => [Date.parse(e.st), parseFloat(e.p)${mul}]);
  - entity: sensor.spotprice_now
    name: Today (avg)
    data_generator: >
      return [[new Date(), parseFloat(entity.attributes.avg)${mul}]]
  - entity: sensor.spotprice_now
    name: Tomorrow (avg)
    data_generator: >
      return [[new Date(), parseFloat(entity.attributes.avg_tomorrow)${mul}]]`;
  };

  // ------------------------------------------------------------- start page map
  // Sequential ramp (one hue, cheap blends into the background, expensive stands out), from `--ramp`
  const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
  const rampColor = (f, ramp = theme.ramp) => {
    const x = Math.max(0, Math.min(1, f)) * (ramp.length - 1);
    const i = Math.min(ramp.length - 2, Math.floor(x));
    const a = hexRgb(ramp[i]), b = hexRgb(ramp[i + 1]), k = x - i;
    return `rgb(${a.map((v, j) => Math.round(v + (b[j] - v) * k)).join(",")})`;
  };
  // Smallest price range (EUR/MWh) the map's colour ramp spans
  const MIN_SPAN = 30;
  const SVG_NS = "http://www.w3.org/2000/svg";
  const svgEl = (tag, attrs, parent) => {
    const el = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs || {})) el.setAttribute(k, v);
    if (parent) parent.appendChild(el);
    return el;
  };
  const esc = (s) => String(s === null || s === undefined ? "" : s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  const NORDIC = ["sv", "no", "fi", "dk"];

  const map = { ready: false, selected: null, view: null };
  const zoneNow = (name) => areaNow(name, Date.now());
  // Price of a zone at the time chosen on the slider (`map.time`), or right now
  const zoneAt = (name) => {
    if (map.time === null || map.time === undefined) return zoneNow(name);
    const z = boot.zones[name];
    if (!z) return null;
    for (const d of [z.today, z.tomorrow]) {
      const p = d && d.points.find((x) => x[0] <= map.time && map.time < x[0] + d.interval);
      if (p) return p[1];
    }
    return null;
  };
  // Net flow per border at the chosen time: the latest values when live, otherwise the hourly
  // average of that hour. There are no flows for the future.
  const HOUR = 3600000;
  // Hourly net values per border at `time` from a `{times, borders: [{a, b, values}]}` series
  const hourOf = (time) => time - (((time % HOUR) + HOUR) % HOUR);
  const bordersAt = (series, time, extra) => {
    const i = series ? series.times.indexOf(hourOf(time)) : -1;
    if (i < 0) return [];
    const out = [];
    for (const b of series.borders) {
      const v = b.values[i];
      if (v === null || v === undefined) continue;
      out.push(Object.assign(v >= 0 ? { from: b.a, to: b.b, value: v } : { from: b.b, to: b.a, value: -v }, extra));
    }
    return out;
  };
  // Physical flows up to now; after that the day-ahead plan (scheduled commercial exchange)
  const mapBorders = () => {
    if (map.time === null || map.time === undefined) return (boot.flows && boot.flows.borders) || [];
    const physical = map.time < Date.now() ? bordersAt(boot.flow_hours, map.time) : [];
    return physical.length ? physical : bordersAt(boot.plan && boot.plan.schedule, map.time, { planned: true });
  };
  // Day-ahead plan for one direction at a time: scheduled MW from `from` to `to` (negative is the
  // other way) and the capacity in that direction, either `null` when not published
  const planAt = (from, to, time) => {
    const p = boot.plan;
    if (!p) return { scheduled: null, capacity: null };
    const h = hourOf(time);
    let scheduled = null, capacity = null;
    const i = p.schedule.times.indexOf(h);
    for (const b of i < 0 ? [] : p.schedule.borders) {
      const v = b.values[i];
      if (v === null || v === undefined) continue;
      if (b.a === from && b.b === to) scheduled = v;
      else if (b.a === to && b.b === from) scheduled = -v;
    }
    const j = p.capacity.times.indexOf(h);
    const d = j < 0 ? null : p.capacity.directions.find((x) => x.from === from && x.to === to);
    if (d && d.values[j] !== null && d.values[j] !== undefined) capacity = d.values[j];
    return { scheduled, capacity };
  };
  const zoneLabel = (name) => (boot.zones[name] ? `${name} – ${boot.zones[name].long}` : `${name} – ${(boot.neighbours || {})[name] || ""}`);

  // Map layers: the price at the chosen time, or a value of the latest measured production
  // (shares and carbon intensity of the production in the zone, net balance)
  const LAYERS = ["price", "renewable", "fossil_free", "co2", "balance"];
  // A shared link carries the view, layer and time of the map it was shared from (`?view=europe&layer=co2&at=<ms>`);
  // they apply to this visit and do not change the visitor's own choices
  const urlParams = new URLSearchParams(location.search);
  map.layer = [urlParams.get("layer"), store.get("sw_map_layer")].find((l) => LAYERS.includes(l)) || "price";
  const layerValue = (name, layer = map.layer) => {
    if (layer === "price") return zoneAt(name);
    const gl = boot.zones[name] && boot.zones[name].gl;
    if (!gl) return null;
    const v = layer === "balance" ? (gl.load === null || gl.load === undefined ? null : gl.net) : gl[layer];
    return v === undefined ? null : v;
  };
  const layerText = (name, layer = map.layer) => {
    const v = layerValue(name, layer);
    if (layer === "price") return price(v);
    if (v === null) return "-";
    if (layer === "co2") return mw(v);
    if (layer === "balance") return `${v > 0 ? "+" : ""}${mw(v)}`;
    return `${Math.round(v)} %`;
  };
  const layerUnit = (layer = map.layer) => ({ price: unit(), co2: "g/kWh", balance: "MW" })[layer] || "";
  // Fixed scales, so that zones and days can be compared: 0-100 %, 0-700 g/kWh
  const CO2_MAX = 700;

  const mapSetup = () => {
    const app = $("#map-app");
    if (!app || !boot.zones) return false;
    const svg = $("svg.zone-map", app);
    map.app = app;
    map.svg = svg;
    map.wrap = $(".map-wrap", app);
    map.tip = $(".map-tooltip", app);
    map.anchor = {};
    $$("[data-x]", svg).forEach((p) => { map.anchor[p.dataset.area || p.dataset.ext] = [Number(p.dataset.x), Number(p.dataset.y)]; });
    // Arrow spot and direction per border, from scripts/build_map.py: {"A|B": [x, y, ux, uy]} pointing A -> B
    try { map.flowAt = JSON.parse($("g.flows", svg).dataset.at || "{}"); } catch (_) { map.flowAt = {}; }
    map.full = svg.getAttribute("viewBox").split(" ").map(Number);
    map.vb = map.full.slice();
    // Size of each zone, for the level of detail of its label
    map.box = {};
    $$(".zone", svg).forEach((p) => { const b = p.getBBox(); map.box[p.dataset.area] = [b.x, b.y, b.width, b.height]; });
    // Nordic view: bounding box of the Nordic zones, padded to show the Baltic zones
    // Europe view: bounding box of all our zones
    const bbox = (keep) => {
      let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
      for (const [name, b] of Object.entries(map.box)) {
        const z = boot.zones[name];
        if (!z || !keep(z)) continue;
        x0 = Math.min(x0, b[0]); y0 = Math.min(y0, b[1]); x1 = Math.max(x1, b[0] + b[2]); y1 = Math.max(y1, b[1] + b[3]);
      }
      return Number.isFinite(x0) ? [x0, y0, x1 - x0, y1 - y0] : null;
    };
    const n = bbox((z) => NORDIC.includes(z.country));
    const e = bbox(() => true);
    map.nordic = n ? [n[0] - 70, n[1] - 15, n[2] + 120, n[3] + 75] : map.full;
    map.europe = e ? [e[0] - 60, e[1] - 15, e[2] + 100, e[3] + 30] : map.full;

    const select = (name) => {
      if (!boot.zones[name]) return;
      map.selected = name;
      store.set("sw_map_area", name);
      if (location.hash !== "#" + name) history.replaceState(null, "", "#" + name);
      $("#zone-select").value = name;
      mapRender();
      startNews(name);
    };
    map.select = select;
    $$(".zone", svg).forEach((p) => {
      p.addEventListener("click", () => select(p.dataset.area));
      p.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); select(p.dataset.area); } });
    });
    $("#zone-select").addEventListener("change", (e) => select(e.target.value));
    // Layer buttons on the map: a radio group, arrow keys move between them
    const layerBtns = $$("[data-map-layer]", app);
    const pickLayer = (b) => {
      map.layer = LAYERS.includes(b.dataset.mapLayer) ? b.dataset.mapLayer : "price";
      store.set("sw_map_layer", map.layer);
      mapRender();
    };
    layerBtns.forEach((b, i) => {
      b.addEventListener("click", () => pickLayer(b));
      b.addEventListener("keydown", (e) => {
        const d = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
        if (!d) return;
        e.preventDefault();
        const n = layerBtns[(i + d + layerBtns.length) % layerBtns.length];
        n.focus();
        pickLayer(n);
      });
    });

    // Tooltip for zones, neighbours and arrows
    const showTip = (e, html) => {
      const wrap = map.tip.parentElement.getBoundingClientRect();
      map.tip.innerHTML = html;
      map.tip.hidden = false;
      const w = map.tip.offsetWidth, h = map.tip.offsetHeight;
      let x = e.clientX - wrap.left + 14, y = e.clientY - wrap.top + 14;
      if (x + w > wrap.width) x = e.clientX - wrap.left - w - 14;
      if (y + h > wrap.height) y = e.clientY - wrap.top - h - 14;
      map.tip.style.transform = `translate(${Math.max(0, x)}px, ${Math.max(0, y)}px)`;
    };
    svg.addEventListener("pointermove", (e) => {
      const target = e.target.closest("[data-area],[data-ext],[data-flow]");
      if (!target || e.pointerType === "touch" || drag) { map.tip.hidden = true; return; }
      if (target.dataset.flow) {
        showTip(e, flowTip(map.borders[Number(target.dataset.flow)]));
      } else if (target.dataset.area) {
        const n = target.dataset.area;
        const extra = map.layer === "price" ? "" : `<br>${esc(t("map.layer_" + map.layer))}: ${esc(layerText(n))} ${esc(layerUnit())}`;
        showTip(e, `<strong>${esc(zoneLabel(n))}</strong><br>${price(zoneAt(n))} ${esc(unit())}${extra}`);
      } else {
        showTip(e, `<strong>${esc(zoneLabel(target.dataset.ext))}</strong>`);
      }
    });
    svg.addEventListener("pointerleave", () => { map.tip.hidden = true; });
    // Moving dashes on the arrows stop while the tab is hidden
    document.addEventListener("visibilitychange", () => svg.classList.toggle("paused", document.hidden));

    // ------------------------------------------------------------ zoom and pan
    const reduce = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const minW = Math.min(120, map.full[2]);
    // Keep the zoom between the whole map and about 20 times closer
    const clamp = (vb) => {
      let [x, y, w, h] = vb;
      const f = Math.max(minW / w, Math.min(1, map.full[2] / w, map.full[3] / h));
      if (f !== 1) { x += (w - w * f) / 2; y += (h - h * f) / 2; w *= f; h *= f; }
      // Inside the map's edges, centred on an axis where the view is wider than the map
      const [fx, fy, fw, fh] = map.full;
      x = w >= fw ? fx + (fw - w) / 2 : Math.max(fx, Math.min(fx + fw - w, x));
      y = h >= fh ? fy + (fh - h) / 2 : Math.max(fy, Math.min(fy + fh - h, y));
      return [x, y, w, h];
    };
    let settle = null;
    // Per frame only the viewBox and the scale of labels and arrows change; the overlay is
    // drawn again (level of detail, arrow lengths) once the view has been still for a moment
    const setVB = (vb, settleMs = 140) => {
      map.vb = clamp(vb);
      svg.setAttribute("viewBox", map.vb.map((v) => v.toFixed(1)).join(" "));
      if (scale()) applyScale();
      if (!map.ready) return;
      clearTimeout(settle);
      settle = setTimeout(() => safe(mapOverlay), settleMs);
    };
    let anim = 0;
    const animateTo = (to) => {
      cancelAnimationFrame(anim);
      const from = map.vb.slice();
      if (reduce()) { setVB(to, 0); return; }
      const t0 = performance.now(), dur = 450;
      const step = (now) => {
        const k = Math.min(1, (now - t0) / dur), e = 1 - Math.pow(1 - k, 3);
        setVB(from.map((f, i) => f + (to[i] - f) * e), k < 1 ? 140 : 0);
        if (k < 1) anim = requestAnimationFrame(step);
      };
      anim = requestAnimationFrame(step);
    };
    // Map units under a point on the screen
    const toMap = (cx, cy) => {
      const m = svg.getScreenCTM();
      if (!m) return [map.vb[0] + map.vb[2] / 2, map.vb[1] + map.vb[3] / 2];
      const p = new DOMPoint(cx, cy).matrixTransform(m.inverse());
      return [p.x, p.y];
    };
    // Zoom by `f` (below 1 is closer) keeping the map point under (cx, cy) in place
    const zoomAt = (cx, cy, f, animate) => {
      const [px, py] = toMap(cx, cy);
      const [x, y, w, h] = map.vb;
      const to = [px - (px - x) * f, py - (py - y) * f, w * f, h * f];
      customView();
      if (animate) animateTo(clamp(to)); else { cancelAnimationFrame(anim); setVB(to); }
    };
    const centre = () => { const r = svg.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; };
    const panBy = (dx, dy) => {
      const s = (svg.getScreenCTM() || { a: 1 }).a || 1;
      cancelAnimationFrame(anim);
      customView();
      setVB([map.vb[0] - dx / s, map.vb[1] - dy / s, map.vb[2], map.vb[3]]);
    };
    // After zooming or panning by hand neither preset button is pressed
    const customView = () => $$("[data-map-view]", app).forEach((b) => b.setAttribute("aria-pressed", "false"));

    // Wheel zooms with Ctrl/⌘ (also a pinch on a touchpad) or while the map has focus, so the
    // page still scrolls past the map
    let hintTimer = 0;
    const hint = $(".map-zoom-hint", app);
    svg.addEventListener("wheel", (e) => {
      if (!(e.ctrlKey || e.metaKey || map.wrap.contains(document.activeElement))) {
        if (hint) { hint.hidden = false; clearTimeout(hintTimer); hintTimer = setTimeout(() => { hint.hidden = true; }, 1400); }
        return;
      }
      e.preventDefault();
      const d = e.deltaY * (e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1);
      zoomAt(e.clientX, e.clientY, Math.exp(Math.max(-1, Math.min(1, d * 0.0022))), false);
    }, { passive: false });
    svg.addEventListener("dblclick", (e) => { e.preventDefault(); zoomAt(e.clientX, e.clientY, e.shiftKey ? 2 : 0.5, true); });

    // Drag to pan (mouse and pen). A drag is not a click on a zone.
    let drag = null;
    svg.addEventListener("pointerdown", (e) => {
      if (e.pointerType === "touch" || e.button !== 0) return;
      drag = { id: e.pointerId, x: e.clientX, y: e.clientY, moved: false };
    });
    svg.addEventListener("pointermove", (e) => {
      if (!drag || e.pointerId !== drag.id) return;
      const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (!drag.moved && Math.hypot(dx, dy) < 5) return;
      if (!drag.moved) { drag.moved = true; svg.setPointerCapture(e.pointerId); svg.classList.add("dragging"); }
      drag.x = e.clientX; drag.y = e.clientY;
      panBy(dx, dy);
    });
    const endDrag = (e) => {
      if (!drag || e.pointerId !== drag.id) return;
      if (drag.moved) {
        svg.classList.remove("dragging");
        // Swallow the click that follows the drag
        svg.addEventListener("click", (c) => { c.stopPropagation(); c.preventDefault(); }, { capture: true, once: true });
        setTimeout(() => { drag = null; }, 0);
      } else {
        drag = null;
      }
    };
    svg.addEventListener("pointerup", endDrag);
    svg.addEventListener("pointercancel", endDrag);

    // Two fingers zoom and pan on touch screens; one finger still scrolls the page
    let pinch = null;
    const touchState = (ts) => {
      const [a, b] = [ts[0], ts[1]];
      return { x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2, d: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) || 1 };
    };
    svg.addEventListener("touchstart", (e) => { if (e.touches.length === 2) pinch = touchState(e.touches); }, { passive: true });
    svg.addEventListener("touchmove", (e) => {
      if (e.touches.length !== 2 || !pinch) return;
      e.preventDefault();
      const s = touchState(e.touches);
      panBy(s.x - pinch.x, s.y - pinch.y);
      zoomAt(s.x, s.y, pinch.d / s.d, false);
      pinch = s;
    }, { passive: false });
    svg.addEventListener("touchend", (e) => { if (e.touches.length < 2) pinch = null; });

    // Buttons and keys: + and - zoom, arrows pan, 0 goes back to the chosen view
    const reset = () => setView(map.view, true);
    $$("[data-map-zoom]", app).forEach((b) => b.addEventListener("click", () => {
      const z = b.dataset.mapZoom;
      if (z === "reset") reset(); else zoomAt(...centre(), z === "in" ? 0.6 : 1 / 0.6, true);
    }));
    map.wrap.addEventListener("keydown", (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const step = 80;
      const keys = {
        "+": () => zoomAt(...centre(), 0.6, true), "=": () => zoomAt(...centre(), 0.6, true),
        "-": () => zoomAt(...centre(), 1 / 0.6, true), "0": reset,
        ArrowLeft: () => panBy(step, 0), ArrowRight: () => panBy(-step, 0),
        ArrowUp: () => panBy(0, step), ArrowDown: () => panBy(0, -step),
      };
      if (!keys[e.key]) return;
      e.preventDefault();
      keys[e.key]();
    });

    // View presets
    const setView = (v, animate, keep) => {
      map.view = v;
      if (!keep) store.set("sw_map_view", v);
      $$("[data-map-view]", app).forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.mapView === v)));
      const to = v === "nordic" ? map.nordic : map.europe;
      if (animate) animateTo(to); else setVB(to, 0);
    };
    // Text and arrows are drawn larger when the map is drawn small (zoomed out or on a phone) so
    // they stay readable, and do not grow without end when zoomed in
    const scale = () => {
      const m = svg.getScreenCTM();
      const ppu = (m && m.a) || Math.min(svg.clientWidth / map.vb[2], svg.clientHeight / map.vb[3]) || 1;
      const k = Math.min(2.4, Math.max(Math.pow(ppu, -0.8), Math.min(0.9, 1.35 / ppu)));
      map.ppu = ppu;
      const changed = Math.abs(k - (map.k || 0)) > 0.001;
      map.k = k;
      return changed;
    };
    let resizeTimer = null;
    window.addEventListener("resize", () => {
      clearTimeout(resizeTimer);
      resizeTimer = setTimeout(() => { scale(); applyScale(); if (map.ready) safe(mapOverlay); }, 150);
    });
    $$("[data-map-view]", app).forEach((b) => b.addEventListener("click", () => setView(b.dataset.mapView, true)));
    const linkView = ["nordic", "europe"].includes(urlParams.get("view")) ? urlParams.get("view") : null;
    setView(linkView || store.get("sw_map_view") || (NORDIC.includes(lang) ? "nordic" : "europe"), false, !!linkView);

    const fromHash = decodeURIComponent(location.hash.slice(1)).toUpperCase();
    const picked = [fromHash, store.get("sw_map_area")].find((n) => n && boot.zones[n]);
    map.selected = picked || (boot.zones[app.dataset.defaultArea] ? app.dataset.defaultArea : Object.keys(boot.zones)[0]);
    if (picked) startNews(picked);
    $("#zone-select").value = map.selected;
    window.addEventListener("hashchange", () => { const n = decodeURIComponent(location.hash.slice(1)).toUpperCase(); if (boot.zones[n]) select(n, false); });
    mapTimeSetup(app);
    map.ready = true;
    return true;
  };

  // The page comes with the news of the language's default country; a zone in another country
  // gets the box for that country. On errors the box is left as it is.
  const startNews = async (name) => {
    const country = boot.zones[name].country;
    const shown = () => $("[data-news-country]");
    if (!shown() || shown().dataset.newsCountry === country) return;
    try {
      const res = await fetch(`/news/latest?area=${encodeURIComponent(name)}&lang=${encodeURIComponent(lang)}`);
      if (!res.ok) return;
      const box = $("[data-news-country]", new DOMParser().parseFromString(await res.text(), "text/html"));
      // Another country may have been picked while waiting
      if (box && boot.zones[map.selected].country === country) shown().replaceWith(document.adoptNode(box));
    } catch (_e) { /* offline */ }
  };

  // ------------------------------------------------------------ time slider
  // Today 00:00 to tomorrow 24:00 (the visitor's time) in quarters. The map shows prices for the
  // chosen time, and flows up to now. `map.time` is null when following the clock.
  map.time = null;
  const QUARTER = 900000;
  const sliderStart = () => { const d = new Date(); d.setHours(0, 0, 0, 0); return d.getTime(); };
  const nowStep = () => Math.floor((Date.now() - sliderStart()) / QUARTER);
  let playTimer = 0;
  const mapTimeSetup = (app) => {
    const box = $("[data-map-time]", app);
    if (!box) return;
    box.hidden = false;
    const slider = $("[data-map-slider]", box);
    const play = $("[data-map-play]", box);
    const setTime = (step) => {
      const st = Math.max(0, Math.min(Number(slider.max), step));
      map.time = st === nowStep() ? null : sliderStart() + st * QUARTER;
      mapColors();
      mapOverlay();
      mapTimeUi();
    };
    const stop = () => {
      clearInterval(playTimer);
      playTimer = 0;
      play.innerHTML = "&#9654;";
      play.setAttribute("aria-label", t("map.play"));
      play.title = t("map.play");
    };
    map.stopPlay = stop;
    // A time from a shared link, if it is still on the slider
    const at = Number(urlParams.get("at"));
    if (at > 0) {
      const st = Math.floor((at - sliderStart()) / QUARTER);
      if (st >= 0 && st <= Number(slider.max) && st !== nowStep()) map.time = sliderStart() + st * QUARTER;
    }
    slider.addEventListener("input", () => { stop(); setTime(Number(slider.value)); });
    $("[data-map-live]", box).addEventListener("click", () => { stop(); setTime(nowStep()); });
    // Plays an hour at a time from the chosen time (from the start at the end) to the end
    play.addEventListener("click", () => {
      if (playTimer) { stop(); return; }
      let st = Number(slider.value);
      if (st >= Number(slider.max) - 4) st = 0;
      st -= st % 4;
      setTime(st);
      play.innerHTML = "&#10073;&#10073;";
      play.setAttribute("aria-label", t("map.pause"));
      play.title = t("map.pause");
      playTimer = setInterval(() => {
        st += 4;
        if (st > Number(slider.max)) { stop(); return; }
        setTime(st);
      }, 650);
    });
  };
  const mapTimeUi = () => {
    const box = $("[data-map-time]");
    if (!box || box.hidden) return;
    const slider = $("[data-map-slider]", box);
    const step = map.time === null ? nowStep() : Math.round((map.time - sliderStart()) / QUARTER);
    slider.value = String(step);
    const t0 = map.time === null ? Date.now() : map.time;
    const day = Math.floor((t0 - sliderStart()) / (24 * HOUR)) === 0 ? t("chart.today") : t("chart.tomorrow");
    const time = map.time === null ? t("chart.now") : `${day} ${hhmm(t0)}`;
    $("[data-map-time-label]", box).textContent = time;
    slider.setAttribute("aria-valuetext", map.time === null ? `${t("chart.now")} ${hhmm(t0)}` : time);
    $("[data-map-live]", box).setAttribute("aria-pressed", String(map.time === null));
    const tick = $("[data-map-now-tick]", box);
    tick.style.left = `${(nowStep() / Number(slider.max)) * 100}%`;
  };

  // Labels and arrows sit in groups placed at their spot and scaled by `map.k`
  map.scaled = [];
  const placed = (parent, x, y, attrs) => {
    const g = svgEl("g", attrs, parent);
    map.scaled.push([g, x, y]);
    g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)}) scale(${(map.k || 1).toFixed(3)})`);
    return g;
  };
  const applyScale = () => {
    const k = (map.k || 1).toFixed(3);
    for (const [g, x, y] of map.scaled) g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)}) scale(${k})`);
  };

  // One arrow per border. Each arrow has its own gradient from tail to tip, so the direction shows
  // even where the head is small. Arrows of the selected zone are coloured as import (into the
  // zone) or export, and get a few light dashes that move from tail to tip, faster for more MW.
  // Drawn around (0, 0) at scale 1; the group places and scales it.
  const flowArrow = (g, f, i, selected, allLabels) => {
    const a = map.anchor[f.from], b = map.anchor[f.to];
    if (!a || !b) return;
    const dx = b[0] - a[0], dy = b[1] - a[1], len = Math.hypot(dx, dy) || 1;
    let ux = dx / len, uy = dy / len, mid = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
    const spot = map.flowAt[[f.from, f.to].sort().join("|")];
    if (spot) {
      const s = f.from < f.to ? 1 : -1;
      mid = [spot[0], spot[1]];
      ux = spot[2] * s; uy = spot[3] * s;
    }
    const px = -uy, py = ux;
    const touches = selected && (f.from === selected || f.to === selected);
    const dir = !touches || f.value < 1 ? "" : f.to === selected ? " is-import" : " is-export";
    const cls = "flow" + (touches ? " active" : selected ? " dim" : "") + dir + (f.planned ? " planned" : "");
    const grp = placed(g, mid[0], mid[1], { class: cls, "data-flow": i });
    if (f.value < 1) {
      svgEl("circle", { cx: 0, cy: 0, r: 3, class: "flow-zero" }, grp);
      return;
    }
    const k = map.k || 1;
    // Not longer than about half the distance between the labels it connects
    const L = Math.min(34, (len * 0.55) / k);
    const w = Math.min(10, 1.6 + Math.sqrt(f.value) / 7);
    const hw = w + 4.5, hl = Math.min(12, 6 + w * 0.6);
    const tail = [-ux * L / 2, -uy * L / 2];
    const tip = [ux * L / 2, uy * L / 2];
    const base = [tip[0] - ux * hl, tip[1] - uy * hl];
    const f1 = (v) => v.toFixed(1);
    const pt = (p, s) => `${f1(p[0] + px * s)},${f1(p[1] + py * s)}`;
    const points = [pt(tail, w / 2), pt(base, w / 2), pt(base, hw / 2), `${f1(tip[0])},${f1(tip[1])}`, pt(base, -hw / 2), pt(base, -w / 2), pt(tail, -w / 2)];
    const gid = `flow-grad-${i}`;
    const grad = svgEl("linearGradient", { id: gid, gradientUnits: "userSpaceOnUse", x1: f1(tail[0]), y1: f1(tail[1]), x2: f1(tip[0]), y2: f1(tip[1]) }, grp);
    svgEl("stop", { offset: "0", class: "flow-stop-tail" }, grad);
    svgEl("stop", { offset: "0.75", class: "flow-stop-tip" }, grad);
    svgEl("polygon", { points: points.join(" "), class: "flow-arrow", fill: `url(#${gid})` }, grp);
    if (touches) {
      // Dash period about a third of the shaft, so two or three dashes are visible at a time
      const shaft = Math.max(1, L - hl);
      const period = shaft / 2.5, dash = Math.min(period * 0.45, 5);
      const dur = 3 - 2.2 * Math.min(1, Math.sqrt(f.value / 2000));
      svgEl("line", {
        x1: f1(tail[0]), y1: f1(tail[1]), x2: f1(base[0]), y2: f1(base[1]), class: "flow-dash",
        "stroke-width": f1(Math.max(1.2, w * 0.45)), "stroke-dasharray": `${f1(dash)} ${f1(period - dash)}`,
        style: `--p:${f1(period)};animation-duration:${dur.toFixed(2)}s`,
      }, grp);
    }
    // Wider invisible hit target
    svgEl("line", { x1: f1(tail[0]), y1: f1(tail[1]), x2: f1(tip[0]), y2: f1(tip[1]), class: "flow-hit" }, grp);
    if (touches || allLabels) {
      const off = hw / 2 + 9;
      const side = py > 0 ? -1 : 1;
      const txt = svgEl("text", { x: f1(px * off * side), y: f1(py * off * side + 4), class: "flow-label" + (touches ? "" : " minor"), "text-anchor": "middle" }, grp);
      txt.textContent = mw(f.value);
    }
  };

  // Tooltip for an arrow: MW, and the price on both sides with the difference, which shows
  // where a border is congested ("SE3 4.1 → SE4 9.8 öre/kWh (+5.7)")
  const flowTip = (f) => {
    let html = `<strong>${esc(f.from)} &rarr; ${esc(f.to)}</strong><br>${mw(f.value)} MW${f.planned ? ` <span class="muted">(${esc(t("map.planned"))})</span>` : ""}`;
    const pa = priceNum(zoneAt(f.from)), pb = priceNum(zoneAt(f.to));
    if (pa !== null && pb !== null) {
      const d = pb - pa;
      const ds = (d > 0 ? "+" : d < 0 ? "−" : "±") + Math.abs(d).toFixed(prefs.decimals);
      html += `<br><span class="muted">${esc(f.from)} ${price(zoneAt(f.from))} &rarr; ${esc(f.to)} ${price(zoneAt(f.to))} ${esc(unit())} (${ds})</span>`;
    }
    // The day-ahead plan for the same hour: planned flow, capacity and how much of it is used
    const time = map.time === null || map.time === undefined ? Date.now() : map.time;
    const p = planAt(f.from, f.to, time);
    if (p.scheduled !== null && !f.planned) html += `<br>${esc(t("map.planned"))}: ${mw(p.scheduled)} MW`;
    if (p.capacity !== null && p.capacity > 0) {
      const used = p.scheduled === null ? null : Math.round((Math.max(0, p.scheduled) / p.capacity) * 100);
      html += `<br>${esc(t("map.capacity"))}: ${mw(p.capacity)} MW${used === null ? "" : ` · ${used} % ${esc(t("map.used"))}`}`;
    }
    // Different prices on the two sides: the market could not send more, the border is congested
    const ea = zoneAt(f.from), eb = zoneAt(f.to);
    if (ea !== null && eb !== null && ea !== undefined && eb !== undefined && Math.abs(eb - ea) >= 0.5) html += `<br><strong>${esc(t("map.congested"))}</strong>`;
    return html;
  };

  // Level of detail per zone label from the zone's size on screen: name and price, only the
  // name, or nothing. Labels are placed largest zone first (the selected zone before all) and a
  // label that would overlap one already placed is made smaller or left out.
  const ZL_FULL = 34, ZL_NAME = 16; // px, the larger side of the zone on screen
  const labelPlan = (sel) => {
    const k = map.k || 1, ppu = map.ppu || 1;
    const names = Object.keys(boot.zones).filter((n) => map.anchor[n]);
    const size = (n) => { const b = map.box[n]; return b ? Math.max(b[2], b[3]) * ppu : 0; };
    const area = (n) => { const b = map.box[n]; return b ? b[2] * b[3] : 0; };
    names.sort((a, b) => (a === sel ? -1 : b === sel ? 1 : area(b) - area(a)));
    const taken = [];
    const fits = (r) => !taken.some((o) => r[0] < o[2] && o[0] < r[2] && r[1] < o[3] && o[1] < r[3]);
    // Box around the text in map units, [x0, y0, x1, y1], from its extent at scale 1. The halo
    // around the text may overlap.
    const rect = (n, w, y0, y1) => { const a = map.anchor[n]; return [a[0] - (w / 2) * k, a[1] + y0 * k, a[0] + (w / 2) * k, a[1] + y1 * k]; };
    const plan = {};
    for (const n of names) {
      const s = size(n);
      const pw = layerText(n).length * (n === sel ? 8 : 7.2);
      const full = rect(n, Math.max(n.length * 6, pw), -13, 13);
      const short = rect(n, n.length * 6, -4, 5);
      if (n === sel || (s >= ZL_FULL && fits(full))) { plan[n] = "full"; taken.push(full); }
      else if (s >= ZL_NAME && fits(short)) { plan[n] = "name"; taken.push(short); }
    }
    return plan;
  };

  // Arrows and labels, drawn again when the selection or the zoom changes
  const mapOverlay = () => {
    const svg = map.svg;
    const sel = map.selected;
    map.scaled = [];
    // Flows. Close up every arrow shows its MW.
    const fg = $("g.flows", svg);
    fg.textContent = "";
    const allLabels = (map.ppu || 0) >= 3;
    const borders = mapBorders();
    map.borders = borders;
    borders.forEach((f, i) => { if (!(sel && (f.from === sel || f.to === sel))) flowArrow(fg, f, i, sel, allLabels); });
    borders.forEach((f, i) => { if (sel && (f.from === sel || f.to === sel)) flowArrow(fg, f, i, sel, allLabels); });

    // Labels
    const lg = $("g.labels", svg);
    lg.textContent = "";
    const plan = labelPlan(sel);
    for (const [name, level] of Object.entries(plan)) {
      const a = map.anchor[name];
      const g = placed(lg, a[0], a[1], { class: "zone-label" + (name === sel ? " selected" : "") });
      if (level === "full") {
        svgEl("text", { x: 0, y: -6, class: "zl-name", "text-anchor": "middle" }, g).textContent = name;
        svgEl("text", { x: 0, y: 10, class: "zl-price", "text-anchor": "middle" }, g).textContent = layerText(name);
      } else {
        svgEl("text", { x: 0, y: 4, class: "zl-name", "text-anchor": "middle" }, g).textContent = name;
      }
    }
    for (const name of Object.keys(boot.neighbours || {})) {
      const a = map.anchor[name];
      if (!a) continue;
      svgEl("text", { x: 0, y: 4, class: "zl-ext", "text-anchor": "middle" }, placed(lg, a[0], a[1])).textContent = name;
    }
  };

  // Zone colours, legend and flow status for the chosen time
  // Legend texts per layer: [low end, high end]
  const layerEnds = () => ({
    price: [t("map.cheap"), t("map.expensive")],
    renewable: [t("map.share_low"), t("map.share_high")],
    fossil_free: [t("map.share_low"), t("map.share_high")],
    co2: [t("map.co2_low"), t("map.co2_high")],
    balance: [t("map.deficit"), t("map.surplus")],
  })[map.layer];
  const mapColorsOther = () => {
    const svg = map.svg;
    const sel = map.selected;
    const layer = map.layer;
    const names = Object.keys(boot.zones);
    const vals = names.map((n) => layerValue(n)).filter((v) => v !== null);
    const span = layer === "balance" ? Math.max(500, ...vals.map(Math.abs)) : 0;
    const [ramp, frac] = layer === "co2" ? [theme.rampCo2, (v) => v / CO2_MAX]
      : layer === "balance" ? [theme.rampBalance, (v) => 0.5 + v / (2 * span)]
      : [theme.rampGreen, (v) => v / 100];
    $$(".zone", svg).forEach((p) => {
      const n = p.dataset.area;
      const v = layerValue(n);
      p.style.fill = v === null ? "" : rampColor(frac(v), ramp);
      p.classList.toggle("no-data", v === null);
      p.classList.toggle("selected", n === sel);
      p.setAttribute("aria-label", `${zoneLabel(n)}: ${layerText(n)} ${layerUnit()}`);
      p.setAttribute("aria-pressed", String(n === sel));
    });
    const selPath = $(`.zone[data-area="${sel}"]`, svg);
    if (selPath) selPath.parentNode.appendChild(selPath);
    const fmt = (v) => (layer === "co2" ? mw(v) : layer === "balance" ? `${v > 0 ? "+" : ""}${mw(v)}` : `${v}`);
    const [lo, hi] = layer === "co2" ? [0, CO2_MAX] : layer === "balance" ? [-span, span] : [0, 100];
    $("[data-legend-min]").textContent = fmt(lo);
    $("[data-legend-max]").textContent = fmt(hi) + (layer === "co2" ? "+" : "");
    const stops = [0, 0.25, 0.5, 0.75, 1].map((x) => rampColor(x, ramp));
    $(".legend-ramp").style.background = `linear-gradient(90deg, ${stops.join(",")})`;
    $("[data-legend-negative]").hidden = true;
    $("[data-legend-equal]").hidden = true;
    // The values are of the latest measured production, whatever time the slider is at
    const latest = Math.max(...names.map((n) => (boot.zones[n].gl && boot.zones[n].gl.period) || 0));
    $("[data-flows-updated]").textContent = latest > 0 ? `${t("map.measured")} ${hhmm(latest)}` : "";
  };
  const mapLegendUi = () => {
    const [lo, hi] = layerEnds();
    $("[data-legend-lo]").textContent = lo;
    $("[data-legend-hi]").textContent = hi;
    $("[data-legend-unit]").textContent = map.layer === "price" ? unit() : layerUnit() || "%";
    $$("[data-legend-price]").forEach((el) => { el.hidden = map.layer !== "price"; });
    $("[data-layer-note]").hidden = map.layer === "price" || map.layer === "balance";
    $$("[data-map-layer]").forEach((b) => {
      const on = b.dataset.mapLayer === map.layer;
      b.setAttribute("aria-checked", String(on));
      b.tabIndex = on ? 0 : -1;
    });
    const ln = $("[data-map-layer-name]");
    if (ln) ln.textContent = t("map.layer_" + map.layer);
  };
  const mapColors = () => {
    mapLegendUi();
    if (map.layer !== "price") { mapColorsOther(); return; }
    const svg = map.svg;
    const sel = map.selected;
    const prices = Object.keys(boot.zones).map((n) => [n, zoneAt(n)]).filter((x) => x[1] !== null && x[1] !== undefined);
    const vals = prices.map((x) => x[1]);
    const lo = vals.length ? Math.min(...vals) : 0, hi = vals.length ? Math.max(...vals) : 1;
    // Negative prices get a colour of their own; the ramp covers zero or more. It spans at least
    // MIN_SPAN, so prices a few EUR apart do not look as far apart as cheap and expensive.
    let slo = Math.max(lo, 0), shi = Math.max(hi, 0);
    if (shi - slo < MIN_SPAN) {
      const pad = (MIN_SPAN - (shi - slo)) / 2;
      slo -= pad; shi += pad;
      if (slo < 0) { shi -= slo; slo = 0; }
    }
    const frac = (v) => (v - slo) / (shi - slo);
    const negColor = getComputedStyle(svg).getPropertyValue("--map-negative").trim() || "#3b82c4";
    $$(".zone", svg).forEach((p) => {
      const v = zoneAt(p.dataset.area);
      p.style.fill = v === null || v === undefined ? "" : v < 0 ? negColor : rampColor(frac(v));
      p.classList.toggle("no-data", v === null || v === undefined);
      p.classList.toggle("selected", p.dataset.area === sel);
      p.setAttribute("aria-label", `${zoneLabel(p.dataset.area)}: ${price(v)} ${unit()}`);
      p.setAttribute("aria-pressed", String(p.dataset.area === sel));
    });
    // Keep the selected outline on top
    const selPath = $(`.zone[data-area="${sel}"]`, svg);
    if (selPath) selPath.parentNode.appendChild(selPath);
    $("[data-legend-min]").textContent = price(lo);
    $("[data-legend-max]").textContent = price(hi);
    // The legend shows the part of the ramp that is in use
    const f0 = frac(Math.max(lo, 0)), f1 = frac(Math.max(hi, 0));
    const stops = [0, 0.25, 0.5, 0.75, 1].map((x) => rampColor(f0 + (f1 - f0) * x));
    $(".legend-ramp").style.background = `linear-gradient(90deg, ${stops.join(",")})`;
    $("[data-legend-negative]").hidden = !(lo < 0);
    // Coupled market: (nearly) the same price everywhere
    $("[data-legend-equal]").hidden = !(vals.length > 1 && hi - lo < 0.5);
    // At a chosen time the arrows are that hour's average
    let status = flowsUpdatedText();
    if (map.time !== null && map.time !== undefined) {
      const h = map.time - (((map.time % HOUR) + HOUR) % HOUR);
      const bs = mapBorders();
      if (bs.length) status = `${bs[0].planned ? t("map.flows_planned") : t("map.flows")} ${hhmm(h)}–${hhmm(h + HOUR)}`;
      else if (map.time > Date.now() - HOUR) status = t("map.flows_future");
    }
    $("[data-flows-updated]").textContent = status;
  };

  const mapRender = () => {
    if (!map.ready && !mapSetup()) return;
    mapColors();
    mapOverlay();
    mapTimeUi();
    zonePanel();
  };

  // Net export of a zone per hour for the last 24 hours, as bars above (export) and below
  // (import) a zero line
  const zoneSpark = (name, panel) => {
    const box = $("[data-zone-spark]", panel);
    const fh = boot.flow_hours;
    if (!box || !fh) return;
    const from = Date.now() - 24 * HOUR;
    const idx = fh.times.map((t0, i) => [t0, i]).filter(([t0]) => t0 >= from - HOUR);
    const net = idx.map(([, i]) => {
      let v = null;
      for (const b of fh.borders) {
        const x = b.values[i];
        if (x === null || x === undefined || (b.a !== name && b.b !== name)) continue;
        v = (v || 0) + (b.a === name ? x : -x);
      }
      return v;
    });
    const known = net.filter((v) => v !== null);
    box.hidden = known.length < 2;
    if (box.hidden) return;
    const svg = $("[data-zone-spark-svg]", box);
    const max = Math.max(1, ...known.map(Math.abs));
    const w = 240 / net.length, mid = 20;
    svg.textContent = "";
    net.forEach((v, i) => {
      if (v === null) return;
      const h = (Math.abs(v) / max) * 19;
      svgEl("rect", { x: (i * w + 0.5).toFixed(1), y: (v >= 0 ? mid - h : mid).toFixed(1), width: Math.max(1, w - 1).toFixed(1), height: Math.max(0.5, h).toFixed(1), class: v >= 0 ? "spark-exp" : "spark-imp" }, svg);
    });
    svgEl("line", { x1: 0, y1: mid, x2: 240, y2: mid, class: "spark-zero" }, svg);
    const last = known[known.length - 1];
    svg.setAttribute("aria-label", `${t("map.net_24h")}: ${t("a11y.average")} ${mw(known.reduce((a, v) => a + v, 0) / known.length)} MW, ${last < 0 ? t("map.net_import") : t("map.net_export")} ${mw(Math.abs(last))} MW`);
  };

  const cap = (s) => (s ? s[0].toUpperCase() + s.slice(1) : s);
  const zonePanel = () => {
    const name = map.selected;
    const z = boot.zones[name];
    if (!z) return;
    const panel = $("#zone-panel");
    $("[data-zone-title]", panel).textContent = `${z.name} – ${z.long}`;
    $("[data-zone-sub]", panel).textContent = t("countries." + z.country);
    $$("[data-zone-name]", panel).forEach((el) => { el.textContent = z.name; });
    $$("[data-zone-link],[data-zone-link-foot]", panel).forEach((el) => { el.href = `/${z.country}/${encodeURIComponent(z.name)}`; });
    // This month so far and last month, the averages visitors look for on the zone page
    const months = $("[data-zone-months]", panel);
    const known = (v) => v !== null && v !== undefined;
    months.hidden = !known(z.avg_month) && !known(z.avg_prev_month);
    const span = (lo, hi) => (known(lo) ? `(${price(lo)} – ${price(hi)})` : "");
    $("[data-zone-month-name]", panel).textContent = `${cap(t("months." + z.month))} ${t("map.so_far")}:`;
    $("[data-zone-avg-month]", panel).textContent = `${price(z.avg_month)} ${unit()}`;
    $("[data-zone-span-month]", panel).textContent = span(z.min_month, z.max_month);
    $("[data-zone-prev-month-name]", panel).textContent = `${cap(t("months." + z.prev_month))}:`;
    $("[data-zone-avg-prev-month]", panel).textContent = `${price(z.avg_prev_month)} ${unit()}`;
    $("[data-zone-span-prev-month]", panel).textContent = span(z.min_prev_month, z.max_prev_month);
    $("[data-zone-now]", panel).textContent = price(zoneNow(name));
    $("[data-zone-avg-today]", panel).textContent = price(z.avg_today);
    $("[data-zone-span-today]", panel).textContent = z.min_today === null ? "" : `${price(z.min_today)} – ${price(z.max_today)}`;
    // Today's average against yesterday's, in the chosen unit
    const ch = $("[data-zone-change]", panel);
    const a0 = priceNum(z.avg_yesterday), a1 = priceNum(z.avg_today);
    if (a0 !== null && a1 !== null && Math.abs(a0) > 1e-9) {
      const pct = ((a1 - a0) / Math.abs(a0)) * 100;
      ch.textContent = `${pct >= 0.5 ? "▲" : pct <= -0.5 ? "▼" : "●"} ${Math.abs(pct).toFixed(0)} % ${t("map.vs_yesterday")}`;
      ch.className = `small zs-change${pct >= 0.5 ? " up" : pct <= -0.5 ? " down" : ""}`;
    } else {
      ch.textContent = "";
    }
    const rowsAhead = z.today.points.map((p) => [p[0], p[1], z.today.interval]).concat(z.tomorrow.points.map((p) => [p[0], p[1], z.tomorrow.interval]));
    $("[data-zone-cheapest]", panel).innerHTML = cheapestHtml(rowsAhead, false);
    $("[data-zone-avg-tomorrow]", panel).textContent = z.avg_tomorrow === null ? t("map.not_published") : price(z.avg_tomorrow);
    $("[data-zone-avg-tomorrow]", panel).classList.toggle("muted", z.avg_tomorrow === null);
    $("[data-zone-span-tomorrow]", panel).textContent = z.min_tomorrow === null ? "" : `${price(z.min_tomorrow)} – ${price(z.max_tomorrow)}`;

    // Generation and load
    const gl = z.gl;
    const row = (k, v, cls) => `<div class="kv-row${cls ? " " + cls : ""}"><dt>${k}</dt><dd>${v}</dd></div>`;
    let html = "";
    if (gl) {
      if (gl.generation !== null) html += row(t("generation.production"), `${mw(gl.generation)} MW`);
      if (gl.load !== null) html += row(t("generation.consumption"), `${mw(gl.load)} MW`);
      if (gl.net !== null && gl.load !== null) html += row(gl.net < 0 ? t("generation.deficit") : t("generation.excess"), `${mw(gl.net)} MW`, gl.net < 0 ? "text-danger" : "text-success");
      if (gl.renewable !== null && gl.renewable !== undefined) {
        html += row(t("green.renewable"), `${Math.round(gl.renewable)} %`);
        html += row(t("green.fossil_free"), `${Math.round(gl.fossil_free)} %`);
        html += row(`${t("green.co2")} <span class="muted">(${esc(t("green.estimate"))})</span>`, `${mw(gl.co2)} g/kWh`);
      }
      if (gl.primary && !(gl.mix && gl.mix.length)) html += row(t("generation.primary_source"), `${esc(t("generation.psr_" + gl.primary + "_0"))}${gl.primary_share !== null ? ` <span class="muted">(${gl.primary_share} %)</span>` : ""}`);
    }
    $("[data-zone-gl]", panel).innerHTML = html || `<div class="muted">-</div>`;
    // Production mix as one stacked bar, with the shares in the legend
    const mixBox = $("[data-zone-mix]", panel);
    const mix = (gl && gl.mix) || [];
    const total = mix.reduce((a, m) => a + m[1], 0);
    mixBox.hidden = !(total > 0);
    if (total > 0) {
      const name = (g) => t("generation.psr_" + g + "_0");
      const color = (g) => PSR_COLORS[g + "_0"] || "#9e9e9e";
      $("[data-zone-mix-bar]", panel).innerHTML = mix.map(([g, v]) => `<span style="width:${(v / total) * 100}%;background:${color(g)}" title="${esc(name(g))} ${Math.round((v / total) * 100)} %"></span>`).join("");
      $("[data-zone-mix-legend]", panel).innerHTML = mix.filter(([, v]) => v / total >= 0.02).map(([g, v]) => `<span><i style="background:${color(g)}"></i>${esc(name(g))} ${Math.round((v / total) * 100)} %</span>`).join("");
      mixBox.setAttribute("aria-label", mix.map(([g, v]) => `${name(g)} ${Math.round((v / total) * 100)} %`).join(", "));
    }

    // Flows touching the zone
    const items = flowItems((z) => z === name, (z) => z);
    $("[data-zone-flows]", panel).innerHTML = flowListHtml(items, (n) => (boot.zones[n] ? `<a href="#${esc(n)}" data-goto="${esc(n)}">${esc(n)}</a>` : `<span>${esc(n)}</span>`));
    $("[data-zone-flow-total]", panel).textContent = flowNetText(items);
    zoneSpark(name, panel);
    $$("[data-goto]", panel).forEach((a) => a.addEventListener("click", (e) => { e.preventDefault(); map.select(a.dataset.goto); }));

    // Today and tomorrow chart
    const pts = z.today.points.concat(z.tomorrow.points);
    const o = unitTooltip(baseChart());
    o.chart.height = 190;
    o.chart.type = "area";
    o.series = [{ name: z.name, data: toSeries(pts) }];
    o.colors = [theme.zone];
    o.fill = { type: "gradient", gradient: { shadeIntensity: 0, opacityFrom: 0.35, opacityTo: 0.02 } };
    o.stroke = { width: 2, curve: "stepline" };
    o.legend = { show: false };
    o.yaxis.min = minY(o.series);
    o.xaxis.labels.format = "HH:mm";
    o.tooltip.x.format = "ddd HH:mm";
    o.annotations = nowAnnotation(currentSlot(z));
    draw("zone", o);
  };

  // ------------------------------------------------------------------- share
  // Buttons with [data-share]. Touch devices get the system share sheet, others a small menu.
  // Links are resolved against the address the visitor uses and carry no language, so the
  // recipient sees the page in their own language.
  // Set by shareUi for other parts of the page (the map's share button)
  const shareApi = {};
  const shareUi = () => {
    const abs = (u) => new URL(u, location.origin).href;
    const nowText = (v) => (v && v !== "-" ? `${v} ${unit()} ${t("overview.right_now")}` : "");
    const info = (btn) => {
      if (btn.hasAttribute("data-share-zone")) {
        const z = boot.zones && boot.zones[map.selected];
        if (!z) return null;
        const v = zoneNow(map.selected);
        return { url: abs(`/#${encodeURIComponent(z.name)}`), title: `${z.name} – ${z.long}`, text: nowText(v === null || v === undefined ? "" : price(v)) };
      }
      if (btn.dataset.shareFrom) {
        const a = $(btn.dataset.shareFrom);
        return { url: abs(a ? a.getAttribute("href") : location.pathname + location.search), title: document.title, text: "" };
      }
      const card = btn.closest(".card");
      const now = card && $("[data-now-area]", card);
      return {
        url: abs(btn.dataset.shareUrl || location.pathname),
        title: btn.dataset.shareTitle || document.title,
        text: nowText(now ? now.textContent.trim() : ""),
      };
    };
    const message = (s) => (s.text ? `${s.title}: ${s.text}` : s.title);
    // The address to share through a channel (`s.link(channel)` adds campaign tags)
    const urlFor = (s, channel) => (s.link ? s.link(channel) : s.url);

    let toastEl = null;
    let toastTimer = 0;
    const toast = (msg) => {
      if (!toastEl) {
        toastEl = document.createElement("div");
        toastEl.className = "toast";
        toastEl.setAttribute("role", "status");
        document.body.append(toastEl);
      }
      toastEl.textContent = msg;
      toastEl.hidden = false;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => { toastEl.hidden = true; }, 2200);
    };
    const copy = async (url) => {
      try {
        await navigator.clipboard.writeText(url);
      } catch (_e) {
        const ta = document.createElement("textarea");
        ta.value = url;
        document.body.append(ta);
        ta.select();
        try { document.execCommand("copy"); } catch (_e2) { /* nothing more to try */ }
        ta.parentNode.removeChild(ta);
      }
      toast(t("share.copied"));
    };

    let menu = null;
    let current = null;
    const close = (refocus) => {
      if (!menu || menu.hidden) return;
      menu.hidden = true;
      if (current) {
        current.setAttribute("aria-expanded", "false");
        if (refocus) current.focus();
      }
      current = null;
    };
    const open = (btn, s) => {
      if (!menu) {
        menu = document.createElement("div");
        menu.className = "share-menu";
        menu.setAttribute("role", "menu");
        menu.hidden = true;
        document.body.append(menu);
      }
      const e = encodeURIComponent;
      const msg = message(s);
      const u = (c) => urlFor(s, c);
      const links = [
        [t("share.email"), `mailto:?subject=${e(s.title)}&body=${e(`${msg}\n${u("email")}`)}`],
        ["WhatsApp", `https://wa.me/?text=${e(`${msg} ${u("whatsapp")}`)}`],
        ["Facebook", `https://www.facebook.com/sharer/sharer.php?u=${e(u("facebook"))}`],
        ["X", `https://x.com/intent/post?text=${e(msg)}&url=${e(u("x"))}`],
        ["LinkedIn", `https://www.linkedin.com/sharing/share-offsite/?url=${e(u("linkedin"))}`],
      ];
      const extra = s.extra || [];
      menu.innerHTML =
        `<input class="share-url" readonly value="${esc(u("copy"))}" aria-label="${esc(t("share.copy"))}">` +
        `<button type="button" role="menuitem" data-act="copy">${esc(t("share.copy"))}</button>` +
        extra.map((x, i) => `<button type="button" role="menuitem" data-extra="${i}">${esc(x.label)}</button>`).join("") +
        (navigator.share ? `<button type="button" role="menuitem" data-act="native">${esc(t("share.more"))}</button>` : "") +
        links.map(([n, h]) => `<a role="menuitem" href="${esc(h)}" target="_blank" rel="noopener noreferrer">${esc(n)}</a>`).join("");
      $("[data-act=copy]", menu).addEventListener("click", () => { copy(u("copy")); close(true); });
      $$("[data-extra]", menu).forEach((b) => b.addEventListener("click", () => { close(true); extra[Number(b.dataset.extra)].run(); }));
      const nat = $("[data-act=native]", menu);
      if (nat) nat.addEventListener("click", () => { close(true); navigator.share({ title: s.title, text: msg, url: u("native") }).catch(() => {}); });
      $$("a", menu).forEach((a) => a.addEventListener("click", () => close(false)));
      $(".share-url", menu).addEventListener("focus", (ev) => ev.target.select());

      menu.hidden = false;
      const r = btn.getBoundingClientRect();
      const w = menu.offsetWidth;
      const left = Math.min(Math.max(8, r.right - w), document.documentElement.clientWidth - w - 8);
      menu.style.left = `${left + window.scrollX}px`;
      menu.style.top = `${r.bottom + window.scrollY + 6}px`;
      current = btn;
      btn.setAttribute("aria-expanded", "true");
      $("[data-act=copy]", menu).focus();
    };

    shareApi.open = (btn, s) => { if (current === btn) { close(false); return; } close(false); open(btn, s); };
    shareApi.toast = toast;
    shareApi.message = message;
    document.addEventListener("click", (ev) => {
      const btn = ev.target.closest("[data-share]");
      if (btn) {
        ev.preventDefault();
        if (current === btn) { close(false); return; }
        close(false);
        const s = info(btn);
        if (!s) return;
        if (navigator.share && window.matchMedia("(pointer: coarse)").matches) {
          navigator.share({ title: s.title, text: message(s), url: s.url }).catch(() => {});
          return;
        }
        open(btn, s);
        return;
      }
      if (menu && !menu.hidden && !menu.contains(ev.target) && !(current && current.contains(ev.target))) close(false);
    });
    document.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && menu && !menu.hidden) close(true); });
    window.addEventListener("resize", () => close(false));
  };

  // --------------------------------------------------------------- map image
  // The map as a PNG, with title, time and legend: shared as a file where the browser can
  // (phones), downloaded otherwise. The SVG is drawn with its computed styles inlined, so the
  // image looks like the page, in the current theme, view and zoom.
  const mapImageUi = () => {
    const btn = $("[data-map-image]");
    if (!btn || !window.HTMLCanvasElement) return;
    const STYLE_PROPS = ["fill", "fill-opacity", "stroke", "stroke-width", "stroke-opacity", "stroke-dasharray", "stroke-linejoin",
      "stroke-linecap", "opacity", "display", "visibility", "paint-order", "font-family", "font-size", "font-weight",
      "letter-spacing", "font-variant-numeric", "text-anchor", "dominant-baseline", "stop-color", "stop-opacity", "vector-effect"];
    const cssVar = (el, name, d) => getComputedStyle(el).getPropertyValue(name).trim() || d;

    const svgImage = (w, h) => {
      const src = map.svg;
      const copy = src.cloneNode(true);
      const from = [src, ...src.querySelectorAll("*")];
      const to = [copy, ...copy.querySelectorAll("*")];
      const drop = [];
      from.forEach((el, i) => {
        // Moving dashes and invisible hit areas are for the page only
        if (el.classList.contains("flow-dash") || el.classList.contains("flow-hit")) { drop.push(to[i]); return; }
        const cs = getComputedStyle(el);
        to[i].setAttribute("style", STYLE_PROPS.map((p) => `${p}:${cs.getPropertyValue(p)}`).join(";"));
        to[i].removeAttribute("class");
      });
      drop.forEach((el) => el.remove());
      copy.setAttribute("width", String(w));
      copy.setAttribute("height", String(h));
      copy.setAttribute("preserveAspectRatio", "xMidYMid meet");
      const xml = new XMLSerializer().serializeToString(copy);
      return new Promise((resolve, reject) => {
        const img = new Image();
        img.onload = () => resolve(img);
        img.onerror = () => reject(new Error("map image"));
        img.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(xml);
      });
    };

    const render = async () => {
      if (!map.svg) throw new Error("no map");
      const card = btn.closest(".card") || document.body;
      const vb = map.svg.getAttribute("viewBox").split(/[\s,]+/).map(Number);
      const W = 1200;
      const mapH = Math.round(Math.min(1500, (W * vb[3]) / vb[2]));
      const HEAD = 76, FOOT = 64, S = 2;
      const H = HEAD + mapH + FOOT;
      const canvas = document.createElement("canvas");
      canvas.width = W * S;
      canvas.height = H * S;
      const g = canvas.getContext("2d");
      g.scale(S, S);
      const bg = getComputedStyle(card).backgroundColor;
      const ink = cssVar(card, "--text", "#222");
      const muted = cssVar(card, "--muted", "#777");
      const font = getComputedStyle(document.body).fontFamily;
      g.fillStyle = bg && bg !== "rgba(0, 0, 0, 0)" ? bg : cssVar(document.body, "--bg", "#fff");
      g.fillRect(0, 0, W, H);

      // Title, and the time the map shows
      const t0 = map.time === null || map.time === undefined ? Date.now() : map.time;
      const title = map.layer === "price" ? t("map.title_short") : t("map.layer_" + map.layer);
      g.textBaseline = "alphabetic";
      g.fillStyle = ink;
      g.font = `600 28px ${font}`;
      g.fillText(title, 24, 42);
      g.fillStyle = muted;
      g.font = `400 17px ${font}`;
      const when = `${dayFmt.format(new Date(t0))} ${hhmm(t0)}`;
      const measured = map.layer === "price" ? "" : ($("[data-flows-updated]") || {}).textContent || "";
      g.fillText(measured ? `${when} · ${measured}` : when, 24, 66);
      // The address, clearly, so the image leads back to the site
      g.textAlign = "right";
      g.fillStyle = cssVar(card, "--primary", "#1f5fd6");
      g.font = `700 24px ${font}`;
      g.fillText(location.host, W - 24, 44);
      g.textAlign = "left";

      g.drawImage(await svgImage(W, mapH), 0, HEAD, W, mapH);

      // Legend: the ramp as on the page, with its ends and range
      const y = HEAD + mapH + FOOT / 2;
      const txt = (sel) => { const el = $(sel); return el && !el.hidden ? el.textContent.trim() : ""; };
      let x = 24;
      g.font = `400 16px ${font}`;
      g.textBaseline = "middle";
      const put = (s, color = muted) => { if (!s) return; g.fillStyle = color; g.fillText(s, x, y); x += g.measureText(s).width + 10; };
      put(txt("[data-legend-lo]"));
      const ramp = $(".legend-ramp");
      const colors = ramp ? (ramp.style.background.match(/#[0-9a-f]{3,8}\b|rgba?\([^)]*\)|hsla?\([^)]*\)/gi) || []) : [];
      if (colors.length) {
        const grad = g.createLinearGradient(x, 0, x + 180, 0);
        colors.forEach((c, i) => grad.addColorStop(colors.length > 1 ? i / (colors.length - 1) : 0, c));
        g.fillStyle = grad;
        g.beginPath();
        if (g.roundRect) g.roundRect(x, y - 7, 180, 14, 7); else g.rect(x, y - 7, 180, 14);
        g.fill();
        x += 190;
      }
      put(txt("[data-legend-hi]"));
      x += 6;
      const range = [txt("[data-legend-min]"), txt("[data-legend-max]")];
      if (range[0] && range[0] !== "-") put(`${range[0]} – ${range[1]} ${txt("[data-legend-unit]")}`, ink);
      if (map.layer === "price") put(txt("[data-legend-price]"));
      if (txt("[data-legend-negative]")) {
        g.fillStyle = cssVar(map.svg, "--map-negative", "#3b82c4");
        g.fillRect(x, y - 7, 14, 14);
        x += 20;
        put(txt("[data-legend-negative]"));
      }
      put(txt("[data-legend-equal]"));
      return new Promise((resolve, reject) => canvas.toBlob((b) => (b ? resolve(b) : reject(new Error("png"))), "image/png"));
    };

    const fileName = () => {
      const d = new Date(map.time === null || map.time === undefined ? Date.now() : map.time);
      const p = (n) => String(n).padStart(2, "0");
      return `spotweb-${map.layer}-${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}.png`;
    };
    // Link to the map as it is shown: view, layer, time and the chosen zone, tagged with the
    // channel it was shared through so the visits show up in the statistics
    const link = (channel) => {
      const u = new URL("/", location.origin);
      if (map.view) u.searchParams.set("view", map.view);
      if (map.layer && map.layer !== "price") u.searchParams.set("layer", map.layer);
      if (map.time !== null && map.time !== undefined) u.searchParams.set("at", String(map.time));
      if (channel) {
        u.searchParams.set("utm_source", "share");
        u.searchParams.set("utm_medium", channel);
        u.searchParams.set("utm_campaign", "map");
      }
      if (map.selected) u.hash = map.selected;
      return u.href;
    };
    const info = () => {
      const t0 = map.time === null || map.time === undefined ? Date.now() : map.time;
      const title = map.layer === "price" ? t("map.title_short") : t("map.layer_" + map.layer);
      // The chosen zone's price, as a reason to open the link
      const v = map.layer === "price" && map.selected ? zoneAt(map.selected) : null;
      const zone = v === null || v === undefined || price(v) === "-" ? "" : `${map.selected} ${price(v)} ${unit()}, `;
      return { title, text: `${zone}${dayFmt.format(new Date(t0))} ${hhmm(t0)}`, url: link(""), link };
    };
    const download = (blob) => {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = fileName();
      document.body.append(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(a.href), 10000);
    };
    // The image is drawn once per click and kept for the menu's actions
    let image = null;
    const getImage = async () => image || (image = await render());
    const nativeShare = async (s, blob) => {
      const file = typeof File === "function" ? new File([blob], fileName(), { type: "image/png" }) : null;
      const url = s.link("native");
      // With a file the link goes only in the text: some apps drop `url` when a file is shared,
      // and others (WhatsApp on Android) append it to the text, which would show it twice
      const text = `${shareApi.message(s)}\n${url}`;
      if (file && navigator.canShare && navigator.canShare({ files: [file] })) await navigator.share({ files: [file], title: s.title, text });
      else await navigator.share({ title: s.title, text: shareApi.message(s), url });
    };
    let busy = false;
    btn.addEventListener("click", async () => {
      if (busy) return;
      const s = info();
      const extra = [
        { label: t("map.download_image"), run: async () => download(await getImage()) },
      ];
      if (navigator.share) extra.unshift({ label: t("map.share_image"), run: async () => { try { await nativeShare(s, await getImage()); } catch (_e) { /* cancelled */ } } });
      if (window.ClipboardItem && navigator.clipboard && navigator.clipboard.write) {
        extra.push({
          label: t("map.copy_image"),
          run: async () => {
            try {
              await navigator.clipboard.write([new ClipboardItem({ "image/png": getImage() })]);
              shareApi.toast(t("map.image_copied"));
            } catch (e) { console.error(e); }
          },
        });
      }
      s.extra = extra;
      image = null;
      const touch = window.matchMedia("(pointer: coarse)").matches;
      if (touch && navigator.share) {
        // Phones: the system share sheet with the image, the text and the link
        busy = true;
        btn.setAttribute("aria-busy", "true");
        try {
          await nativeShare(s, await getImage());
        } catch (e) {
          // Some browsers allow sharing only right after the tap: the menu then offers it again
          if (e && e.name === "NotAllowedError" && shareApi.open) shareApi.open(btn, s);
        } finally {
          busy = false;
          btn.removeAttribute("aria-busy");
        }
        return;
      }
      if (shareApi.open) shareApi.open(btn, s);
      // Draw the image while the menu is open, so its actions are quick
      getImage().catch((e) => console.error(e));
    });
  };

  // ------------------------------------------------------------ settings UI
  const settingsUi = () => {
    const drawer = $("#settings");
    const backdrop = $(".drawer-backdrop");
    const open = () => { drawer.hidden = false; backdrop.hidden = false; $("#pref-pricefactor").focus(); };
    const close = () => { drawer.hidden = true; backdrop.hidden = true; };
    $$("[data-open-settings]").forEach((b) => b.addEventListener("click", open));
    $$("[data-close-settings]").forEach((b) => b.addEventListener("click", close));
    document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !drawer.hidden) close(); });

    // Close the nav dropdowns (country, menu) on outside click or Escape
    const closeDropdowns = (except) => $$("details.dropdown[open]").forEach((d) => { if (d !== except) d.open = false; });
    document.addEventListener("click", (e) => { const s = e.target.closest("summary"); closeDropdowns(s && s.parentElement); });
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeDropdowns(null); });
    // On narrow screens the area links can scroll sideways: keep the current area in view
    const areas = $(".nav-areas"), current = areas && $(".area-link.active", areas);
    if (current && areas.scrollWidth > areas.clientWidth) areas.scrollLeft = current.offsetLeft - areas.offsetLeft - (areas.clientWidth - current.offsetWidth) / 2;

    const fill = () => {
      $("#pref-pricefactor").checked = prefs.pricefactor;
      $("#pref-currency").value = prefs.currency;
      $("#pref-extra").value = prefs.extra;
      $("#pref-multiplier").value = prefs.multiplier;
      $("#pref-factor").value = prefs.factor;
      $("#pref-decimals").value = prefs.decimals;
      ["extra", "multiplier", "factor"].forEach((k) => { $("#pref-" + k).disabled = !prefs.pricefactor; });
    };
    fill();
    const bind = (id, key, parse) => {
      $(id).addEventListener("change", (e) => {
        const v = parse(e.target);
        if (v === null) { fill(); return; }
        store.set(key, String(v));
        if (key === "sw_currency" && store.get("sw_decimals") === null) { /* keep currency default decimals */ }
        loadPrefs();
        fill();
        rerender();
      });
    };
    bind("#pref-pricefactor", "sw_pricefactor", (el) => (el.checked ? "true" : "false"));
    bind("#pref-currency", "sw_currency", (el) => el.value);
    const parseNum = (el) => { const n = parseFloat(String(el.value).replace(",", ".")); return Number.isFinite(n) ? n : null; };
    bind("#pref-extra", "sw_extra", parseNum);
    bind("#pref-multiplier", "sw_multiplier", parseNum);
    bind("#pref-factor", "sw_factor", parseNum);
    bind("#pref-decimals", "sw_decimals", (el) => { const n = parseInt(el.value, 10); return n >= 0 && n <= 10 ? n : null; });

    $$("[data-dismiss-warning]").forEach((b) => b.addEventListener("click", () => { store.set("sw_warning_dismissed", "yes"); renderStatic(); }));
    if ($("#ha-area")) $("#ha-area").addEventListener("change", hass);
    if ($("#compare-select")) $("#compare-select").addEventListener("change", chartThirtyDays);
    $$("[data-copy]").forEach((b) => b.addEventListener("click", () => {
      const txt = $("#" + b.dataset.copy).textContent;
      if (navigator.clipboard) navigator.clipboard.writeText(txt).then(() => { const was = b.textContent; b.textContent = t("custom.copied"); setTimeout(() => { b.textContent = was; }, 1500); });
    }));
  };

  // ------------------------------------------------------------ reservoirs
  // Stored energy per ISO week this year and last year, with the median, lowest and highest of
  // the same week in the years before
  const twhFmt = new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  const chartReservoir = () => {
    const r = boot.reservoir;
    if (!r || !r.weeks) return;
    const pts = (k) => r.weeks.map((w) => ({ x: w.week, y: w[k] === null ? null : w[k] / 1000 }));
    const range = r.first_year ? ` ${r.first_year}–${r.year - 1}` : "";
    const o = baseChart();
    o.chart.type = "line";
    o.chart.height = 300;
    o.series = [
      { name: String(r.year), data: pts("this_year") },
      { name: String(r.year - 1), data: pts("last_year") },
      { name: t("reservoir.median") + range, data: pts("median") },
      { name: t("reservoir.lowest"), data: pts("min") },
      { name: t("reservoir.highest"), data: pts("max") },
    ];
    const spread = theme.mode === "light" ? "rgba(90,98,115,.45)" : "rgba(170,176,190,.45)";
    o.colors = [theme.c1, theme.c2, theme.text, spread, spread];
    o.stroke = { width: [3, 2, 2, 1, 1], dashArray: [0, 5, 2, 0, 0], curve: "smooth" };
    o.xaxis = { type: "numeric", min: 1, max: 53, tickAmount: 13, labels: { formatter: (v) => String(Math.round(v)) }, title: { text: t("reservoir.week") } };
    o.yaxis = { min: 0, labels: { formatter: (v) => (v === null || v === undefined ? "" : twhFmt.format(v)) }, title: { text: "TWh" } };
    o.tooltip = { theme: theme.mode, shared: true, x: { formatter: (v) => `${t("reservoir.week")} ${v}` }, y: { formatter: (v) => (v === null || v === undefined ? "-" : `${twhFmt.format(v)} TWh`) } };
    draw("reservoir", o, (v) => `${twhFmt.format(v)} TWh`);
  };

  // ------------------------------------------------------------- forecast
  // Forecast load, wind and solar per hour (MW) with the residual load, against the price on a
  // second axis: little wind and high load usually make the expensive hours
  const chartForecast = () => {
    const f = boot.forecast;
    if (!f || !f.day || !f.day.hours) return;
    const hrs = f.day.hours;
    const pts = (k) => hrs.map((h) => ({ x: h.start, y: h[k] === null || h[k] === undefined ? null : h[k] }));
    const has = (k) => hrs.some((h) => typeof h[k] === "number");
    const mwSeries = [
      ["residual", "line", theme.c1, 3, 0],
      ["load", "line", theme.text, 2, 4],
      ["wind", "area", PSR_COLORS.wind_0, 1, 0],
      ["solar", "area", PSR_COLORS.solar_0, 1, 0],
    ].filter((s) => has(s[0]));
    if (!mwSeries.length) return;
    const names = mwSeries.map((s) => t("forecast." + s[0]));
    const o = baseChart();
    o.chart.type = "line";
    o.series = mwSeries.map((s, i) => ({ name: names[i], type: s[1], fmt: mwText, data: pts(s[0]) }));
    o.colors = mwSeries.map((s) => s[2]);
    const widths = mwSeries.map((s) => s[3]), dashes = mwSeries.map((s) => s[4]);
    o.fill = { type: "solid", opacity: mwSeries.map((s) => (s[1] === "area" ? 0.25 : 1)) };
    const mwAxis = { seriesName: names, forceNiceScale: true, labels: { formatter: (v) => mw(v) }, title: { text: "MW", style: { color: theme.text, fontWeight: 400 } } };
    o.yaxis = [mwAxis];
    const n = mwSeries.length;
    const priced = hrs.some((h) => typeof h.price === "number");
    if (priced) {
      const priceName = `${t("chart.price")} (${unit()})`;
      o.series.push({ name: priceName, type: "line", fmt: priceFmt, data: hrs.map((h) => ({ x: h.start, y: priceRounded(h.price) })) });
      o.colors.push(theme.c2);
      widths.push(2);
      dashes.push(0);
      o.fill.opacity.push(1);
      o.yaxis.push({
        seriesName: priceName, opposite: true, forceNiceScale: true,
        title: { text: unit(), style: { color: theme.text, fontWeight: 400 } },
        labels: { formatter: (v) => (v === null || v === undefined ? "" : Number(v).toFixed(Math.min(prefs.decimals, 2))) },
      });
    }
    o.stroke = { width: widths, dashArray: dashes, curve: "stepline" };
    o.xaxis.labels.format = "HH:mm";
    o.tooltip.shared = true;
    o.tooltip.x.format = "HH:mm";
    o.tooltip.y = { formatter: (v, ctx) => (v === null || v === undefined ? "-" : ctx && ctx.seriesIndex === n ? `${Number(v).toFixed(prefs.decimals)} ${unit()}` : mwText(v)) };
    if (f.when === "today") o.annotations = nowAnnotation(Date.now() - (Date.now() % HOUR));
    draw("forecast", o, mwText);
  };

  // -------------------------------------------------------------- lifecycle
  const safe = (fn) => { try { const r = fn(); if (r && r.catch) r.catch((e) => console.error(e)); } catch (e) { console.error(e); } };
  const rerender = () => {
    renderStatic();
    renderNow();
    [chartAreaToday, () => chartAllAreas("today"), () => chartAllAreas("tomorrow"), chartProduction, chartNet, chartFlows, flowCard, chartReservoir, chartForecast,
      chartLongTermArea, chartLongTermCountry, chartThirtyDays, priceTable, hass, mapRender].forEach(safe);
    if (customRun && !$("#custom-result").classList.contains("hidden")) safe(customRun);
    renderStatic();
  };

  // Follow the system theme while the page is open
  if (lightMq) {
    const onTheme = () => { readTheme(); rerender(); };
    if (lightMq.addEventListener) lightMq.addEventListener("change", onTheme);
    else if (lightMq.addListener) lightMq.addListener(onTheme);
  }

  settingsUi();
  safe(shareUi);
  safe(mapImageUi);
  safe(custom);
  rerender();

  // Ads
  $$("ins.adsbygoogle").forEach(() => { try { (window.adsbygoogle = window.adsbygoogle || []).push({}); } catch (_e) { /* blocked */ } });

  // ------------------------------------------------------------ live updates
  // The price changes every quarter (or hour). A timer at each quarter boundary moves "now" on
  // with the data the page already has: the price, the chart's now-line, the price table and the
  // map. New data (tomorrow's prices after the auction, production, flows, a new day) is fetched
  // as the page itself, without reloading it: the boot JSON and the server-rendered parts marked
  // `data-live` are swapped in, so ads, analytics and the scroll position are left alone.
  const live = ["index"].includes(boot.page) || boot.area || boot.areas;
  const marketClock = new Intl.DateTimeFormat("en-GB", { timeZone: "Europe/Stockholm", hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const marketMinutes = () => { const [h, m] = marketClock.format(new Date()).split(":").map(Number); return h * 60 + m; };
  const shownAreas = () => (boot.zones ? Object.values(boot.zones) : boot.areas || (boot.area ? [boot.area] : []));
  // Tomorrow's prices are auctioned around 12:45-13:00 CET; until they are in, look every quarter
  const awaitingTomorrow = () => {
    const m = marketMinutes();
    return m >= 12 * 60 + 45 && m < 20 * 60 && shownAreas().some((a) => !(a.tomorrow && a.tomorrow.points && a.tomorrow.points.length));
  };
  // Time of the latest refresh attempt (a failed one is not retried until a condition below says so)
  let lastRefresh = Date.now();
  let refreshDay = new Date().toDateString();
  let refreshing = null;
  let refreshWhenVisible = false;
  const refresh = () => {
    if (refreshing) return refreshing;
    if (document.hidden) { refreshWhenVisible = true; return Promise.resolve(); }
    lastRefresh = Date.now();
    refreshing = (async () => {
      const res = await fetch(location.pathname + location.search, { cache: "no-store", credentials: "same-origin", headers: { Accept: "text/html" } });
      if (!res.ok) throw new Error(`refresh: HTTP ${res.status}`);
      const doc = new DOMParser().parseFromString(await res.text(), "text/html");
      const el = doc.getElementById("sw-boot");
      const next = el ? JSON.parse(el.textContent) : null;
      if (!next || next.page !== boot.page) throw new Error("refresh: not the same page");
      $$("[data-live]").forEach((old) => {
        const n = doc.querySelector(`[data-live="${CSS.escape(old.dataset.live)}"]`);
        if (n) old.replaceWith(document.importNode(n, true));
      });
      for (const k of Object.keys(boot)) delete boot[k];
      Object.assign(boot, next);
      refreshDay = new Date().toDateString();
      rerender();
    })().catch((e) => console.warn(e)).finally(() => { refreshing = null; });
    return refreshing;
  };
  // Once an hour (1-3 minutes past, spread over the open tabs, after the price job at :00), at a
  // new day, and at most once a quarter while the shown data has run out or tomorrow is awaited
  const hourOffset = 60000 + Math.random() * 120000;
  const refreshDue = () => {
    const now = Date.now();
    const since = now - lastRefresh;
    if (since < 120000) return false;
    const hourPassed = Math.floor((now - hourOffset) / HOUR) !== Math.floor((lastRefresh - hourOffset) / HOUR);
    if (hourPassed || refreshDay !== new Date().toDateString()) return true;
    return since >= QUARTER - 60000 && (missingNow || awaitingTomorrow());
  };
  let lastQuarter = Math.floor(Date.now() / QUARTER);
  const tick = () => {
    renderNow();
    renderStatic();
    const q = Math.floor(Date.now() / QUARTER);
    if (q !== lastQuarter) {
      lastQuarter = q;
      [chartAreaToday, () => chartAllAreas("today"), priceTable, mapRender].forEach(safe);
    } else if (map.ready) safe(mapTimeUi);
    if (live && refreshDue()) refresh();
  };
  // Just after each quarter boundary; timers in hidden tabs are throttled, so catch up on return
  const armQuarter = () => {
    const jitter = 300 + Math.random() * 1500;
    setTimeout(() => { tick(); armQuarter(); }, QUARTER - (Date.now() % QUARTER) + jitter);
  };
  armQuarter();
  // Between quarters: the map slider's now-mark, and the hourly refresh spread over a minute
  setInterval(tick, 60000 + Math.random() * 5000);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) return;
    tick();
    if (refreshWhenVisible) { refreshWhenVisible = false; if (live) refresh(); }
  });
})();
