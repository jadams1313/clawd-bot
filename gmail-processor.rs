//! gmail-manager — CLI tool for managing Gmail labels and cleaning up your inbox.
//! Calls the Gmail REST API directly via ureq + OAuth2 device flow.
//! Designed to be invoked as shell commands by OpenClaw.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const GMAIL_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DEVICE_AUTH_URL: &str = "https://oauth2.googleapis.com/device/code";
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify \
                     https://www.googleapis.com/auth/gmail.settings.basic";

// ─── CLI ─────────────────────────────────────────────────────────────────────

#[derive(Parser)]
#[command(
    name = "gmail-manager",
    about = "Manage Gmail labels and clean up inbox. Designed for OpenClaw.",
    version
)]
struct Cli {
    /// Path to credentials JSON (from Google Cloud Console)
    #[arg(long, env = "GMAIL_CREDENTIALS", default_value = "credentials.json")]
    credentials: PathBuf,

    /// Path for cached OAuth2 token
    #[arg(long, env = "GMAIL_TOKEN_CACHE", default_value = "token_cache.json")]
    token_cache: PathBuf,

    /// Output as JSON (recommended for OpenClaw)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Manage Gmail labels
    #[command(subcommand)]
    Labels(LabelCommands),

    /// Trash emails matching a query; optionally create a filter for future ones
    Unsubscribe {
        /// Gmail search query (e.g. "from:newsletter@example.com")
        #[arg(long, short)]
        query: String,
        /// Max messages to process
        #[arg(long, default_value = "100")]
        max: u32,
        /// Also create a Gmail filter to auto-trash future matching emails
        #[arg(long)]
        create_filter: bool,
        /// Preview without making changes
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum LabelCommands {
    /// List all labels
    List,
    /// Create a new label (use "/" for nesting, e.g. "Work/Invoices")
    Create {
        name: String,
        #[arg(long)]
        bg_color: Option<String>,
        #[arg(long)]
        text_color: Option<String>,
    },
    /// Delete a label by ID (get IDs from `labels list`)
    Delete { id: String },
    /// Apply a label to all messages matching a Gmail search query
    Apply {
        #[arg(long)]
        label: String,
        #[arg(long, short)]
        query: String,
        #[arg(long, default_value = "500")]
        max: u32,
        #[arg(long)]
        dry_run: bool,
    },
}

// ─── OAuth2 ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct CredentialsFile {
    installed: Option<OAuthClient>,
    web: Option<OAuthClient>,
}

#[derive(Deserialize, Clone)]
struct OAuthClient {
    client_id: String,
    client_secret: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct TokenCache {
    access_token: String,
    refresh_token: String,
    expires_at: u64, // unix seconds
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn load_credentials(path: &PathBuf) -> Result<OAuthClient> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Cannot read credentials from {path:?}"))?;
    let cf: CredentialsFile =
        serde_json::from_str(&raw).context("Invalid credentials JSON")?;
    cf.installed
        .or(cf.web)
        .context("credentials.json must have an 'installed' or 'web' key")
}

fn load_token(path: &PathBuf) -> Option<TokenCache> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_token(path: &PathBuf, token: &TokenCache) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(token)?).context("Cannot write token cache")
}

/// Refresh access token using the refresh_token grant.
fn refresh_access_token(client: &OAuthClient, refresh_token: &str) -> Result<TokenCache> {
    let resp: Value = ureq::post(TOKEN_URL)
        .send_form(&[
            ("client_id", client.client_id.as_str()),
            ("client_secret", client.client_secret.as_str()),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])
        .context("Token refresh request failed")?
        .into_json()
        .context("Invalid JSON from token endpoint")?;

    Ok(TokenCache {
        access_token: resp["access_token"]
            .as_str()
            .context("No access_token in refresh response")?
            .to_string(),
        refresh_token: refresh_token.to_string(),
        expires_at: now_secs() + resp["expires_in"].as_u64().unwrap_or(3600) - 60,
    })
}

