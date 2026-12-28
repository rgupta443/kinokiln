//! `kinokiln mcp`: the stdio MCP server Claude Code launches. It never touches models; it
//! forwards to the daemon (starting it on the first tool call) and renders results as
//! JSON text plus small JPEG previews.

mod render;
#[allow(
    clippy::result_large_err,
    reason = "the error is the tool's answer, and is returned at once"
)]
mod server;

pub use server::KinokilnMcp;

use rmcp::ServiceExt;

use crate::paths::Paths;

pub async fn serve_stdio(paths: Paths) -> anyhow::Result<()> {
    let service = KinokilnMcp::new(paths, true)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
