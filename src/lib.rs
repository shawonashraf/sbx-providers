#![warn(clippy::all)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

const SBX_SETTING_KEY: &str = "model.providers";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireProtocol {
    Openai,
    Anthropic,
}

impl fmt::Display for WireProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Openai => f.write_str("openai"),
            Self::Anthropic => f.write_str("anthropic"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire: Option<WireProtocol>,
    #[serde(rename = "apiKeyEnv", skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

pub type ProvidersMap = BTreeMap<String, Provider>;

#[derive(Debug, Parser)]
#[command(
    name = "sbx-providers",
    version,
    about = "Manage Docker Sandboxes (sbx) custom model providers"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Add a new model provider (fails if the ID already exists)
    Add(AddArgs),
    /// Update fields on an existing model provider
    Update(UpdateArgs),
    /// List configured model providers
    #[command(visible_alias = "list")]
    Ls(LsArgs),
    /// Show a single model provider as JSON
    Get {
        /// Provider ID
        id: String,
    },
    /// Remove a model provider
    #[command(visible_alias = "remove")]
    Rm {
        /// Provider ID
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct AddArgs {
    /// Unique provider ID
    pub id: String,
    /// Base HTTP/HTTPS URL of the inference endpoint (e.g. https://api.example.com/v1)
    #[arg(long)]
    pub url: String,
    /// Endpoint API wire protocol
    #[arg(long, value_enum)]
    pub wire: Option<WireProtocol>,
    /// Host environment variable name containing a fallback API key
    #[arg(long)]
    pub api_key_env: Option<String>,
    /// Optional display name for the provider
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Existing provider ID
    pub id: String,
    /// Updated base HTTP/HTTPS URL
    #[arg(long)]
    pub url: Option<String>,
    /// Updated endpoint API wire protocol
    #[arg(long, value_enum, conflicts_with = "clear_wire")]
    pub wire: Option<WireProtocol>,
    /// Remove the wire field (reverts to sbx default)
    #[arg(long)]
    pub clear_wire: bool,
    /// Updated host environment variable name for the API key
    #[arg(long, conflicts_with = "clear_api_key_env")]
    pub api_key_env: Option<String>,
    /// Remove the apiKeyEnv field
    #[arg(long)]
    pub clear_api_key_env: bool,
    /// Updated display name
    #[arg(long, conflicts_with = "clear_name")]
    pub name: Option<String>,
    /// Remove the name field
    #[arg(long)]
    pub clear_name: bool,
}

#[derive(Debug, Args)]
pub struct LsArgs {
    /// Output the raw providers JSON object
    #[arg(long)]
    pub json: bool,
}

pub trait SbxRunner {
    fn run(&self, args: &[&str]) -> Result<()>;
}

pub struct SystemSbxRunner;

impl SbxRunner for SystemSbxRunner {
    fn run(&self, args: &[&str]) -> Result<()> {
        let output = Command::new("sbx")
            .args(args)
            .output()
            .context("failed to run 'sbx' (is Docker Sandboxes installed and on PATH?)")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let details = if !stderr.is_empty() { stderr } else { stdout };
            if details.is_empty() {
                bail!("sbx exited with status {}", output.status);
            }
            bail!("sbx exited with status {}: {details}", output.status);
        }

        Ok(())
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    let home =
        std::env::home_dir().context("could not determine home directory (HOME is not set)")?;
    Ok(home
        .join(".config")
        .join(".sbx-providers")
        .join("providers.json"))
}

pub fn load_providers(path: &Path) -> Result<ProvidersMap> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }

    let contents = fs::read_to_string(path)
        .with_context(|| format!("failed to read providers file '{}'", path.display()))?;
    serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse JSON in '{}'", path.display()))
}

pub fn save_providers(path: &Path, providers: &ProvidersMap) -> Result<()> {
    let parent = path
        .parent()
        .context("providers file path has no parent directory")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create config directory '{}'", parent.display()))?;

    let mut json =
        serde_json::to_string_pretty(providers).context("failed to serialize providers to JSON")?;
    json.push('\n');

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("providers.json");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

    fs::write(&tmp_path, json)
        .with_context(|| format!("failed to write temporary file '{}'", tmp_path.display()))?;

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err)
            .with_context(|| format!("failed to replace providers file '{}'", path.display()));
    }

    Ok(())
}

pub fn execute(
    cli: Cli,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    match cli.command {
        Commands::Add(args) => handle_add(args, config_path, runner, out),
        Commands::Update(args) => handle_update(args, config_path, runner, out),
        Commands::Ls(args) => handle_ls(args, config_path, out),
        Commands::Get { id } => handle_get(&id, config_path, out),
        Commands::Rm { id } => handle_rm(&id, config_path, runner, out),
    }
}

fn handle_add(
    args: AddArgs,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    validate_id(&args.id)?;
    validate_url(&args.url)?;
    if let Some(ref env_var) = args.api_key_env {
        validate_non_empty("--api-key-env", env_var)?;
    }
    if let Some(ref name) = args.name {
        validate_non_empty("--name", name)?;
    }

    let mut providers = load_providers(config_path)?;
    if providers.contains_key(&args.id) {
        bail!(
            "provider '{}' already exists; use 'update' to modify it",
            args.id
        );
    }

    let provider = Provider {
        url: args.url,
        wire: args.wire,
        api_key_env: args.api_key_env,
        name: args.name,
        extra: BTreeMap::new(),
    };
    providers.insert(args.id.clone(), provider);

    sync_and_save(&providers, config_path, runner)?;
    writeln!(out, "Added provider '{}'", args.id)?;
    Ok(())
}