/// Device-code OAuth2 flow (no browser redirect needed — perfect for servers/OpenClaw).
fn device_flow(client: &OAuthClient) -> Result<TokenCache> {
    // Step 1: request device code
    let resp: Value = ureq::post(DEVICE_AUTH_URL)
        .send_form(&[
            ("client_id", client.client_id.as_str()),
            ("scope", SCOPE),
        ])
        .context("Device auth request failed")?
        .into_json()?;

    let device_code = resp["device_code"]
        .as_str()
        .context("No device_code in response")?;
    let user_code = resp["user_code"]
        .as_str()
        .context("No user_code")?;
    let verification_url = resp["verification_url"]
        .as_str()
        .unwrap_or("https://google.com/device");
    let interval = resp["interval"].as_u64().unwrap_or(5);

    eprintln!("\n──────────────────────────────────────────");
    eprintln!("  Authorize gmail-manager in your browser:");
    eprintln!("  URL:  {verification_url}");
    eprintln!("  Code: {user_code}");
    eprintln!("──────────────────────────────────────────");
    eprint!("Waiting for authorization");
    io::stderr().flush()?;

    // Step 2: poll until authorized
    loop {
        std::thread::sleep(std::time::Duration::from_secs(interval));
        eprint!(".");
        io::stderr().flush()?;

        let poll: Value = ureq::post(TOKEN_URL)
            .send_form(&[
                ("client_id", client.client_id.as_str()),
                ("client_secret", client.client_secret.as_str()),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .ok()
            .and_then(|r| r.into_json().ok())
            .unwrap_or(Value::Null);

        if let Some(access) = poll["access_token"].as_str() {
            eprintln!(" Authorized!\n");
            return Ok(TokenCache {
                access_token: access.to_string(),
                refresh_token: poll["refresh_token"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                expires_at: now_secs()
                    + poll["expires_in"].as_u64().unwrap_or(3600)
                    - 60,
            });
        }

        if let Some(err) = poll["error"].as_str() {
            if err != "authorization_pending" && err != "slow_down" {
                bail!("OAuth2 error: {err}");
            }
        }
    }
}

/// Get a valid access token, refreshing or re-authenticating as needed.
fn get_token(creds_path: &PathBuf, cache_path: &PathBuf) -> Result<String> {
    let client = load_credentials(creds_path)?;

    if let Some(cached) = load_token(cache_path) {
        if now_secs() < cached.expires_at {
            return Ok(cached.access_token);
        }
        // Refresh
        if !cached.refresh_token.is_empty() {
            match refresh_access_token(&client, &cached.refresh_token) {
                Ok(new_token) => {
                    save_token(cache_path, &new_token)?;
                    return Ok(new_token.access_token);
                }
                Err(e) => eprintln!("Token refresh failed ({e}), re-authenticating..."),
            }
        }
    }

    // First-time or refresh failed: run device flow
    let token = device_flow(&client)?;
    save_token(cache_path, &token)?;
    Ok(token.access_token)
}

// ─── Gmail API helpers ────────────────────────────────────────────────────────

fn gmail_get(token: &str, path: &str, params: &[(&str, &str)]) -> Result<Value> {
    let query: String = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlenc(v)))
        .collect::<Vec<_>>()
        .join("&");
    let full_url = if query.is_empty() {
        format!("{GMAIL_BASE}{path}")
    } else {
        format!("{GMAIL_BASE}{path}?{query}")
    };
    let resp = ureq::get(&full_url)
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .context("GET request failed")?;
    Ok(resp.into_json()?)
}

fn gmail_post(token: &str, path: &str, body: &Value) -> Result<Value> {
    let url = format!("{GMAIL_BASE}{path}");
    let resp = ureq::post(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Content-Type", "application/json")
        .send_json(body.clone())
        .context("POST request failed")?;
    Ok(resp.into_json()?)
}

fn gmail_delete(token: &str, path: &str) -> Result<()> {
    let url = format!("{GMAIL_BASE}{path}");
    ureq::delete(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .context("DELETE request failed")?;
    Ok(())
}

fn urlenc(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' || c == '~' {
                vec![c]
            } else {
                format!("%{:02X}", c as u32).chars().collect()
            }
        })
        .collect()
}

