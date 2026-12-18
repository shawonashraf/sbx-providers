use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::Parser;
use serde_json::{Value, json};
use tempfile::TempDir;

use sbx_providers::{
    Cli, Provider, ProvidersMap, SbxRunner, execute, load_providers, save_providers,
};

struct MockSbx {
    calls: RefCell<Vec<Vec<String>>>,
    remote: RefCell<String>,
    fail_with: RefCell<Option<String>>,
    fail_on: RefCell<Option<String>>,
}

impl MockSbx {
    fn ok() -> Self {
        Self::with_remote(json!({}))
    }

    fn with_remote(remote: Value) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            remote: RefCell::new(serde_json::to_string(&remote).unwrap()),
            fail_with: RefCell::new(None),
            fail_on: RefCell::new(None),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }

    fn remote(&self) -> Value {
        serde_json::from_str(&self.remote.borrow()).unwrap()
    }

    fn set_remote(&self, remote: Value) {
        *self.remote.borrow_mut() = serde_json::to_string(&remote).unwrap();
    }

    fn fail_on(&self, command: &str, message: &str) {
        *self.fail_with.borrow_mut() = Some(message.to_string());
        *self.fail_on.borrow_mut() = Some(command.to_string());
    }
}

impl MockSbx {
    fn execute(&self, args: &[&str]) -> Result<String> {
        self.calls
            .borrow_mut()
            .push(args.iter().map(|arg| (*arg).to_string()).collect());

        if let Some(message) = self.fail_with.borrow().clone() {
            let matches = self
                .fail_on
                .borrow()
                .as_ref()
                .is_none_or(|command| args.get(1) == Some(&command.as_str()));
            if matches {
                bail!("{message}");
            }
        }

        match args {
            ["settings", "get", "model.providers"] => Ok(self.remote.borrow().clone()),
            ["settings", "set", "model.providers", payload] => {
                *self.remote.borrow_mut() = (*payload).to_string();
                Ok(String::new())
            }
            ["settings", "unset", "model.providers"] => {
                *self.remote.borrow_mut() = "{}".to_string();
                Ok(String::new())
            }
            _ => Ok(String::new()),
        }
    }
}

impl SbxRunner for MockSbx {
    fn run(&self, args: &[&str]) -> Result<()> {
        self.execute(args).map(|_| ())
    }

    fn supports_capture(&self) -> bool {
        true
    }

    fn run_capture(&self, args: &[&str]) -> Result<Option<String>> {
        self.execute(args).map(Some)
    }
}

fn config_path(dir: &TempDir) -> PathBuf {
    dir.path()
        .join(".config")
        .join(".sbx-providers")
        .join("providers.json")
}

fn run_cli(args: &[&str], path: &Path, runner: &dyn SbxRunner) -> Result<String> {
    let cli = Cli::try_parse_from(args)?;
    let mut buf = Vec::new();
    execute(cli, path, runner, &mut buf)?;
    Ok(String::from_utf8(buf)?)
}

#[test]
fn add_reads_existing_sbx_providers_and_accumulates() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::with_remote(json!({
        "existing": {
            "url": "https://existing.example/v1",
            "wire": "openai"
        }
    }));

    let out1 = run_cli(
        &[
            "sbx-providers",
            "add",
            "company",
            "--url",
            "https://inference.example.com/v1",
            "--wire",
            "openai",
            "--api-key-env",
            "COMPANY_API_KEY",
            "--name",
            "Company LLM",
        ],
        &path,
        &sbx,
    )
    .unwrap();
    assert_eq!(out1, "Added provider 'company'\n");

    let out2 = run_cli(
        &[
            "sbx-providers",
            "add",
            "claude-gw",
            "--url",
            "https://claude.internal/v1",
            "--wire",
            "anthropic",
        ],
        &path,
        &sbx,
    )
    .unwrap();
    assert_eq!(out2, "Added provider 'claude-gw'\n");

    let expected = json!({
        "existing": {
            "url": "https://existing.example/v1",
            "wire": "openai"
        },
        "company": {
            "url": "https://inference.example.com/v1",
            "wire": "openai",
            "apiKeyEnv": "COMPANY_API_KEY",
            "name": "Company LLM"
        },
        "claude-gw": {
            "url": "https://claude.internal/v1",
            "wire": "anthropic"
        }
    });
    assert_eq!(sbx.remote(), expected);

    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved, expected);

    let calls = sbx.calls();
    assert!(
        calls
            .iter()
            .any(|call| call[0] == "settings" && call[1] == "get")
    );
    let set_calls: Vec<_> = calls.iter().filter(|call| call[1] == "set").collect();
    assert_eq!(set_calls.len(), 2);
}

