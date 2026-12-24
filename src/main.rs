//! spotweb 2 - electricity spot prices, production and consumption from ENTSO-e.

mod cache;
mod countries;
mod db;
mod ecb;
mod emissions;
mod entsoe;
mod flows;
mod forecast;
mod health;
mod i18n;
mod jobs;
mod news;
mod nuclear;
mod outlook;
mod price;
mod reservoir;
mod secrets;
mod timeutil;
mod transmission;
mod weather;
mod web;
mod xml;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use tracing_subscriber::EnvFilter;

// musl's allocator is slow under contention; the static Linux builds use mimalloc instead
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
    name = "spotweb",
    version,
    about = "Electricity spot prices from ENTSO-e - single binary server"
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args, Clone)]
struct CommonArgs {
    /// SQLite database file
    #[arg(
        long,
        env = "SPOTWEB_DB",
        default_value = "db/spotweb.db",
        global = true
    )]
    db: PathBuf,
    /// Enable debug logging (same as RUST_LOG=spotweb=debug)
    #[arg(long, global = true)]
    debug: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Run the web server and the built in scheduler (default)
    Serve(ServeArgs),
    /// Import history from a spotweb 1.x database
    ImportV1 {
        /// Path to the 1.x database
        #[arg(default_value = "db/main.db")]
        path: PathBuf,
    },
    /// Run one or more update jobs once and exit
    RunJob {
        #[arg(value_enum, required = true)]
        jobs: Vec<jobs::Job>,
    },
    /// Fetch prices again for stored days that are incomplete (e.g. history imported from 1.x,
    /// which did not store intervals with a price of exactly zero) and exit
    RepairPrices {
        /// First day to check (default SPOTWEB_HISTORY_START)
        #[arg(long)]
        from: Option<Date>,
        /// Areas to check, e.g. SE3 FR (default all)
        areas: Vec<String>,
    },
    /// Write a consistent copy of the database (safe while the server is running)
    Backup {
        /// Destination file. A name ending in `.zst` is written zstd-compressed.
        dest: PathBuf,
    },
}

#[derive(Args, Clone)]
struct ServeArgs {
    /// Port to listen on
    #[arg(long, env = "SPOTWEB_PORT", default_value_t = 6000)]
    port: u16,
    /// Address to bind
    #[arg(long, env = "SPOTWEB_BIND", default_value = "0.0.0.0")]
    bind: String,
    /// Do not run scheduled data updates (useful for development or a read-only replica)
    #[arg(
        long,
        alias = "no-schedules",
        env = "SPOTWEB_NO_SCHEDULER",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    no_scheduler: bool,
}

