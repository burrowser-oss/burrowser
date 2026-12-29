# Burrowser

A real browser for your AI agents. Burrowser lives in the tray and gives every agent on your machine (Claude Code, Codex, Gemini CLI, GitHub Copilot, Cursor and anything else that speaks MCP) a browser with a real identity: its own storage, its own fingerprint, its own proxy. The browser window stays hidden while the agent works and pops up only when a person is needed, for a sign-in, a CAPTCHA or a payment confirmation, then hides again.

![An agent opens a profile, asks the person to sign in, gets the browser back and finishes the job](design/readme/demo.gif)

![The profiles screen with four running browsers, one of them waiting for a person](design/readme/profiles.png)

Both pictures are the real interface running on sample data.

## How it works

- Each identity is an isolated browser profile with a consistent, engine-level device fingerprint.
- Agents connect over a local MCP server at `http://127.0.0.1:47800/mcp`, protected by a Bearer token. There is no exposed CDP endpoint.
- When a page needs a person, the agent's tool call waits (up to 10 minutes) while Burrowser shows the window and a notification. Payments and posts are always handed to the person; Burrowser never clicks them for the agent.
- For common reads on a few well-known sites (a GitHub repository, an npm or PyPI package, Hacker News and others) agents can run a ready-made, read-only recipe instead of working through the page.
- The built-in chat runs an agent against a chosen set of identities, with a live view of the browser it is using.

## Supported agents

| Agent | Connects in one click | Chat inside Burrowser |
| --- | --- | --- |
| Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Grok Build, Qwen Code, OpenCode, OpenClaw, Hermes | Yes | Yes |
| Claude Desktop, Cursor, Windsurf, Cline, Kiro, GitHub Copilot in VS Code | Yes | No, chat in the agent's own app |

Any other MCP client works too: point it at the address above with the settings shown on the Agents screen.

## Repository layout

- `src-tauri/`: the desktop shell (Tauri 2): tray, main window, handoff toasts, deep links, keychain, updater.
- `crates/burrowser-core/`: engine launcher, window presence, handoff queue and the MCP server. Plain Rust and tokio, no Tauri.
- `crates/burrowser-agents/`: local agent discovery, one-click connect (every file change and command is shown first), MCP config generation and headless agent adapters.
- `ui/`: React + Vite UI. `ui/src/bridge/mock.ts` lets every screen run in a normal browser with fake data, for example `http://127.0.0.1:1420/?scenario=chat`.
- `design/`: design tokens, components, fonts and logo. `locales/`: UI translations.

## Building

Requirements: Rust stable, the Tauri 2 system dependencies for your platform, Node 20+ and pnpm.

```
pnpm install
pnpm dev          # desktop app (Vite + tauri dev)
pnpm ui:dev       # UI only, with fake data, on http://127.0.0.1:1420
pnpm build:local  # local bundle without updater artifacts
```

Set `BURROWSER_CORE=fake` to run the app without a browser engine. Opening a real browser needs the Burrowser engine and a signed-in Burrowser account, see [BINARY-LICENSE.md](BINARY-LICENSE.md).

## Tests

```
pnpm test
pnpm typecheck
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License

The code in this repository is licensed under [Apache-2.0](LICENSE). The Burrowser browser engine is a separate closed-source binary, see [BINARY-LICENSE.md](BINARY-LICENSE.md). The Burrowser name and logo are trademarks and are not covered by the code license. The agent logos belong to their owners, see [their notice](ui/src/assets/agents/README.md).