#[test]
fn add_rejects_duplicate_and_invalid_inputs() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    run_cli(
        &[
            "sbx-providers",
            "add",
            "local",
            "--url",
            "http://localhost:11434/v1",
        ],
        &path,
        &sbx,
    )
    .unwrap();

    let dup_err = run_cli(
        &[
            "sbx-providers",
            "add",
            "local",
            "--url",
            "http://localhost:9999/v1",
        ],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(dup_err.to_string().contains("already exists"));

    let bad_url = run_cli(
        &["sbx-providers", "add", "bad", "--url", "ftp://example.com"],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(bad_url.to_string().contains("http"));

    for malformed in [
        "https://https://spike.example.com/v1",
        "http://https://example.com/v1",
        "https://",
        "https://:8080/v1",
        "http://localhost:99999/v1",
        " https://example.com/v1",
        "https://exa mple.com/v1",
        "https://user:pass@example.com/v1",
        "not-a-url",
    ] {
        let add_err = run_cli(
            &["sbx-providers", "add", "bad", "--url", malformed],
            &path,
            &sbx,
        )
        .unwrap_err();
        assert!(
            add_err.to_string().contains("--url"),
            "expected --url error on add for '{malformed}', got: {add_err:#}"
        );

        let update_err = run_cli(
            &["sbx-providers", "update", "local", "--url", malformed],
            &path,
            &sbx,
        )
        .unwrap_err();
        assert!(
            update_err.to_string().contains("--url"),
            "expected --url error on update for '{malformed}', got: {update_err:#}"
        );
    }

    for invalid_id in ["Bad", "has space", "_leading", ".leading", "line\nbreak"] {
        let err = run_cli(
            &[
                "sbx-providers",
                "add",
                invalid_id,
                "--url",
                "https://a.example/v1",
            ],
            &path,
            &sbx,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("provider ID"),
            "expected provider ID error for '{invalid_id}', got: {err:#}"
        );
    }

    let hyphen_id = run_cli(
        &[
            "sbx-providers",
            "add",
            "--url",
            "https://a.example/v1",
            "--",
            "-leading",
        ],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(hyphen_id.to_string().contains("provider ID"));

    for invalid_env in ["BAD=KEY", "BAD KEY", "1BAD", "BAD-NAME", "BAD\nKEY"] {
        let err = run_cli(
            &[
                "sbx-providers",
                "add",
                "bad-env",
                "--url",
                "https://a.example/v1",
                "--api-key-env",
                invalid_env,
            ],
            &path,
            &sbx,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("--api-key-env"),
            "expected env error for '{invalid_env}', got: {err:#}"
        );
    }

    let bad_name = run_cli(
        &[
            "sbx-providers",
            "add",
            "bad-name",
            "--url",
            "https://a.example/v1",
            "--name",
            "bad\nname",
        ],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(bad_name.to_string().contains("control characters"));

    let empty_id = run_cli(
        &[
            "sbx-providers",
            "add",
            "   ",
            "--url",
            "https://a.example/v1",
        ],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(empty_id.to_string().contains("provider ID"));
}

#[test]
fn valid_urls_with_embedded_urls_are_accepted() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    run_cli(
        &[
            "sbx-providers",
            "add",
            "proxy-query",
            "--url",
            "https://example.com/proxy?target=https://api.example.com",
        ],
        &path,
        &sbx,
    )
    .unwrap();

    run_cli(
        &[
            "sbx-providers",
            "add",
            "proxy-path",
            "--url",
            "https://example.com/https://api.example.com",
        ],
        &path,
        &sbx,
    )
    .unwrap();

    let remote = sbx.remote();
    assert!(remote.get("proxy-query").is_some());
    assert!(remote.get("proxy-path").is_some());
}

#[test]
fn update_modifies_clears_and_preserves_supported_fields() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::with_remote(json!({
        "custom": {
            "url": "https://old.example.com/v1",
            "wire": "openai",
            "apiKeyEnv": "OLD_KEY",
            "name": "Old Name"
        }
    }));

    let out = run_cli(
        &[
            "sbx-providers",
            "update",
            "custom",
            "--url",
            "https://new.example.com/v1",
            "--wire",
            "anthropic",
            "--clear-api-key-env",
            "--clear-name",
        ],
        &path,
        &sbx,
    )
    .unwrap();
    assert_eq!(out, "Updated provider 'custom'\n");

    let expected = json!({
        "custom": {
            "url": "https://new.example.com/v1",
            "wire": "anthropic"
        }
    });
    assert_eq!(sbx.remote(), expected);

    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved, expected);

    run_cli(
        &["sbx-providers", "update", "custom", "--clear-wire"],
        &path,
        &sbx,
    )
    .unwrap();
    assert_eq!(
        sbx.remote(),
        json!({"custom": {"url": "https://new.example.com/v1"}})
    );

    let err_noop = run_cli(&["sbx-providers", "update", "custom"], &path, &sbx).unwrap_err();
    assert!(err_noop.to_string().contains("nothing to update"));

    let err_missing = run_cli(
        &[
            "sbx-providers",
            "update",
            "missing",
            "--url",
            "https://x.example/v1",
        ],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(err_missing.to_string().contains("not found"));
}

#[test]
fn unknown_fields_round_trip_in_provider_json() {
    let value = json!({
        "url": "https://old.example.com/v1",
        "wire": "openai",
        "customHeaders": { "X-Team": "ml" },
        "timeoutSeconds": 60
    });
    let provider: Provider = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(provider).unwrap(), value);
}

#[test]
fn ls_and_get_read_from_sbx() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    let empty = run_cli(&["sbx-providers", "ls"], &path, &sbx).unwrap();
    assert_eq!(empty, "No providers configured.\n");

    let empty_json = run_cli(&["sbx-providers", "list", "--json"], &path, &sbx).unwrap();
    assert_eq!(empty_json.trim(), "{}");

    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        serde_json::to_string(&json!({
            "stale": {
                "url": "https://stale.example/v1"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    sbx.set_remote(json!({
        "local": {
            "url": "http://localhost:11434/v1"
        }
    }));

    let table = run_cli(&["sbx-providers", "ls"], &path, &sbx).unwrap();
    assert!(table.contains("ID"));
    assert!(table.contains("local"));
    assert!(table.contains("http://localhost:11434/v1"));
    assert!(!table.contains("stale"));

    let single = run_cli(&["sbx-providers", "get", "local"], &path, &sbx).unwrap();
    let parsed: Value = serde_json::from_str(&single).unwrap();
    assert_eq!(parsed, json!({ "url": "http://localhost:11434/v1" }));

    let missing = run_cli(&["sbx-providers", "get", "nope"], &path, &sbx).unwrap_err();
    assert!(missing.to_string().contains("not found"));
}

#[test]
fn rm_syncs_remaining_then_unsets_when_last_removed() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    run_cli(
        &["sbx-providers", "add", "a", "--url", "https://a.example/v1"],
        &path,
        &sbx,
    )
    .unwrap();
    run_cli(
        &["sbx-providers", "add", "b", "--url", "https://b.example/v1"],
        &path,
        &sbx,
    )
    .unwrap();

    let out1 = run_cli(&["sbx-providers", "rm", "a"], &path, &sbx).unwrap();
    assert_eq!(out1, "Removed provider 'a'\n");
    assert_eq!(sbx.remote(), json!({"b": {"url": "https://b.example/v1"}}));

    let out2 = run_cli(&["sbx-providers", "remove", "b"], &path, &sbx).unwrap();
    assert_eq!(out2, "Removed provider 'b'\n");
    assert_eq!(sbx.remote(), json!({}));

    let calls = sbx.calls();
    assert_eq!(
        calls.last().unwrap(),
        &vec![
            "settings".to_string(),
            "unset".to_string(),
            "model.providers".to_string()
        ]
    );
    assert!(load_providers(&path).unwrap().is_empty());

    let err_missing = run_cli(&["sbx-providers", "rm", "b"], &path, &sbx).unwrap_err();
    assert!(err_missing.to_string().contains("not found"));
}

#[test]
fn sbx_failure_does_not_mutate_local_file() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    run_cli(
        &["sbx-providers", "add", "a", "--url", "https://a.example/v1"],
        &path,
        &sbx,
    )
    .unwrap();
    let before = fs::read_to_string(&path).unwrap();
    let remote_before = sbx.remote();

    sbx.fail_on("set", "daemon not running");
    let err = run_cli(
        &["sbx-providers", "add", "b", "--url", "https://b.example/v1"],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(err.to_string().contains("daemon not running"));

    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(before, after);
    assert_eq!(sbx.remote(), remote_before);
}

#[test]
fn save_failure_warns_and_does_not_roll_back_sbx() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::create_dir(&path).unwrap();

    let sbx = MockSbx::ok();
    let out1 = run_cli(
        &["sbx-providers", "add", "a", "--url", "https://a.example/v1"],
        &path,
        &sbx,
    )
    .unwrap();
    assert!(out1.contains("Added provider 'a'"));
    assert!(out1.contains("Warning:"));
    assert!(sbx.remote().get("a").is_some());

    let out2 = run_cli(
        &["sbx-providers", "add", "b", "--url", "https://b.example/v1"],
        &path,
        &sbx,
    )
    .unwrap();
    assert!(out2.contains("Added provider 'b'"));

    let remote = sbx.remote();
    assert!(remote.get("a").is_some());
    assert!(remote.get("b").is_some());
}

#[test]
fn corrupt_local_cache_does_not_block_commands() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{ not valid json").unwrap();

    let sbx = MockSbx::with_remote(json!({
        "remote": {
            "url": "https://remote.example/v1"
        }
    }));

    let out = run_cli(&["sbx-providers", "ls"], &path, &sbx).unwrap();
    assert!(out.contains("remote"));

    let out = run_cli(&["sbx-providers", "rm", "remote"], &path, &sbx).unwrap();
    assert_eq!(out, "Removed provider 'remote'\n");
    assert_eq!(sbx.remote(), json!({}));
    assert!(load_providers(&path).unwrap().is_empty());
}

#[test]
fn load_providers_distinguishes_missing_from_inaccessible_paths() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing").join("providers.json");
    assert!(load_providers(&missing).unwrap().is_empty());

    let not_a_dir = dir.path().join("not-a-dir");
    fs::write(&not_a_dir, "file").unwrap();
    let invalid = not_a_dir.join("providers.json");
    assert!(load_providers(&invalid).is_err());
}

#[cfg(unix)]
#[test]
fn save_providers_preserves_permissions_and_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = TempDir::new().unwrap();
    let target = dir.path().join("target.json");
    fs::write(&target, "{}").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();

    let link = dir.path().join("providers.json");
    symlink(&target, &link).unwrap();

    let providers: ProvidersMap = serde_json::from_value(json!({
        "p": {
            "url": "https://p.example/v1"
        }
    }))
    .unwrap();

    save_providers(&link, &providers).unwrap();

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(load_providers(&link).unwrap(), providers);

    let new_file = dir.path().join("new.json");
    save_providers(&new_file, &providers).unwrap();
    assert_eq!(
        fs::metadata(&new_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
