# Native CC Switch integration

Reference: farion1231/cc-switch, local audited revision
9d30ad802e844a426c1d6afa079e7b193b5df496 (MIT).
Preserve upstream copyright and license when importing code.

## Architecture
- Extract desktop-independent service interfaces from upstream; retain provider
  switching transactions and proxy lifecycle rather than editing SQLite directly.
- Adapt Tauri commands to authenticated loopback HTTP and event streaming.
- Reuse upstream frontend through a transport adapter; embed built assets.
- CLI and TUI entry points: cc-switch, /cc-switch, /cc-swtich.
- Use existing CC Switch configuration with migration and concurrency checks.
- Never return secrets in list responses or logs. Protect mutations against
  CSRF and DNS rebinding; bind only to loopback by default.

## Acceptance matrix (all pending unless independently verified)
- Provider CRUD, switch, editor, model discovery and usage.
- Official OAuth/account management and third-party authentication.
- Direct/proxy modes, failover, health checks and routing.
- MCP, prompts, skills, plugins and client configuration.
- Import/export, backup, restore, sync, settings and session management.
- Upstream command inventory and parity tests; explicitly classify desktop-only
  operations and provide equivalent web behavior where feasible.
- Linux CI build, embedded assets, integration tests, real provider smoke tests.
- GitHub artifacts/releases only; no R2.

The existing native configuration compatibility patch is not full integration.
