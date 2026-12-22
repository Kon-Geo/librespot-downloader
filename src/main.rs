use std::sync::{Arc, OnceLock};
use librespot::core::Error;
use librespot_downloader::{
    config::{Config, load_config}, ctx::DLContext, session::setup_session,
    state::{Shared, UiLogger}, url::download_from_stdin, web, worker,
};
use log::{LevelFilter, warn};

static LOGGER: OnceLock<UiLogger> = OnceLock::new();

const USAGE: &str = "Usage: librespot-downloader [serve [--port N] [--offline]]\n  (no arguments)  interactive prompt on stdin\n  serve           web panel on http://127.0.0.1:<port>/ (default port 8080)\n                  --offline  no Spotify login or downloads; browse/manage files only";

#[tokio::main]
async fn main() -> Result<(), Error> {
    let inner = env_logger::builder().filter_module("librespot", LevelFilter::Info).build();
    let max = inner.filter();
    let logger = LOGGER.get_or_init(|| UiLogger { inner, shared: OnceLock::new() });
    let _ = log::set_logger(logger);
    log::set_max_level(max);

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {
            let session = setup_session().await?;
            let mut downloader = DLContext::new(session);
            while download_from_stdin(&mut downloader).await? {}
            Ok(())
        }
        Some("serve") => {
            let mut port = 8080u16;
            let mut offline = false;
            let mut rest = args[1..].iter();
            while let Some(a) = rest.next() {
                match a.as_str() {
                    "--offline" => offline = true,
                    "--port" => match rest.next().and_then(|v| v.parse().ok()) {
                        Some(p) => port = p,
                        None => {
                            eprintln!("{}", USAGE);
                            return Ok(());
                        }
                    },
                    _ => {
                        eprintln!("{}", USAGE);
                        return Ok(());
                    }
                }
            }
            serve(port, offline, logger).await
        }
        Some(_) => {
            eprintln!("{}", USAGE);
            Ok(())
        }
    }
}

async fn serve(port: u16, offline: bool, logger: &UiLogger) -> Result<(), Error> {
    let config = load_config().unwrap_or_else(|e| {
        warn!("Config Fail: {} (using defaults)", e);
        Config::default()
    });
    let shared = Arc::new(Shared::new(config));
    let _ = logger.shared.set(shared.clone());

    if offline {
        shared.offline.store(true, std::sync::atomic::Ordering::SeqCst);
        warn!("Offline mode: downloads are disabled, jobs will stay queued");
        if let Err(e) = web::serve(shared, port).await {
            eprintln!("Web server stopped: {} (is port {} already in use?)", e, port);
        }
        return Ok(());
    }

    let session = setup_session().await?;
    let mut ctx = DLContext::new(session);
    ctx.shared = Some(shared.clone());

    let server = tokio::spawn(web::serve(shared.clone(), port));
    tokio::select! {
        _ = worker::run(&mut ctx, shared.clone()) => {}
        res = server => {
            match res {
                Ok(Err(e)) => eprintln!("Web server stopped: {} (is port {} already in use?)", e, port),
                Err(e) => eprintln!("Web server crashed: {}", e),
                Ok(Ok(())) => {}
            }
        }
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(())
}