impl Default for ServeArgs {
    fn default() -> Self {
        Self {
            port: std::env::var("SPOTWEB_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(6000),
            bind: std::env::var("SPOTWEB_BIND").unwrap_or_else(|_| "0.0.0.0".into()),
            no_scheduler: env_opt("SPOTWEB_NO_SCHEDULER").is_some_and(|v| is_truthy(&v)),
        }
    }
}

/// Runtime configuration, read from environment variables
#[derive(Debug, Clone)]
pub struct Config {
    /// Public base url, used in sitemap.xml (`SPOTWEB_PUBLIC_URL`)
    pub public_url: Option<String>,
    /// Google AdSense client id (`SPOTWEB_ADSENSE`, same as 1.x)
    pub adsense: Option<String>,
    /// Google Analytics measurement id (`SPOTWEB_GA_ID`)
    pub ga_id: Option<String>,
    /// Webpulse Analytics site id (`SPOTWEB_WEBPULSE_ID`), no tracking script when unset
    pub webpulse_id: Option<String>,
    /// Time zone for cron expressions (`SPOTWEB_SCHEDULE_TZ`)
    pub schedule_tz: TimeZone,
    /// First day to back-fill prices from on an empty database (`SPOTWEB_HISTORY_START`)
    pub history_start: Date,
    /// Content-Security-Policy for pages (`SPOTWEB_CSP`: `on`, `report-only` or `off`)
    pub csp: web::Csp,
    /// Requests per minute and client IP to `/api/` (`SPOTWEB_API_RATE_LIMIT`, default off)
    pub api_rate_limit: Option<u32>,
    /// Proxies whose `X-Forwarded-For`/`X-Real-IP` are believed (`SPOTWEB_TRUSTED_PROXIES`)
    pub trusted_proxies: Vec<web::ratelimit::IpNet>,
    /// Local address of the news service (`SPOTWEB_NEWS_BIND`, loopback only), where news can be
    /// loaded with `POST /api/v2/news`. Not started when unset; never on the public port.
    pub news_bind: Option<SocketAddr>,
    /// Bearer token the news service requires (`SPOTWEB_NEWS_TOKEN`). Use
    /// [`Config::usable_news_token`]: a missing or too short token closes the service.
    pub news_token: Option<String>,
}

/// Shortest `SPOTWEB_NEWS_TOKEN` the local news service accepts
pub const NEWS_TOKEN_MIN: usize = 16;

impl Config {
    /// The news token, when it is long enough to be one. Without it the local news service
    /// answers every write and every `/api/v2/local/` request with 503.
    pub fn usable_news_token(&self) -> Option<&str> {
        self.news_token
            .as_deref()
            .filter(|t| t.len() >= NEWS_TOKEN_MIN)
    }
}

fn env_opt(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Same values as clap's `BoolishValueParser` treats as true, so that `SPOTWEB_NO_SCHEDULER`
/// means the same with and without the `serve` subcommand
fn is_truthy(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "1" | "y" | "yes" | "t" | "true" | "on"
    )
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let tz_name = env_opt("SPOTWEB_SCHEDULE_TZ").unwrap_or_else(|| "Europe/Stockholm".into());
        let schedule_tz =
            TimeZone::get(&tz_name).map_err(|e| anyhow::anyhow!("SPOTWEB_SCHEDULE_TZ: {e}"))?;
        let history_start = match env_opt("SPOTWEB_HISTORY_START") {
            Some(s) => s
                .parse::<Date>()
                .context("SPOTWEB_HISTORY_START must be YYYY-MM-DD")?,
            None => jiff::civil::date(2021, 1, 1),
        };
        let csp = match env_opt("SPOTWEB_CSP").as_deref() {
            None | Some("on") | Some("1") | Some("true") => web::Csp::Enforce,
            Some("report-only") => web::Csp::ReportOnly,
            Some("off") | Some("0") | Some("false") => web::Csp::Off,
            Some(other) => {
                anyhow::bail!("SPOTWEB_CSP must be on, report-only or off, not {other:?}")
            }
        };
        let api_rate_limit = match env_opt("SPOTWEB_API_RATE_LIMIT") {
            None => None,
            Some(s) => match s.parse::<u32>() {
                Ok(0) => None,
                Ok(n) => Some(n),
                Err(_) => anyhow::bail!(
                    "SPOTWEB_API_RATE_LIMIT must be a number of requests per minute, not {s:?}"
                ),
            },
        };
        let trusted_proxies = web::ratelimit::parse_trusted_proxies(
            &env_opt("SPOTWEB_TRUSTED_PROXIES").unwrap_or_default(),
        )
        .map_err(|e| anyhow::anyhow!("SPOTWEB_TRUSTED_PROXIES: {e}"))?;
        Ok(Self {
            public_url: env_opt("SPOTWEB_PUBLIC_URL").map(|u| u.trim_end_matches('/').to_string()),
            adsense: env_opt("SPOTWEB_ADSENSE"),
            ga_id: env_opt("SPOTWEB_GA_ID"),
            webpulse_id: env_opt("SPOTWEB_WEBPULSE_ID"),
            schedule_tz,
            history_start,
            csp,
            api_rate_limit,
            trusted_proxies,
            news_bind: match env_opt("SPOTWEB_NEWS_BIND") {
                None => None,
                Some(s) => {
                    let addr: SocketAddr = s.parse().map_err(|_| {
                        anyhow::anyhow!("SPOTWEB_NEWS_BIND must be ip:port, not {s:?}")
                    })?;
                    anyhow::ensure!(
                        addr.ip().is_loopback(),
                        "SPOTWEB_NEWS_BIND must be a loopback address (127.0.0.1 or ::1), not {addr}"
                    );
                    Some(addr)
                }
            },
            news_token: env_opt("SPOTWEB_NEWS_TOKEN"),
        })
    }
}