fn handle_update(
    args: UpdateArgs,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    let has_change = args.url.is_some()
        || args.wire.is_some()
        || args.clear_wire
        || args.api_key_env.is_some()
        || args.clear_api_key_env
        || args.name.is_some()
        || args.clear_name;
    if !has_change {
        bail!("nothing to update; pass at least one field flag");
    }

    if let Some(ref url) = args.url {
        validate_url(url)?;
    }
    if let Some(ref env_var) = args.api_key_env {
        validate_non_empty("--api-key-env", env_var)?;
    }
    if let Some(ref name) = args.name {
        validate_non_empty("--name", name)?;
    }

    let mut providers = load_providers(config_path)?;
    let provider = providers
        .get_mut(&args.id)
        .with_context(|| format!("provider '{}' not found", args.id))?;

    if let Some(url) = args.url {
        provider.url = url;
    }
    if args.clear_wire {
        provider.wire = None;
    } else if let Some(wire) = args.wire {
        provider.wire = Some(wire);
    }
    if args.clear_api_key_env {
        provider.api_key_env = None;
    } else if let Some(api_key_env) = args.api_key_env {
        provider.api_key_env = Some(api_key_env);
    }
    if args.clear_name {
        provider.name = None;
    } else if let Some(name) = args.name {
        provider.name = Some(name);
    }

    sync_and_save(&providers, config_path, runner)?;
    writeln!(out, "Updated provider '{}'", args.id)?;
    Ok(())
}

fn handle_ls(args: LsArgs, config_path: &Path, out: &mut impl Write) -> Result<()> {
    let providers = load_providers(config_path)?;
    if args.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&providers)?)?;
        return Ok(());
    }

    if providers.is_empty() {
        writeln!(out, "No providers configured.")?;
        return Ok(());
    }

    write_table(&providers, out)?;
    Ok(())
}

fn handle_get(id: &str, config_path: &Path, out: &mut impl Write) -> Result<()> {
    let providers = load_providers(config_path)?;
    let provider = providers
        .get(id)
        .with_context(|| format!("provider '{id}' not found"))?;
    writeln!(out, "{}", serde_json::to_string_pretty(provider)?)?;
    Ok(())
}

fn handle_rm(
    id: &str,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    let mut providers = load_providers(config_path)?;
    if providers.remove(id).is_none() {
        bail!("provider '{id}' not found");
    }

    sync_and_save(&providers, config_path, runner)?;
    writeln!(out, "Removed provider '{id}'")?;
    Ok(())
}

fn sync_and_save(
    providers: &ProvidersMap,
    config_path: &Path,
    runner: &dyn SbxRunner,
) -> Result<()> {
    if providers.is_empty() {
        runner.run(&["settings", "unset", SBX_SETTING_KEY])?;
    } else {
        let payload =
            serde_json::to_string(providers).context("failed to serialize providers for sbx")?;
        runner.run(&["settings", "set", SBX_SETTING_KEY, &payload])?;
    }

    save_providers(config_path, providers)
}

fn validate_id(id: &str) -> Result<()> {
    if id.trim().is_empty() {
        bail!("provider ID cannot be empty");
    }
    Ok(())
}

fn validate_url(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        bail!("--url must be a valid HTTP/HTTPS URL without whitespace");
    }
    if raw.matches("://").count() > 1 {
        bail!("--url appears to contain a duplicated scheme ('://'): '{raw}'");
    }

    let parsed = Url::parse(raw).with_context(|| format!("invalid --url '{raw}'"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!(
            "--url scheme must be 'http' or 'https' (got '{}')",
            parsed.scheme()
        );
    }
    if parsed.host_str().is_none() {
        bail!("--url must include a host");
    }

    Ok(())
}

fn validate_non_empty(flag: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{flag} cannot be empty");
    }
    Ok(())
}

fn write_table(providers: &ProvidersMap, out: &mut impl Write) -> Result<()> {
    let headers = ["ID", "URL", "WIRE", "API_KEY_ENV", "NAME"];
    let rows: Vec<[String; 5]> = providers
        .iter()
        .map(|(id, p)| {
            [
                id.clone(),
                p.url.clone(),
                p.wire.map_or_else(|| "-".to_string(), |w| w.to_string()),
                p.api_key_env.clone().unwrap_or_else(|| "-".to_string()),
                p.name.clone().unwrap_or_else(|| "-".to_string()),
            ]
        })
        .collect();

    let mut widths = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.len());
        }
    }

    write_row(&headers, &widths, out)?;
    for row in &rows {
        let refs = [
            row[0].as_str(),
            row[1].as_str(),
            row[2].as_str(),
            row[3].as_str(),
            row[4].as_str(),
        ];
        write_row(&refs, &widths, out)?;
    }
    Ok(())
}

fn write_row(cells: &[&str; 5], widths: &[usize; 5], out: &mut impl Write) -> Result<()> {
    let line = format!(
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
        cells[0],
        cells[1],
        cells[2],
        cells[3],
        cells[4],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
    );
    writeln!(out, "{}", line.trim_end())?;
    Ok(())
}
