#![warn(clippy::all)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;
use url::Url;

const SBX_SETTING_KEY: &str = "model.providers";
const CONFIG_DIR_NAME: &str = ".sbx-providers";
const CONFIG_FILE_NAME: &str = "providers.json";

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

    /// Whether this runner can return `sbx` stdout.
    ///
    /// Runners that cannot capture output fall back to the local cache, which
    /// keeps simple test runners compatible.
    fn supports_capture(&self) -> bool {
        false
    }

    /// Run `sbx` and capture stdout when `supports_capture` is true.
    ///
    /// Capture-capable runners should override both methods.
    fn run_capture(&self, args: &[&str]) -> Result<Option<String>> {
        self.run(args)?;
        Ok(None)
    }
}

pub struct SystemSbxRunner;

impl SystemSbxRunner {
    fn run_and_capture(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("sbx")
            .args(args)
            .output()
            .context("failed to run 'sbx' (is Docker Sandboxes installed and on PATH?)")?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = stdout.trim().to_string();
            let details = if !stderr.is_empty() { stderr } else { stdout };
            if details.is_empty() {
                bail!("sbx exited with status {}", output.status);
            }
            bail!("sbx exited with status {}: {details}", output.status);
        }

        Ok(stdout)
    }
}

impl SbxRunner for SystemSbxRunner {
    fn run(&self, args: &[&str]) -> Result<()> {
        self.run_and_capture(args).map(|_| ())
    }

    fn supports_capture(&self) -> bool {
        true
    }

    fn run_capture(&self, args: &[&str]) -> Result<Option<String>> {
        self.run_and_capture(args).map(Some)
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    let config_home = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => {
            let home = std::env::home_dir()
                .context("could not determine home directory (HOME is not set)")?;
            home.join(".config")
        }
    };
    Ok(config_home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
}

pub fn load_providers(path: &Path) -> Result<ProvidersMap> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to read providers file '{}'", path.display()));
        }
    };

    serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse JSON in '{}'", path.display()))
}

pub fn save_providers(path: &Path, providers: &ProvidersMap) -> Result<()> {
    let destination = resolve_destination(path)?;
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_dir_all_secure(parent)?;

    let mut json =
        serde_json::to_string_pretty(providers).context("failed to serialize providers to JSON")?;
    json.push('\n');

    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    let mut temp = tempfile::Builder::new()
        .prefix(&format!(".{file_name}."))
        .suffix(".tmp")
        .tempfile_in(parent)
        .with_context(|| format!("failed to create temporary file in '{}'", parent.display()))?;

    temp.write_all(json.as_bytes())
        .with_context(|| format!("failed to write temporary file for '{}'", path.display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("failed to sync temporary file for '{}'", path.display()))?;

    match fs::metadata(&destination) {
        Ok(metadata) => temp
            .as_file()
            .set_permissions(metadata.permissions())
            .with_context(|| {
                format!(
                    "failed to preserve permissions on '{}'",
                    destination.display()
                )
            })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                temp.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o600))
                    .with_context(|| {
                        format!(
                            "failed to set permissions on temporary file for '{}'",
                            path.display()
                        )
                    })?;
            }
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect providers file '{}'",
                    destination.display()
                )
            });
        }
    }

    temp.persist(&destination)
        .map_err(|err| err.error)
        .with_context(|| {
            format!(
                "failed to replace providers file '{}'",
                destination.display()
            )
        })?;

    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}

fn resolve_destination(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();

    for _ in 0..40 {
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(current),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect providers file '{}'", current.display())
                });
            }
        };

        if !metadata.file_type().is_symlink() {
            return Ok(current);
        }

        let target = fs::read_link(&current)
            .with_context(|| format!("failed to read symlink '{}'", current.display()))?;
        current = if target.is_absolute() {
            target
        } else {
            current
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(""))
                .join(target)
        };
    }

    bail!(
        "too many symbolic links while resolving '{}'",
        path.display()
    )
}

fn create_dir_all_secure(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("failed to create config directory '{}'", path.display()))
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
        Commands::Ls(args) => handle_ls(args, config_path, runner, out),
        Commands::Get { id } => handle_get(&id, config_path, runner, out),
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
        validate_api_key_env(env_var)?;
    }
    if let Some(ref name) = args.name {
        validate_name("--name", name)?;
    }

    let _lock = lock_config(config_path)?;
    let mut providers = load_remote_providers(runner, config_path)?;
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

    commit_providers(&providers, config_path, runner, out)?;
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
        validate_api_key_env(env_var)?;
    }
    if let Some(ref name) = args.name {
        validate_name("--name", name)?;
    }

    let _lock = lock_config(config_path)?;
    let mut providers = load_remote_providers(runner, config_path)?;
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

    commit_providers(&providers, config_path, runner, out)?;
    writeln!(out, "Updated provider '{}'", args.id)?;
    Ok(())
}