/// Collect up to `max` message IDs matching `query`.
fn collect_message_ids(token: &str, query: &str, max: u32) -> Result<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    let mut page_token = String::new();

    loop {
        let limit = std::cmp::min(max - ids.len() as u32, 500).to_string();
        let mut params = vec![("q", query), ("maxResults", &limit)];
        if !page_token.is_empty() {
            params.push(("pageToken", &page_token));
        }

        let resp = gmail_get(token, "/messages", &params)?;
        let msgs = resp["messages"].as_array().cloned().unwrap_or_default();
        if msgs.is_empty() {
            break;
        }
        for m in &msgs {
            if let Some(id) = m["id"].as_str() {
                ids.push(id.to_string());
            }
        }
        match resp["nextPageToken"].as_str() {
            Some(tok) if !tok.is_empty() && ids.len() < max as usize => {
                page_token = tok.to_string();
            }
            _ => break,
        }
    }
    Ok(ids)
}

fn extract_from_sender(query: &str) -> Option<String> {
    query
        .split_whitespace()
        .find_map(|p| p.strip_prefix("from:").map(str::to_string))
}

// ─── Label commands ───────────────────────────────────────────────────────────

fn cmd_labels_list(token: &str, as_json: bool) -> Result<()> {
    let resp = gmail_get(token, "/labels", &[])?;
    let labels = resp["labels"].as_array().cloned().unwrap_or_default();

    if as_json {
        println!("{}", serde_json::to_string_pretty(&labels)?);
    } else {
        println!("{:<42} {:<32} {}", "ID", "NAME", "TYPE");
        println!("{}", "─".repeat(82));
        for l in &labels {
            println!(
                "{:<42} {:<32} {}",
                l["id"].as_str().unwrap_or(""),
                l["name"].as_str().unwrap_or(""),
                l["type"].as_str().unwrap_or(""),
            );
        }
        println!("\nTotal: {} labels", labels.len());
    }
    Ok(())
}

fn cmd_labels_create(
    token: &str,
    name: &str,
    bg_color: Option<&str>,
    text_color: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let mut body = json!({ "name": name });
    if bg_color.is_some() || text_color.is_some() {
        body["color"] = json!({
            "backgroundColor": bg_color.unwrap_or(""),
            "textColor": text_color.unwrap_or(""),
        });
    }
    let created = gmail_post(token, "/labels", &body)?;
    if as_json {
        println!("{}", json!({ "id": created["id"], "name": created["name"] }));
    } else {
        println!(
            "Created label \"{}\" → ID: {}",
            created["name"].as_str().unwrap_or(name),
            created["id"].as_str().unwrap_or("?"),
        );
    }
    Ok(())
}

fn cmd_labels_delete(token: &str, id: &str, as_json: bool) -> Result<()> {
    gmail_delete(token, &format!("/labels/{id}"))?;
    if as_json {
        println!("{}", json!({ "deleted": id }));
    } else {
        println!("Deleted label {id}");
    }
    Ok(())
}

