use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
};

use anyhow::{Context, Result};
use mcpbroker_common::{
    config::Config,
    model::{url, validate_name},
};
use serde_json::Value;

pub async fn run(config: &Config, endpoint: Option<String>) -> Result<()> {
    let scheme = if config.server.tls.enabled() {
        "https"
    } else {
        "http"
    };
    let endpoint =
        url(&endpoint.unwrap_or_else(|| format!("{scheme}://{}", config.server.api.bind)))?;
    let client = reqwest::Client::builder()
        .timeout(
            config
                .server
                .api
                .write_timeout
                .max(std::time::Duration::from_secs(60)),
        )
        .build()?;
    let token = std::env::var("MCP_BROKER_TOKEN").ok();
    let tty = io::stdin().is_terminal();
    let mut lines = io::stdin().lock().lines();
    loop {
        if tty {
            print!("mcpbroker> ");
            io::stdout().flush()?;
        }
        let Some(line) = lines.next() else {
            break;
        };
        let line = line?;
        let (action, arg) = line
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((line.trim(), ""));
        let arg = arg.trim();
        let request = match action {
            "" => continue,
            "\\q" | "quit" | "exit" => break,
            "\\?" | "help" => {
                println!("list | show NAME | create FILE | delete NAME | quit");
                continue;
            }
            "list" => client.get(endpoint.join("/api/servers")?),
            "show" | "delete" => {
                if let Err(error) = validate_name(arg) {
                    eprintln!("{error}");
                    continue;
                }
                let url = endpoint.join(&format!("/api/servers/{arg}"))?;
                if action == "show" {
                    client.get(url)
                } else {
                    client.delete(url)
                }
            }
            "create" => {
                let content = match tokio::fs::read(arg).await {
                    Ok(content) => content,
                    Err(error) => {
                        eprintln!("{error}");
                        continue;
                    }
                };
                let mime = if Path::new(arg).extension().is_some_and(|ext| ext == "json") {
                    "application/json"
                } else {
                    "application/yaml"
                };
                client
                    .post(endpoint.join("/api/servers")?)
                    .header("content-type", mime)
                    .body(content)
            }
            _ => {
                eprintln!("unknown command, use help");
                continue;
            }
        };
        let request = if let Some(token) = &token {
            request.bearer_auth(token)
        } else {
            request
        };
        match request.send().await {
            Ok(reply) => {
                let status = reply.status();
                let text = reply.text().await.context("read management response")?;
                if !status.is_success() {
                    eprintln!("{status} {text}");
                } else if text.is_empty() {
                    println!("OK");
                } else if let Ok(data) = serde_json::from_str::<Value>(&text) {
                    println!("{}", serde_json::to_string_pretty(&data)?);
                } else {
                    println!("{text}");
                }
            }
            Err(error) => eprintln!("{error}"),
        }
    }
    Ok(())
}
