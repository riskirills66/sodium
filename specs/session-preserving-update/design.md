# Session-preserving update — design

## Placement

- **Where:** `crates/sodium-core/src/host.rs` owns host staging and the public socket proxy;
  `transport.rs` adds `default_host_endpoint()`; `crates/sodium-cli/src/bin/sodiumd.rs` selects
  frontend vs `--host`; `client.rs` selects a versioned daemon and marks auto-started frontends;
  `windows/sodium.iss` installs `sodiumd-<version>.exe`.
- **Existing surface:** the public endpoint, wire protocol v18 and all client UI remain unchanged.
  The existing `Server` runs unchanged behind the private host endpoint.

## Architecture

```text
client (GUI/TUI/CLI) ⇄ public endpoint (sodiumd frontend) ⇄ private endpoint (sodium-host)
                                                        └─ owns Server, SessionManager, PTYs, terminal state
```

- The frontend binds `default_endpoint()` as a singleton and byte-proxies each connection to
  `default_host_endpoint()` with two copy directions; when either end finishes both sides are
  closed (Windows named pipes do not support half-close, so the host must see client EOF).
- The frontend ensures the host before accepting: it first tries connecting to the host endpoint;
  only if absent does it copy the current executable by content hash to the per-user runtime
  cache as `sodium-host(.exe)` and spawn it with `--host`. Duplicate host starters lose the host
  bind cleanly, like duplicate public starters.
- The host runs the current `Server` unchanged on `default_host_endpoint()`, owning all sessions,
  PTYs, terminal buffers and viewer state.
- A monitor connection is held by the frontend to the host. When the host exits (last session
  closes), the monitor closes and the frontend exits too. When the frontend exits, only its
  monitor/proxy connections close; the host keeps sessions.
- Auto-started frontends (`SODIUM_DAEMON_AUTOSTART=1`, set by `client::start_local_daemon`) exit
  after 2 seconds with zero active client connections. Manually launched frontends stay until the
  host exits. The host is detached with `setsid` on Unix and `CREATE_NO_WINDOW` on Windows.
- The host binary lives in the per-user runtime cache
  (`%TEMP%/sodium-hosts/<fnv1a-hash>/sodium-host.exe` on Windows,
  `$XDG_RUNTIME_DIR/sodium/hosts/<fnv1a-hash>/sodium-host` or
  `/tmp/sodium-<uid>/hosts/<fnv1a-hash>/sodium-host` on Unix); an installed frontend version can
  be replaced without touching a running host. On Windows a running executable cannot be
  overwritten, so the copy is what makes replacement safe.
- Wire protocol stays v18; the frontend forwards frames byte-for-byte, so old/new frontends and
  clients with the same protocol can share a live host.

## Data and authorization

- No persisted session state, migrations or database. The only new file is the content-addressed
  host binary cache; the directory inherits the user's temp-directory ACL.
- The private host endpoint uses the same user-only socket/named-pipe DACL and permissions as the
  public endpoint. The proxy is local only; SSH still enters through the public endpoint/bridge.

## API and events

- No protocol message, control action or client-visible frame changes; protocol v18.
- `sodiumd --host` is internal and documented as such. Invalid arguments still print the usage
  error and exit 2.
- `daemon_program()` prefers `sodiumd-<version>` next to the running client when present, falling
  back to `sodiumd`. This lets an installed update ship a new daemon without replacing a running
  older one.

## Interface

No UI changes. Users connect exactly as before; update closes client windows and the frontend may
restart, then clients reattach to the same sessions.

## Lean and invariants

- Reuses the existing `Server`, `Listener`, `Stream`, `connect`, `copy_bidirectional`, config and
  protocol; no new dependency, no PTY handle transfer, no state serialization.
- Deliberate limits: host binary version stays live until its sessions drain; incompatible wire
  protocol builds cannot share a host (the frontend does not translate). Both are recorded in
  non-goals/traps.
- Windows installer: `[Files]` excludes `sodiumd.exe` from the wildcard and installs the new daemon
  as `sodiumd-{#AppVersion}.exe`. `CloseApplications=yes` may close client windows, but not the
  running old daemon or temp-file session host.

## Requirement traceability

| Requirement | Implementation |
|---|---|
| R1 | `host.rs` keeps the session-owning process independent; killing/replacing `sodiumd` closes only the proxy |
| R2 | `client.rs` starts a fresh frontend that reconnects to `default_host_endpoint`; monitor/proxy connections forward the existing host |
| R3 | host exits after the last session; auto-started frontend exits after 2 s idle, manual stays; frontend exits when host monitor closes |
| R4 | `windows/sodium.iss` installs `sodiumd-{#AppVersion}.exe` and leaves running daemon/host files untouched; `client.rs` prefers versioned daemon |
| R5 | no session persistence; host process owns all in-memory state and exit/reboot discards it |
| R6 | `connect_or_start_host` returns an error on host startup failure; `sodiumd` exits 1 with `daemon did not start` and drops the public listener |

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| session owner | separate `sodium-host` process running existing `Server` | moving PTY/terminal state via handle transfer/serialization | smallest change that preserves live sessions through frontend/UI update |
| proxy | byte-for-byte `copy_bidirectional` | parse/translate protocol per client | no wire protocol change and zero new protocol state |
| host binary | content-addressed temp copy | install-dir executable | Windows locks running EXEs; temp copy survives installer replacement |
| frontend idle | auto-started exits after 2 s idle; manual stays | all frontends stay / all exit immediately | new client picks installed frontend; manual `sodiumd` keeps foreground expectations |
| installer daemon | versioned `sodiumd-<version>.exe` | replace flat `sodiumd.exe` | avoids restarting/killing a live older daemon during update |

## Risks and rollback

- A host that cannot start fails frontend startup; the listener is dropped so the public endpoint is
  not left bound.
- A host killed/crashed loses its sessions (R5); no state is restored.
- Public/private endpoint permissions follow existing local security; no remote path is introduced.
- Rollback: revert the commit and restore the three installed binaries; no migrations or persisted
  formats are involved. A live old host continues until its sessions close.
