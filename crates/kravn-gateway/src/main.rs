use anyhow::Result;
use kravn_gateway::http::server::{serve, Limits};
use kravn_gateway::{app, config::Env, db::Store, logger, otel, services::Services, worker};
use tokio::signal::unix::{signal, SignalKind};

#[tokio::main]
async fn main() -> Result<()> {
    worker::serve_if_asked();
    let env = Env::from_process()?;
    logger::init(env.production);

    // `kravn-gateway migrate` deja las tablas al día y termina. Lo usa el Job de Helm antes de los pods.
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        let db = Store::open(&env.database).await?;
        tracing::info!(db = db.engine(), "schema migrations complete");
        db.close().await;
        return Ok(());
    }

    let address = (env.host.clone(), env.port);
    let services = Services::start(env).await?;
    if let Some(config) = &services.env.otel {
        otel::start(config, services.outbound.clone());
    }
    let listener = tokio::net::TcpListener::bind(&address).await?;
    services.start_background();
    tracing::info!("Kravn is up on http://{}:{}", address.0, address.1);
    serve(listener, app(services.clone()), Limits::default(), async {
        stop_requested().await;
        services.stopping.cancel();
    })
    .await;
    services.shut_down().await;
    otel::flush().await;
    Ok(())
}

async fn stop_requested() {
    let mut terminate = signal(SignalKind::terminate()).expect("se puede escuchar SIGTERM");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tracing::info!("shutting down");
}