fn cmd_labels_apply(
    token: &str,
    label_id: &str,
    query: &str,
    max: u32,
    dry_run: bool,
    as_json: bool,
) -> Result<()> {
    let ids = collect_message_ids(token, query, max)?;

    if ids.is_empty() {
        let out = json!({ "matched": 0, "query": query });
        if as_json { println!("{out}"); } else { println!("No messages matched: \"{query}\""); }
        return Ok(());
    }

    if dry_run {
        let out = json!({ "dry_run": true, "would_label": ids.len(), "label_id": label_id });
        if as_json { println!("{out}"); } else {
            println!("Dry run: would apply label \"{label_id}\" to {} messages", ids.len());
        }
        return Ok(());
    }

    let mut applied = 0usize;
    for chunk in ids.chunks(1000) {
        let body = json!({
            "ids": chunk,
            "addLabelIds": [label_id],
        });
        gmail_post(token, "/messages/batchModify", &body)?;
        applied += chunk.len();
    }

    if as_json {
        println!("{}", json!({ "applied": applied, "label_id": label_id, "query": query }));
    } else {
        println!("Applied label to {applied} messages matching \"{query}\"");
    }
    Ok(())
}

// ─── Unsubscribe ──────────────────────────────────────────────────────────────

fn cmd_unsubscribe(
    token: &str,
    query: &str,
    max: u32,
    create_filter: bool,
    dry_run: bool,
    as_json: bool,
) -> Result<()> {
    let ids = collect_message_ids(token, query, max)?;

    if ids.is_empty() {
        let out = json!({ "matched": 0, "query": query });
        if as_json { println!("{out}"); } else { println!("No messages matched: \"{query}\""); }
        return Ok(());
    }

    if dry_run {
        let out = json!({
            "dry_run": true,
            "would_trash": ids.len(),
            "would_create_filter": create_filter,
            "query": query,
        });
        if as_json { println!("{out}"); } else {
            println!(
                "Dry run: would trash {} messages matching \"{query}\"{}",
                ids.len(),
                if create_filter { " + create auto-trash filter" } else { "" }
            );
        }
        return Ok(());
    }

    // Batch delete (moves to Trash)
    let mut trashed = 0usize;
    for chunk in ids.chunks(1000) {
        let body = json!({ "ids": chunk });
        gmail_post(token, "/messages/batchDelete", &body)?;
        trashed += chunk.len();
    }

    // Optionally create a filter
    let mut filter_id: Option<String> = None;
    if create_filter {
        let criteria = if let Some(sender) = extract_from_sender(query) {
            json!({ "from": sender })
        } else {
            json!({ "query": query })
        };

        let body = json!({
            "criteria": criteria,
            "action": {
                "addLabelIds": ["TRASH"],
                "removeLabelIds": ["INBOX"],
            }
        });

        let filter_resp = gmail_post(token, "/settings/filters", &body)?;
        filter_id = filter_resp["id"].as_str().map(str::to_string);
    }

    if as_json {
        println!(
            "{}",
            json!({ "trashed": trashed, "query": query, "filter_created": filter_id })
        );
    } else {
        println!("Trashed {trashed} messages matching \"{query}\"");
        if let Some(ref fid) = filter_id {
            println!("Created auto-trash filter (ID: {fid})");
        }
    }
    Ok(())
}

// ─── Main ─────────────────────────────────────────────────────────────────────

fn main() -> Result<()> {
    let cli = Cli::parse();
    let token = get_token(&cli.credentials, &cli.token_cache)?;

    match &cli.command {
        Commands::Labels(lc) => match lc {
            LabelCommands::List => cmd_labels_list(&token, cli.json)?,
            LabelCommands::Create { name, bg_color, text_color } => {
                cmd_labels_create(&token, name, bg_color.as_deref(), text_color.as_deref(), cli.json)?
            }
            LabelCommands::Delete { id } => cmd_labels_delete(&token, id, cli.json)?,
            LabelCommands::Apply { label, query, max, dry_run } => {
                cmd_labels_apply(&token, label, query, *max, *dry_run, cli.json)?
            }
        },
        Commands::Unsubscribe { query, max, create_filter, dry_run } => {
            cmd_unsubscribe(&token, query, *max, *create_filter, *dry_run, cli.json)?
        }
    }

    Ok(())
}