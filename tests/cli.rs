use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::Parser;
use serde_json::{Value, json};
use tempfile::TempDir;

use sbx_providers::{Cli, SbxRunner, execute, load_providers};

struct MockSbx {
    calls: RefCell<Vec<Vec<String>>>,
    fail_with: Option<String>,
}

impl MockSbx {
    fn ok() -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            fail_with: None,
        }
    }

    fn failing(msg: &str) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            fail_with: Some(msg.to_string()),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }
}

impl SbxRunner for MockSbx {
    fn run(&self, args: &[&str]) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(args.iter().map(|s| (*s).to_string()).collect());
        if let Some(ref msg) = self.fail_with {
            bail!("{msg}");
        }
        Ok(())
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
fn add_multiple_providers_accumulates_and_syncs_full_json() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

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

    let calls = sbx.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "settings");
    assert_eq!(calls[1][1], "set");
    assert_eq!(calls[1][2], "model.providers");

    let synced: Value = serde_json::from_str(&calls[1][3]).unwrap();
    assert_eq!(
        synced,
        json!({
            "claude-gw": {
                "url": "https://claude.internal/v1",
                "wire": "anthropic"
            },
            "company": {
                "url": "https://inference.example.com/v1",
                "wire": "openai",
                "apiKeyEnv": "COMPANY_API_KEY",
                "name": "Company LLM"
            }
        })
    );

    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved, synced);
}

#[test]
fn add_rejects_duplicate_id_and_invalid_inputs() {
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
    assert_eq!(sbx.calls().len(), 1);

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

    assert_eq!(sbx.calls().len(), 1);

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
    assert!(empty_id.to_string().contains("cannot be empty"));
}

#[test]
fn update_modifies_clears_and_preserves_unknown_fields() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({
            "custom": {
                "url": "https://old.example.com/v1",
                "wire": "openai",
                "apiKeyEnv": "OLD_KEY",
                "name": "Old Name",
                "customHeaders": { "X-Team": "ml" },
                "timeoutSeconds": 60
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let sbx = MockSbx::ok();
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

    let calls = sbx.calls();
    assert_eq!(calls.len(), 1);
    let synced: Value = serde_json::from_str(&calls[0][3]).unwrap();
    assert_eq!(
        synced,
        json!({
            "custom": {
                "url": "https://new.example.com/v1",
                "wire": "anthropic",
                "customHeaders": { "X-Team": "ml" },
                "timeoutSeconds": 60
            }
        })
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
fn ls_and_get_output_formats() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let sbx = MockSbx::ok();

    let empty = run_cli(&["sbx-providers", "ls"], &path, &sbx).unwrap();
    assert_eq!(empty, "No providers configured.\n");

    let empty_json = run_cli(&["sbx-providers", "list", "--json"], &path, &sbx).unwrap();
    assert_eq!(empty_json.trim(), "{}");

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

    let table = run_cli(&["sbx-providers", "ls"], &path, &sbx).unwrap();
    assert!(table.contains("ID"));
    assert!(table.contains("local"));
    assert!(table.contains("http://localhost:11434/v1"));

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

    let out2 = run_cli(&["sbx-providers", "remove", "b"], &path, &sbx).unwrap();
    assert_eq!(out2, "Removed provider 'b'\n");

    let calls = sbx.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[2],
        vec![
            "settings",
            "set",
            "model.providers",
            r#"{"b":{"url":"https://b.example/v1"}}"#
        ]
    );
    assert_eq!(calls[3], vec!["settings", "unset", "model.providers"]);
    assert!(load_providers(&path).unwrap().is_empty());

    let err_missing = run_cli(&["sbx-providers", "rm", "b"], &path, &sbx).unwrap_err();
    assert!(err_missing.to_string().contains("not found"));
}

#[test]
fn sbx_failure_does_not_mutate_local_file() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    let ok_sbx = MockSbx::ok();

    run_cli(
        &["sbx-providers", "add", "a", "--url", "https://a.example/v1"],
        &path,
        &ok_sbx,
    )
    .unwrap();
    let before = fs::read_to_string(&path).unwrap();

    let bad_sbx = MockSbx::failing("daemon not running");
    let err = run_cli(
        &["sbx-providers", "add", "b", "--url", "https://b.example/v1"],
        &path,
        &bad_sbx,
    )
    .unwrap_err();
    assert!(err.to_string().contains("daemon not running"));

    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(before, after);
}

#[test]
fn corrupted_json_returns_error_instead_of_overwriting() {
    let dir = TempDir::new().unwrap();
    let path = config_path(&dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{ not valid json").unwrap();

    let sbx = MockSbx::ok();
    let err = run_cli(
        &["sbx-providers", "add", "a", "--url", "https://a.example/v1"],
        &path,
        &sbx,
    )
    .unwrap_err();
    assert!(err.to_string().contains("failed to parse JSON"));
    assert!(sbx.calls().is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ not valid json");
}
