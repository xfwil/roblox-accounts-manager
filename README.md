# RAM — Roblox Account Manager

<p align="center">
  <img src="design/export/ram-banner.png" alt="RAM: all your Roblox accounts, open at the same time" width="100%" />
</p>

<p align="center">
  Desktop app for managing multiple Roblox accounts.<br/>
  Built with <strong>Tauri 2</strong>, <strong>React</strong>, and <strong>Rust</strong>.
</p>

---

## Features

| Category | Details |
|----------|---------|
| **Account Management** | Add, remove, organize accounts with groups and aliases |
| **Multi-Instance** | Run multiple Roblox clients simultaneously (bypasses singleton mutex) |
| **Game Joining** | Join by Place ID, private server link, or share link with server browser |
| **Roblox Home** | Open the Roblox app logged in as an account, without joining a game |
| **Safety Dashboard** | Account standing status (All good / Caution / At risk / Critical) and violation count |
| **Account Utilities** | Change password, email, display name, description, privacy settings |
| **Import / Export** | Import via cookies or username/password/cookie combo; export for backup |
| **Presence Tracking** | Real-time online / in-game / in-studio status |
| **Process Watcher** | Track running Roblox instances per account |
| **Web API** | Local HTTP API for other programs on this PC, protected by a token |
| **Nexus WebSocket** | Real-time communication channel for external clients |
| **Login via WebView** | Browser-based login flow for secure cookie capture |
| **Encrypted Storage** | AES-256 encrypted credentials |
| **System Tray** | Keeps running in the tray after the window is closed (can be turned off in Settings) |
| **Window Size** | Open every Roblox window at one size (off by default, in Settings) |
| **Theming** | Custom theme support |

## Tech Stack

| Layer | Technology |
|-------|-----------|
| Desktop Runtime | [Tauri 2](https://v2.tauri.app/) |
| Backend | Rust |
| Frontend | React 19 + TypeScript |
| Build Tool | Vite |
| Styling | CSS |

## Setup

```bash
npm install
npx tauri dev      # development
npx tauri build    # production
```

Requires [Node.js](https://nodejs.org/) 18+, [Rust](https://www.rust-lang.org/tools/install) stable, and [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

## Local API

Listens on `127.0.0.1` only. The ports are in Settings (Web API 7963, Nexus 7964).

Every request needs the token stored in `%APPDATA%\com.ram.manager\api_token`:

```
Authorization: Bearer <token>
```

Nexus (WebSocket) also accepts it in the address: `ws://127.0.0.1:7964/?token=<token>`.
Requests from web pages are refused, even with the token. The token gives access to
account cookies, so treat it like one.

| Endpoint | What it does |
|---|---|
| `GET /health` | Version |
| `GET /sessions` | Every account with its running client, presence, last game, and the preset names |
| `POST /accounts/{id}/join` | Open Roblox. Body `{"preset_id": "..."}`, `{"place": "a Place ID or server link"}`, or nothing for the last game |
| `GET /accounts`, `/accounts/count`, `/accounts/{id}` | Account details |
| `GET /accounts/{id}/cookie` | The account's cookie |
| `GET /groups` | Group names |

`presence` is `in_game`, `online`, `offline`, `studio`, `home`, `cookie_invalid`, `moderated` or
`unknown`. `home` is a client that was opened on the Roblox home screen and is not in a game: it
didn't drop out of one, so leave it open.

Errors look like `{"error": "...", "code": "..."}`. Codes from join: `not_found`,
`preset_not_found`, `no_game`, `already_running`, `cookie_invalid`, `moderated`,
`rate_limited`, `launch_failed`.

## License

Private — All rights reserved.
