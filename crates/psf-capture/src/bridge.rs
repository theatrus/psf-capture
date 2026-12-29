//! `psf-capture mcp`: a daemon's MCP server for a program that starts one
//! and talks to it over standard input and output. The daemon can be on
//! another computer.
//!
//! It passes the list of tools and each call on, and adds nothing. A
//! program that speaks streamable HTTP needs none of this: it opens the
//! daemon's `/api/mcp` itself.

use anyhow::{Context, Result, bail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams, ServerConfig,
};
use rmcp::service::{Peer, RequestContext, ServiceError};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, stdio};
use rmcp::{ErrorData, RoleClient, RoleServer, ServerHandler, ServiceExt};
use std::path::{Path, PathBuf};

const TOKEN_VARIABLE: &str = "PSF_CAPTURE_TOKEN";

#[derive(clap::Args)]
pub struct BridgeArgs {
    /// The daemon's address, as you would open the console.
    #[arg(long, default_value = "http://127.0.0.1:7340")]
    url: String,
    /// Reads the API token from this file's first line, rather than from
    /// PSF_CAPTURE_TOKEN. A daemon without accounts needs none.
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,
}

struct Bridge {
    daemon: Peer<RoleClient>,
    info: ServerConfig,
}

/// The daemon's own errors go on as they are.
fn passed_on(e: ServiceError) -> ErrorData {
    match e {
        ServiceError::McpError(e) => e,
        e => {
            // it names every type on the way
            tracing::warn!(error = %e, "no answer");
            ErrorData::internal_error(
                "No answer from the daemon. If this was a command, it may have run: look at the \
                 device before you send it again",
                None,
            )
        }
    }
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        self.info.clone()
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.daemon.list_tools(request).await.map_err(passed_on)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let answer = self.daemon.call_tool(request).await;
        answer.map(Into::into).map_err(passed_on)
    }
}

pub(super) fn token(file: Option<&Path>) -> Result<Option<String>> {
    let text = match file {
        Some(file) => std::fs::read_to_string(file)
            .with_context(|| format!("Could not read {}", file.display()))?,
        None => std::env::var(TOKEN_VARIABLE).unwrap_or_default(),
    };
    let token = text.lines().next().unwrap_or_default().trim();
    if file.is_some() && token.is_empty() {
        bail!("The token file is empty");
    }
    Ok((!token.is_empty()).then(|| token.to_owned()))
}

/// Whether anyone on the way could read what is sent to this address.
fn in_the_open(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or_default();
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    let own = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    !own
}

/// Serves until the program closes standard input.
pub async fn run(args: BridgeArgs) -> Result<()> {
    let url = format!("{}/api/mcp", args.url.trim_end_matches('/'));
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
    if let Some(token) = token(args.token_file.as_deref())? {
        if in_the_open(&url) {
            tracing::warn!("nothing encrypts the token on its way to {url}");
        }
        config = config.auth_header(token);
    }
    let daemon = ()
        .serve(StreamableHttpClientTransport::from_config(config))
        .await
        .with_context(|| {
            format!("Could not reach a daemon at {url}, or it refused; a daemon with accounts needs a token")
        })?;
    let info = daemon.peer().peer_info();
    let info = info.context("The daemon did not introduce itself")?;
    let mut own = ServerConfig::new(info.capabilities.clone());
    if let Some(server) = &info.server_info {
        own = own.with_server_info(server.clone());
    }
    if let Some(rules) = &info.instructions {
        own = own.with_instructions(rules);
    }
    let bridge = Bridge {
        daemon: daemon.peer().clone(),
        info: own,
    };
    tracing::info!("bridging to {url}");
    let served = bridge.serve(stdio()).await?;
    served.waiting().await?;
    daemon.cancel().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_or_https_keeps_a_token_to_itself() {
        for url in [
            "http://127.0.0.1:7340",
            "http://localhost:7340/x",
            "http://[::1]:7340",
            "https://rig.example",
        ] {
            assert!(!in_the_open(url), "{url}");
        }
        for url in ["http://192.168.1.20:7340", "http://localhost.example/"] {
            assert!(in_the_open(url), "{url}");
        }
    }

    #[test]
    fn a_token_is_a_files_first_line() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("token");
        std::fs::write(&file, "psfc_1\r\nmore\n").unwrap();
        assert_eq!(token(Some(&file)).unwrap().as_deref(), Some("psfc_1"));
        std::fs::write(&file, "\n").unwrap();
        assert!(token(Some(&file)).is_err());
    }
}
