# gmail-manager

A Rust CLI tool for managing Gmail labels and cleaning up your inbox.  
Designed to be called as shell commands by **OpenClaw**.

---

## Features

- 📋 **List** all Gmail labels with message counts
- ➕ **Create** labels (supports nested labels like `Work/Invoices`)
- 🗑️ **Delete** labels by ID
- 🏷️ **Apply** a label to any messages matching a Gmail search query
- 🚫 **Unsubscribe** — trash matching emails and optionally create a filter to auto-trash future ones
- 🤖 `--json` flag on every command for clean OpenClaw-parseable output

---

## Setup

### 1. Enable the Gmail API

1. Go to [Google Cloud Console](https://console.cloud.google.com/)
2. Create a new project (or use an existing one)
3. Enable the **Gmail API**
4. Go to **APIs & Services → Credentials**
5. Create an **OAuth 2.0 Client ID** (type: *Desktop app*)
6. Download the JSON and save it as `credentials.json`

### 2. Build the binary

```bash
cargo build --release
# Binary will be at: target/release/gmail-manager
```

### 3. First run (OAuth flow)

On first run, the tool will open a browser window for you to authorize Gmail access.
The token is cached in `token_cache.json` so you only do this once.

```bash
./target/release/gmail-manager labels list
```

### 4. Environment variables (recommended for OpenClaw)

```bash
export GMAIL_CREDENTIALS=/path/to/credentials.json
export GMAIL_TOKEN_CACHE=/path/to/token_cache.json
```

---

## Usage

### Labels

```bash
# List all labels
gmail-manager labels list
gmail-manager labels list --json

# Create a label
gmail-manager labels create "Newsletters"
gmail-manager labels create "Work/Invoices" --bg-color "#fb4c2f" --text-color "#ffffff"

# Delete a label (use ID from `labels list`)
gmail-manager labels delete Label_1234567890

# Apply a label to matching messages
gmail-manager labels apply --label Label_1234567890 --query "from:invoices@company.com"
gmail-manager labels apply --label Label_1234567890 --query "subject:invoice" --max 1000
gmail-manager labels apply --label Label_1234567890 --query "from:github.com" --dry-run
```

### Unsubscribe / Clean inbox

```bash
# Trash all emails from a sender
gmail-manager unsubscribe --query "from:newsletter@example.com"

# Trash AND create a filter so future emails are auto-trashed
gmail-manager unsubscribe --query "from:newsletter@example.com" --create-filter

# Preview what would happen without making changes
gmail-manager unsubscribe --query "unsubscribe in:inbox" --dry-run

# Process up to 500 messages
gmail-manager unsubscribe --query "from:spam@example.com" --max 500 --create-filter
```

---

## OpenClaw Integration

Once built, tell OpenClaw the path to the binary and give it these example commands.  
The `--json` flag makes output easy for OpenClaw to parse and summarize.

### Example OpenClaw skill prompt

```
You have access to the `gmail-manager` CLI tool at ~/tools/gmail-manager.
Always pass --json for structured output.

Examples of what you can do:
- List labels:         gmail-manager labels list --json
- Create a label:      gmail-manager labels create "Travel" --json
- Apply a label:       gmail-manager labels apply --label <ID> --query "from:airline.com" --json
- Unsubscribe:         gmail-manager unsubscribe --query "from:spam@example.com" --create-filter --json
- Dry run first:       gmail-manager unsubscribe --query "..." --dry-run --json

When the user asks to clean up emails or organize labels, use these commands.
Always do a --dry-run first and confirm with the user before making destructive changes.
```

### Example OpenClaw conversations

> "Create a label called Receipts and apply it to all emails from Amazon"

OpenClaw would run:
```bash
gmail-manager labels create "Receipts" --json
# → gets label ID from output
gmail-manager labels apply --label <ID> --query "from:@amazon.com" --json
```

> "Unsubscribe me from all marketing emails"

OpenClaw would run:
```bash
gmail-manager unsubscribe --query "unsubscribe in:inbox" --dry-run --json
# → shows count, asks user to confirm
gmail-manager unsubscribe --query "unsubscribe in:inbox" --create-filter --json
```

---

## Gmail Search Query Tips

| Goal | Query |
|------|-------|
| From a sender | `from:sender@example.com` |
| Subject contains | `subject:invoice` |
| Has unsubscribe link | `unsubscribe` |
| Older than 1 year | `older_than:1y` |
| Large emails | `larger:10M` |
| Promotional tab | `category:promotions` |
| Social tab | `category:social` |
| Combine filters | `from:amazon.com subject:order older_than:6m` |

---

## Security Notes

- `credentials.json` and `token_cache.json` contain sensitive auth data — keep them out of git
- Add them to `.gitignore`
- The tool only requests Gmail scopes it needs: `gmail.labels`, `gmail.modify`, `gmail.settings.basic`