/// Shared application state
#[derive(Clone)]
pub struct App(Arc<AppInner>);

pub struct AppInner {
    pub db: db::Db,
    pub cache: cache::Cache,
    pub entsoe: entsoe::Client,
    /// MET Norway's weather forecasts, `None` without a contact to name in the requests
    /// (see [`weather::contact`])
    pub weather: Option<weather::Client>,
    pub cfg: Config,
    pub job_locks: jobs::JobLocks,
    pub i18n: i18n::I18n,
    pub http_stats: web::metrics::HttpStats,
    pub api_rate_limiter: Option<web::ratelimit::RateLimiter>,
}

impl std::ops::Deref for App {
    type Target = AppInner;
    fn deref(&self) -> &AppInner {
        &self.0
    }
}

impl App {
    pub fn new(db: db::Db, cfg: Config) -> anyhow::Result<Self> {
        let token = env_opt("API_TOKEN")
            .or_else(|| env_opt("SPOTWEB_API_TOKEN"))
            .unwrap_or_default();
        if let Some(t) = &cfg.news_token {
            // Masked in logs, stored job messages and the public status (as is API_TOKEN)
            secrets::register(t);
        }
        let api_rate_limiter = cfg
            .api_rate_limit
            .map(|n| web::ratelimit::RateLimiter::new(n, cfg.trusted_proxies.clone()));
        Ok(Self(Arc::new(AppInner {
            db,
            cache: cache::Cache::new(),
            entsoe: entsoe::Client::new(token)?,
            weather: weather::contact(cfg.public_url.as_deref())
                .map(|c| weather::Client::new(&c))
                .transpose()?,
            cfg,
            job_locks: jobs::JobLocks::new(),
            i18n: i18n::I18n::load()?,
            http_stats: web::metrics::HttpStats::from_env(),
            api_rate_limiter,
        })))
    }
}

