# sbx-providers

CRUD CLI for managing Docker Sandboxes (`sbx`) custom model providers (`model.providers`).

Because `sbx settings set model.providers '<json>'` replaces the entire provider map on every call, `sbx-providers` reads the current map with `sbx settings get model.providers`, applies one change, and writes the full map back. `sbx` is the source of truth.

After each successful change, the tool updates a local cache at `${XDG_CONFIG_HOME:-~/.config}/.sbx-providers/providers.json`. The cache is only a backup; it is never used to overwrite `sbx` and can be deleted safely. If the cache cannot be written, the tool warns you but keeps the successful `sbx` change.

## Prerequisites

- [Rust / Cargo](https://rustup.rs/) (edition 2024)
- Docker Sandboxes (`sbx`) installed and available on `PATH`

## Install

From a local clone:

```bash
git clone https://github.com/shawonashraf/sbx-providers.git
cd sbx-providers
cargo install --path .
```

Or directly from GitHub:

```bash
cargo install --git https://github.com/shawonashraf/sbx-providers.git
```

Make sure `~/.cargo/bin` is on your `PATH`, then verify:

```bash
sbx-providers --version
```

To uninstall later:

```bash
cargo uninstall sbx-providers
```

## Usage

```bash
# Add a provider (errors if ID already exists)
sbx-providers add company \
  --url https://inference.example.com/v1 \
  --wire openai \
  --api-key-env COMPANY_API_KEY \
  --name "Company LLM"

# List providers (or --json for raw JSON)
sbx-providers ls
sbx-providers ls --json

# Show one provider as JSON
sbx-providers get company

# Update fields on an existing provider (preserves untouched fields)
sbx-providers update company --wire anthropic --clear-api-key-env

# Remove a provider (runs `sbx settings unset model.providers` when removing the last one)
sbx-providers rm company
```

## Configuration

`XDG_CONFIG_HOME` is respected. The default cache path is `~/.config/.sbx-providers/providers.json` when it is unset.
