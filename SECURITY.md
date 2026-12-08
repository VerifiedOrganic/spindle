# Security policy

## Reporting a vulnerability

Please don't open a public issue for a suspected vulnerability.

Use GitHub private vulnerability reporting if it is enabled for the
repository. If it isn't, contact the maintainers directly before any public
disclosure, with:

- a description of the issue;
- the affected versions or commits, if known;
- reproduction steps or a proof of concept;
- any mitigation you suggest.

Keep the reproduction minimal, and leave out private manuscripts, API keys,
and other sensitive project data.

## Supported versions

Until 1.0, security fixes land on `main` and ship in new patch releases.

## Local data

Spindle stores each book in SQLite under its data directory, normally the
book's `.spindle/` folder, and makes network requests only to the model
agents you configure. Review database files, exported bible payloads, and
harness artifacts for private story content and secrets before sharing them.

## Protections

| Area | What Spindle does |
|---|---|
| HTTP mode | `SPINDLE_HTTP_ADDR` refuses non-loopback addresses unless `SPINDLE_HTTP_ALLOW_NONLOOPBACK=1` is set. Browser requests that carry an `Origin` header must come from the loopback address. `/console` and `/mcp` have no authentication, so treat HTTP mode like your local terminal |
| API keys | Keys come only from the environment variables named in `api_key_env`. Provider `extra_body` values are kept out of logs, telemetry, and error messages |
| Rating gates | Scene prose goes only to agents cleared for its rating (`general`, `teen`, `mature`, `explicit`). A request with no cleared agent fails closed instead of going elsewhere |
| `prose_path` | `commit_scene` reads only a relative path to a regular UTF-8 file of at most 2 MB inside the book workspace, the folder that contains `.spindle/`. It rejects absolute paths, `..`, paths that resolve outside the workspace, dotfiles, and `.spindle/` internals |