fn init_logging(debug: bool) {
    let default = if debug {
        "spotweb=debug,tower_http=debug,info"
    } else {
        "spotweb=info,warn"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    // journald adds its own timestamps
    let under_systemd = std::env::var_os("JOURNAL_STREAM").is_some();
    // No colour codes in the journal or in redirected output (NO_COLOR is respected too)
    let ansi = !under_systemd
        && std::env::var_os("NO_COLOR").is_none()
        && std::io::IsTerminal::is_terminal(&std::io::stdout());
    // Every log line goes through the secret masking, see `secrets`
    let builder = tracing_subscriber::fmt()
        .with_writer(secrets::log_writer)
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(ansi);
    if under_systemd {
        builder.without_time().init();
    } else {
        builder.init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
    tracing::info!("shutting down");
}

/// How long shutdown waits for running jobs (`SPOTWEB_SHUTDOWN_GRACE_SECS`, default 15)
fn shutdown_grace() -> std::time::Duration {
    let secs = env_opt("SPOTWEB_SHUTDOWN_GRACE_SECS")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(15);
    std::time::Duration::from_secs(secs)
}

async fn serve(app: App, args: ServeArgs) -> anyhow::Result<()> {
    if !app.entsoe.has_token() {
        tracing::warn!(
            "API_TOKEN not set, ENTSO-e data will not be updated (exchange rates still are)"
        );
    }
    if app.cfg.public_url.is_none() {
        tracing::warn!(
            "SPOTWEB_PUBLIC_URL not set, canonical links, sitemap.xml and robots.txt use the request's Host header"
        );
    }
    // No run of this process is in progress yet: rows without `finished` were cut off by a
    // shutdown or crash. `run-job` from the command line at the same moment would be marked too.
    match app
        .db
        .run(|c| {
            Ok(db::queries::job_mark_interrupted(
                c,
                timeutil::now_ms(),
                "interrupted, the server stopped during the run",
            )?)
        })
        .await
    {
        Ok(0) => {}
        Ok(n) => tracing::warn!(runs = n, "marked unfinished job runs as interrupted"),
        Err(e) => tracing::warn!(error = %format!("{e:#}"), "marking unfinished job runs failed"),
    }
    let scheduler = if args.no_scheduler {
        tracing::info!("scheduler disabled");
        None
    } else {
        Some(jobs::start_scheduler(app.clone()).await?)
    };

    let addr: SocketAddr = format!("{}:{}", args.bind, args.port)
        .parse()
        .context("invalid bind address")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    web::metrics::spawn_summary(app.clone());
    if let Some(n) = app.cfg.api_rate_limit {
        tracing::info!(
            per_minute = n,
            trusted_proxies = app.cfg.trusted_proxies.len(),
            "rate limiting /api/ per client IP"
        );
    }
    if let Some(news_addr) = app.cfg.news_bind {
        let news_listener = tokio::net::TcpListener::bind(news_addr)
            .await
            .with_context(|| format!("binding news service {news_addr}"))?;
        let router = web::news_router(app.clone());
        if app.cfg.usable_news_token().is_some() {
            tracing::info!(%news_addr, "local news service listening");
        } else {
            // The site itself must not go down for this, so it is not an error at startup
            tracing::error!(
                %news_addr,
                "SPOTWEB_NEWS_TOKEN is not set or shorter than {NEWS_TOKEN_MIN} characters: \
                 the local news service refuses every request until it is"
            );
        }
        tokio::spawn(async move {
            if let Err(e) = axum::serve(news_listener, router)
                .with_graceful_shutdown(shutdown_signal())
                .await
            {
                tracing::error!(error = %e, "news service stopped");
            }
        });
    }
    tracing::info!(%addr, db = %app.db.path().display(), version = env!("CARGO_PKG_VERSION"), "spotweb listening");
    axum::serve(
        listener,
        web::router(app.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    if let Some(s) = scheduler {
        s.shutdown().await;
    }
    // Let running jobs finish their bookkeeping, for a short while
    let grace = shutdown_grace();
    if !jobs::wait_until_idle(&app, grace).await {
        tracing::warn!(
            secs = grace.as_secs(),
            "jobs still running at shutdown, interrupting"
        );
        let _ = app
            .db
            .run(|c| {
                Ok(db::queries::job_mark_interrupted(
                    c,
                    timeutil::now_ms(),
                    "interrupted, the server was stopped",
                )?)
            })
            .await;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_logging(cli.common.debug);
    let cfg = Config::from_env()?;
    let database = db::Db::open(&cli.common.db)
        .with_context(|| format!("opening {}", cli.common.db.display()))?;

    match cli.command.unwrap_or(Command::Serve(ServeArgs::default())) {
        Command::Serve(args) => serve(App::new(database, cfg)?, args).await,
        Command::ImportV1 { path } => {
            let report =
                tokio::task::spawn_blocking(move || db::import::import_v1(&database, &path))
                    .await??;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        Command::RunJob { jobs: list } => {
            let app = App::new(database, cfg)?;
            let mut failed = false;
            for job in list {
                match jobs::run(&app, job, false).await {
                    Ok(m) => println!("{}: {m}", job.name()),
                    Err(e) => {
                        failed = true;
                        eprintln!(
                            "{}: FAILED {}",
                            job.name(),
                            secrets::redact(&format!("{e:#}"))
                        );
                    }
                }
            }
            if failed {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::RepairPrices { from, areas } => {
            let app = App::new(database, cfg)?;
            let (report, failed) = jobs::repair_prices(&app, from, &areas).await?;
            println!("{report}");
            if failed {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Backup { dest } => {
            tokio::task::spawn_blocking(move || database.backup_to(&dest)).await??;
            println!("backup written");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_matches_clap_boolish() {
        let parser = clap::builder::BoolishValueParser::new();
        let cmd = clap::Command::new("t");
        for v in [
            "1", "0", "yes", "no", "TRUE", "false", "on", "off", "y", "n", "t", "f",
        ] {
            let clap_value = clap::builder::TypedValueParser::parse_ref(
                &parser,
                &cmd,
                None,
                std::ffi::OsStr::new(v),
            )
            .unwrap();
            assert_eq!(is_truthy(v), clap_value, "{v}");
        }
        assert!(!is_truthy("maybe"));
    }
}
