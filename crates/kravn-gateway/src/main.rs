use anyhow::Result;
use kravn_gateway::{app, config};

#[tokio::main]
async fn main() -> Result<()> {
    let port = config::port_from(std::env::var("PORT").ok().as_deref())?;
    let host = config::host_from(std::env::var("HOST").ok().as_deref());
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    println!("Kravn is up on http://{host}:{port}");
    axum::serve(listener, app()).await?;
    Ok(())
}
