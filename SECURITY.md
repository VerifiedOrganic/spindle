# Security Policy

## Reporting Vulnerabilities

Please do not open a public issue for a suspected vulnerability.

Use GitHub private vulnerability reporting if it is enabled for the repository.
If it is not enabled yet, contact the maintainers directly before public
disclosure with:

- a description of the issue
- affected versions or commits, if known
- reproduction steps or proof of concept
- any suggested mitigation

Use a minimal reproduction and avoid including private manuscripts, API keys, or
other sensitive project data.

## Supported Versions

During the pre-1.0 `0.x` series, security fixes target the current `main`
branch and new patch releases.

## Local Data

Spindle is local-first and stores project data in SQLite under the configured
data directory. Do not share database files, exported Bible payloads, or harness
artifacts unless you have reviewed them for private story content and secrets.

## HTTP Mode, Secrets & Path Confinement

- **Loopback enforcement:** Starting with `SPINDLE_HTTP_ADDR` refuses
  non-loopback bind addresses unless `SPINDLE_HTTP_ALLOW_NONLOOPBACK=1` is set
  explicitly. Browser requests carrying an `Origin` header are checked against
  the loopback authority. `/console` and `/mcp` are unauthenticated on
  localhost — treat localhost HTTP mode with the same trust boundary as your
  local terminal.
- **No secret logging:** API keys are resolved strictly from env vars (`api_key_env`),
  and provider `extra_body` fields are excluded from logs, telemetry, and error
  messages.
- **Rating gates & workspace confinement:** Scene prose dispatches strictly through
  declared rating clearance (`general`, `teen`, `mature`, `explicit`) and fails
  closed when un-cleared. `commit_scene(prose_path)` restricts reads to regular
  UTF-8 files (`<= 2 MB`) inside the `.spindle/` workspace root, rejecting `..`,
  dotfiles, and `.spindle/` internals.
