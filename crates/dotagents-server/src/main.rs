use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let addr = dotagents_server::server_addr_from_env()?;
    tracing::info!(%addr, "starting dotagents server");

    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, dotagents_server::app()).await?;
    Ok(())
}