fn handle_ls(
    args: LsArgs,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    let providers = load_remote_providers(runner, config_path)?;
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

fn handle_get(
    id: &str,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    let providers = load_remote_providers(runner, config_path)?;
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
    let _lock = lock_config(config_path)?;
    let mut providers = load_remote_providers(runner, config_path)?;
    if providers.remove(id).is_none() {
        bail!("provider '{id}' not found");
    }

    commit_providers(&providers, config_path, runner, out)?;
    writeln!(out, "Removed provider '{id}'")?;
    Ok(())
}

fn commit_providers(
    providers: &ProvidersMap,
    config_path: &Path,
    runner: &dyn SbxRunner,
    out: &mut impl Write,
) -> Result<()> {
    sync_to_sbx(providers, runner)?;

    if let Err(err) = save_providers(config_path, providers) {
        writeln!(
            out,
            "Warning: sbx was updated, but the local cache '{}' could not be written: {err:#}",
            config_path.display()
        )?;
    }

    Ok(())
}

fn load_remote_providers(runner: &dyn SbxRunner, config_path: &Path) -> Result<ProvidersMap> {
    if !runner.supports_capture() {
        return load_providers(config_path);
    }

    let Some(output) = runner
        .run_capture(&["settings", "get", SBX_SETTING_KEY])
        .context("failed to read current model.providers from sbx")?
    else {
        return Ok(BTreeMap::new());
    };
    let output = output.trim();
    if output.is_empty() || output == "null" {
        return Ok(BTreeMap::new());
    }

    serde_json::from_str(output)
        .with_context(|| format!("failed to parse '{SBX_SETTING_KEY}' returned by sbx"))
}

fn sync_to_sbx(providers: &ProvidersMap, runner: &dyn SbxRunner) -> Result<()> {
    validate_providers(providers)?;

    if providers.is_empty() {
        runner.run(&["settings", "unset", SBX_SETTING_KEY])?;
    } else {
        let payload =
            serde_json::to_string(providers).context("failed to serialize providers for sbx")?;
        runner.run(&["settings", "set", SBX_SETTING_KEY, &payload])?;
    }

    Ok(())
}

fn validate_providers(providers: &ProvidersMap) -> Result<()> {
    for (id, provider) in providers {
        validate_id(id).with_context(|| format!("invalid provider ID '{id}'"))?;
        validate_url(&provider.url).with_context(|| format!("invalid URL for provider '{id}'"))?;
        if let Some(ref env_var) = provider.api_key_env {
            validate_api_key_env(env_var)
                .with_context(|| format!("invalid apiKeyEnv for provider '{id}'"))?;
        }
        if let Some(ref name) = provider.name {
            validate_name("--name", name)
                .with_context(|| format!("invalid name for provider '{id}'"))?;
        }
    }
    Ok(())
}

struct ConfigLock {
    file: fs::File,
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn config_lock_path(config_path: &Path) -> PathBuf {
    let parent = config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = config_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    parent.join(format!(".{file_name}.lock"))
}

fn lock_config(config_path: &Path) -> Result<ConfigLock> {
    let resolved = resolve_destination(config_path)?;
    let lock_path = config_lock_path(&resolved);
    let parent = lock_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_dir_all_secure(parent)?;

    let mut options = fs::OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let file = options
        .open(&lock_path)
        .with_context(|| format!("failed to open lock file '{}'", lock_path.display()))?;
    file.lock_exclusive()
        .with_context(|| format!("failed to lock '{}'", lock_path.display()))?;

    Ok(ConfigLock { file })
}

fn validate_id(id: &str) -> Result<()> {
    if id.trim().is_empty() {
        bail!("provider ID cannot be empty");
    }

    let bytes = id.as_bytes();
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        bail!("provider ID must start with a lowercase letter or digit");
    }
    if !bytes
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        bail!("provider ID must contain only lowercase letters, digits, '.', '_' or '-'");
    }

    Ok(())
}

fn validate_url(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        bail!("--url must be a valid HTTP/HTTPS URL without whitespace or control characters");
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
    if matches!(parsed.host_str(), Some("http" | "https")) && parsed.path().starts_with("//") {
        bail!("--url appears to contain a duplicated scheme ('://'): '{raw}'");
    }

    let authority = parsed
        .as_str()
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .unwrap_or("");
    if authority.contains('@') {
        bail!("--url must not contain credentials; use --api-key-env instead");
    }

    Ok(())
}

fn validate_api_key_env(value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("--api-key-env cannot be empty");
    }

    let mut chars = value.chars();
    let first = chars.next().unwrap_or_default();
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        bail!(
            "--api-key-env must be a valid environment variable name (letters, digits, '_', and not starting with a digit)"
        );
    }

    Ok(())
}

fn validate_name(flag: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{flag} cannot be empty");
    }
    if value.chars().any(char::is_control) {
        bail!("{flag} must not contain control characters");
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

    let mut widths = headers.map(UnicodeWidthStr::width);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(UnicodeWidthStr::width(cell.as_str()));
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
    let mut line = String::new();
    for (i, cell) in cells.iter().enumerate() {
        if i > 0 {
            line.push_str("  ");
        }
        line.push_str(cell);
        let padding = widths[i].saturating_sub(UnicodeWidthStr::width(*cell));
        line.push_str(&" ".repeat(padding));
    }
    writeln!(out, "{}", line.trim_end())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("providers.json");
        let lock = lock_config(&config_path).unwrap();
        let lock_path = config_lock_path(&config_path);
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();

        assert!(fs2::FileExt::try_lock_exclusive(&file).is_err());

        drop(lock);
        assert!(fs2::FileExt::try_lock_exclusive(&file).is_ok());
        fs2::FileExt::unlock(&file).unwrap();
    }
}
