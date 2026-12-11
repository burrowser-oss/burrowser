# Burrowser browser engine: binary license

This repository contains the Burrowser desktop app. It does not contain a browser engine.

| | What it is | License |
|---|---|---|
| This repository | The desktop app (tray host, UI, MCP server, agent adapters), its Rust crates, design assets and translations | Apache-2.0, see [LICENSE](LICENSE) |
| The Burrowser browser engine | A closed-source Chromium build the app downloads at runtime | Proprietary, this document |

The engine is not in this repository and not in any release artifact built from it. The app downloads it at runtime, onto the end user's machine, from Burrowser's own distribution endpoint, and starts it with a signed license token issued to a signed-in Burrowser account.

You may download and run the engine through the Burrowser app on machines you control, subject to the terms of your Burrowser account. You may not redistribute the engine binary, serve it to third parties, or run it without a valid license token.

The Burrowser name and logo are trademarks of the Burrowser project and are not covered by Apache-2.0. Forks must use a different name and logo.
