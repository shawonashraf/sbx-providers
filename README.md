# sbx-providers

CRUD CLI for managing Docker Sandboxes (`sbx`) custom model providers (`model.providers`).

Because `sbx settings set model.providers '<json>'` replaces the entire provider map on every call, `sbx-providers` tracks your providers in `~/.config/.sbx-providers/providers.json` and syncs the full JSON map to `sbx` on every change.

## Install

```bash
cargo install --path .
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

# Update fields on an existing provider (preserves untouched & unknown JSON fields)
sbx-providers update company --wire anthropic --clear-api-key-env

# Remove a provider (runs `sbx settings unset model.providers` when removing the last one)
sbx-providers rm company
```
