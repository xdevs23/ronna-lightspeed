# Client-Server Architecture

**Status: accepted 2026-07-12. This document governs the client-server restructure.**

Ronna Lightspeed moves from a Tauri monolith to a client-server architecture:
a headless Rust server that owns everything, and thin clients — a browser, a
desktop shell, later a TUI or remote machines — that attach to it. The desktop
app becomes optional. This document records the decision, the topology, the
wire protocol, and the alternatives that were rejected and why.

## 1. Decision

One `ronna` binary whose core mode is a headless server (axum) owning all
state and behavior: the block ledger, the agency ratchet, providers, worktrees,
the sandbox, SQLite. It serves the Vue SPA over HTTP and speaks a typed
WebSocket protocol for RPC and push. The desktop app is a thin Electron shell
that spawns that same binary as a sidecar and points its window at localhost —
a pure shell (window, tray, shortcut, updates, server lifecycle) with zero
application logic.

Goals, in priority order:

1. **UI becomes a dumb client.** Every client — browser tab, Electron window,
   future TUI — attaches over the same protocol and sees the same ordered
   event stream. The desktop app is never special.
2. **Escape webkit2gtk.** The renderer becomes real Chromium (Electron) or the
   user's own browser. Note honestly: the split *alone* does not fix
   rendering — the shell choice does. Both are part of this decision.
3. **Remote-ready boundary.** The server is the execution boundary. Remoteness
   is a client-side connection concern; the server is never split
   (§6, "no local control plane").

### Why this is low-regret

The expensive part of a client-server system — a deterministic, event-sourced,
single-owner core — already exists and was built to this shape on purpose:

| Today (Tauri)                          | Becomes                              |
| -------------------------------------- | ------------------------------------ |
| `#[tauri::command]` functions          | RPC methods (bodies unchanged)       |
| `tauri::ipc::Channel<T>` streaming     | Ordered push bus → WS broadcast      |
| Block ledger + processed cursor        | The attach model: snapshot + subscribe-from-cursor |
| The latch (boot-burst prevention)      | Server readiness gate + probe        |
| Worktrees, bubblewrap, provider modules | Server-side, untouched              |

The blocks → provider → events → blocks cycle (DECISIONS.md, Provider Bus) and
the "deterministic, reloadable state" rule were the load-bearing preparation.

## 2. Topology

```
Browser tab            Electron shell           (later: TUI, remote client)
     │                       │
     │   HTTP: SPA, probe, attachments
     │   WS:   RPC + ordered push
     └──────────┬────────────┘
                ▼
        ronna server (axum)
        ├─ agency ratchet + block ledger (SQLite)   [unchanged]
        ├─ provider modules                          [unchanged]
        ├─ worktrees + bubblewrap sandbox            [unchanged]
        ├─ push bus: single ordered fan-out to all clients
        ├─ readiness gate (the latch) + /.well-known/ronna/environment
        └─ static SPA serving
```

Artifacts: **two, by decision** (settled question 1). The `ronna` server/CLI
binary is canonical and fully usable standalone (`ronna serve`); the Electron
app bundles it as a sidecar and is purely a launcher-plus-window around it.
The Tauri-era "one binary" identity is superseded: the *server* binary is the
one binary; the shell is packaging.

## 3. Crate and package layout

- `ronna-server` — everything that is `src-tauri/src` today minus Tauri glue,
  plus the axum HTTP/WS layer. The agency, store, llm, tools, and ingestion
  code moves; it does not change.
- `ronna-contracts` — the single wire boundary: serde request/response/push
  types. TypeScript types are generated from this crate (ts-rs or equivalent)
  so client and server cannot drift. This is the existing "no inline JSON on
  the event bus" rule promoted to a crate boundary.
- `src/` (Vue SPA) — unchanged above the data layer. A connection module
  (WS client, reconnect with backoff, snapshot-then-subscribe) replaces the
  `invoke()`/Channel layer.
- `apps/desktop` (Electron) — the shell. No domain logic, ever. The provider
  module isolation rule has a sibling here: **shell code must never contain
  application behavior** — if a feature needs server state, it belongs in the
  server and the shell calls it like any client.

## 4. Wire protocol

One WebSocket per client, two logical channels on it (the Jupyter
shell/IOPub lesson — separate "answer my request" from "tell everyone what
happened"):

- **RPC**: tagged request/response with correlation IDs. These are today's
  Tauri commands, renamed nothing.
- **Push**: the ordered broadcast stream. Every ledger insert, streaming
  delta, and conversation-state change flows through a single ordered push
  bus fanned out to all subscribed clients. There is no per-client bespoke
  emission — the live-tail generalized to N sockets.

Attach semantics: **snapshot + subscribe-from-cursor.** A client attaching to
a conversation reads the block snapshot (BLOCKS_QUERY) and subscribes to
pushes from that position. This is the same replay model the ledger already
guarantees for process restart, now applied to clients. Ordering is the push
bus's job; clients never reorder.

Plain HTTP carries what doesn't want a socket: the readiness probe
(`/.well-known/ronna/environment`), SPA static files, attachment upload and
download.

## 5. Auth and discovery

Escalating by locality (the pattern every surveyed system converged on) —
**and v1 sits at the bottom rung: no auth at all** (settled question 6). The
server binds loopback only; opening `http://localhost:<port>` is being in.
The network boundary (loopback bind + the OS firewall) is the v1 control.
Real auth arrives in v2 with LAN/remote, through the seam below — the token
machinery exists behind the AuthPolicy seam but the v1 default policy accepts
every loopback connection unchallenged.

- **Localhost (v1)**: lockfile at `~/.ronna/server/<port>.lock`, mode 0600 in
  a 0700 dir, containing port, a per-run random token, and the server's PID.
  CLI clients and tooling discover the server through it. The token field is
  written for v2; in v1 nothing checks it.
- **Stale locks**: ungraceful death (SIGKILL, OOM, power loss) leaves the
  lockfile behind. Two rules keep the directory truthful:
  - *Writers sweep.* On startup, before writing its own lock, a server sweeps
    the directory: a lock is stale — and is deleted — when it is unparseable,
    when its PID is dead, or when its PID is alive (PID reuse) but the
    recorded port either refuses the connection or answers the environment
    probe as something other than a Ronna server. An ambiguous probe (timeout
    under load) keeps the lock — deletion requires positive evidence.
    Sweeping connection-refused locks is race-free because the server binds
    its listener **before** writing the lock: a lockfile on disk implies its
    port was already accepting connections.
  - *Readers verify.* A client discovering through the directory must treat a
    lockfile as a lead, not a fact: connect and probe, and ignore the file if
    the probe does not identify a ready Ronna server.
- **Desktop shell**: no lockfile round-trip — the shell delivers a bootstrap
  envelope (mode, port, host, token when auth is active) to the spawned
  server **over stdin**. Never argv (visible in /proc), never a file.
- **LAN / remote (v2, prepared, not built)**: bearer-token auth on the same
  protocol, binding beyond loopback made explicit opt-in. The seam is: auth
  is a policy object resolved per-connection at the WS upgrade, so v2 swaps
  the policy, not the protocol (settled questions 4 and 6).

## 6. Desktop shell

Electron, thin. Responsibilities and nothing else:

- Spawn the bundled `ronna` sidecar, stdin bootstrap, poll the readiness
  probe, restart with capped backoff on crash.
- Window management (multi-window is just multiple windows on the same
  localhost server — settled question 3; the architecture makes it free).
- **Tray and global summon shortcut** — both required (settled question 2):
  the desktop app exists so the user launches *it*, not a browser.
- Auto-update (electron-builder / electron-updater; differential AppImage on
  Linux; the Rust sidecar rides `extraResources`).

Renderer posture: `contextIsolation: true`, `sandbox: true`,
`nodeIntegration: false`. The renderer loads the same SPA a browser loads and
talks WS like any other client. It gets no privileged bridge beyond what the
shell's few affordances (e.g. "open path in file manager") explicitly expose.

## 7. Lifecycle

- **Desktop**: starting the app starts the server (attach-if-running is the
  refinement once single-instance detection exists; spawn is the baseline).
  Closing the last window keeps the server running while agents are working —
  exact shutdown policy is a product decision to settle during implementation.
- **Headless**: `ronna serve` in the foreground. Supervision via a systemd
  user unit is the intended story — **recorded as TODO by decision (settled
  question 5); do not build unit files or socket activation yet.**

## 8. Migration stages

1. **Server extraction.** `ronna-server` + `ronna-contracts`; axum + WS; push
   bus replaces IPC Channels; commands become RPC; lockfile + token; SPA
   serving. The suite moves with the code.
2. **Frontend transport swap.** The connection module replaces
   `invoke()`/Channel wholesale, and **the Tauri shell is dropped here**
   (settled question 7): from this commit the browser is the only client
   until the Electron shell lands — no dual transport, no interim Tauri
   maintenance. `src-tauri` stops being built; its physical removal rides
   stage 3. Full stage-2 scope:
   - The WS connection module: envelope client with correlation IDs,
     reconnect with capped backoff, snapshot-then-subscribe via `seq`,
     `Progress`-frame correlation for streaming RPCs, per-call timeouts.
   - **Result types promoted into `ronna-contracts`** (the carried gap):
     every RPC response payload is a contract struct, ts-rs generated —
     hand-mirrored types in `src/lib/types.ts` and the duplicate `BusEvent`
     definition are deleted. Params-only typing was never the intent.
   - **Server-side directory browser** (settled question 8): an RPC where
     the server lists directories and the UI draws the picker. The server is
     the authority on its own filesystem; a client-OS dialog is a leaked
     concern and is wrong the moment the server is remote. The two native
     `plugin-dialog` call sites migrate to it.
   - **Browser degradations**: window controls render only inside a shell;
     clipboard and open-URL use web APIs (`navigator.clipboard`,
     `window.open`).
   - **Connection-lifecycle UX** (settled question 9): no splash — the UI
     renders immediately; a slim "reconnecting…" banner while detached with
     the composer disabled (snapshot+subscribe catches up on reattach);
     per-RPC timeouts surface inline, retryable errors. Silence is never
     acceptable.
3. **Electron shell.** Spawn/bootstrap/readiness/restart, tray, shortcut,
   updates. Physically remove the Tauri shell and the `src-tauri` glue.
4. **Later, on product pressure:** LAN/bearer, remote environments (known
   environments with multiple access endpoints, client-side), mobile/TUI
   clients, systemd unit. None of these move the server boundary.

Stages 1–2 are the bulk and are shell-agnostic; they would survive even a
different shell decision.

### Stage status

- **Stage 1 — LANDED** (`1471e4d`, 2026-07-16). Workspace crates, Tauri-free
  core, PushHub (ordered, gap-free attach, panic-isolated sinks), contracts
  crate + ts-rs generation, `ronna serve` (probe, WS auth seam, lockfile with
  PID + startup stale-lock sweep, SPA serving), thin `src-tauri` adapters.
  Suite 359 + 14 + 5, zero warnings. Carried gaps, deliberate:
  - `WsSink` outbound queue is unbounded — acceptable for localhost v1;
    backpressure arrives with LAN/bearer.
  - Per-method RPC *result* typing rides stage 2 with the transport swap
    (results currently serialize from the core structs into the envelope's
    `result` slot).
  - The reworked `flake.nix` packaging is devShell-cargo-proven; a full
    `nix build` verification is still owed.
- **Stage 2 — next.** Frontend transport swap, Tauri dropped, scope above
  (rulings of 2026-07-16, settled questions 6–9).
- **Stage 3 — not started.** Electron shell.

## 9. Rejected alternatives

- **Tauri thin client as the destination.** The split fixes the architecture
  but leaves rendering on webkit2gtk — the stated reason for leaving. The
  renderer pain (viewport bugs, silent event breakage, CSS lag) is a
  webview-engine property, unaffected by where the Rust runs. Tauri was the
  interim shell through stage 1 and is dropped at stage 2 (settled
  question 7).
- **Qt WebEngine (cxx-qt).** The only other production-grade Chromium
  embedding; rejected because it imports an entire second UI toolkit plus
  LGPLv3 compliance work to reach the point where Electron already stands.
- **CEF via cef-rs.** The eventual all-Rust Chromium answer — it is literally
  Tauri's own webkit2gtk escape plan — but the bindings are pre-production
  ("nowhere near finished", no ETA). Watch-list: revisit in 12–18 months.
  The thin-shell rule (§6) is what makes that swap cheap later.
- **Servo / Verso.** Architecturally the dream (pure Rust engine, no GTK);
  `servo` 0.1.0 shipped April 2026 with an explicitly unstable API, Verso is
  experimental. Wrong timing, same watch-list.
- **Native Rust UI (GPUI, Slint, egui, Iced, Dioxus-native).** Every one is a
  full frontend rewrite — the Vue composer, block rendering, thinking display,
  and theming are discarded for zero product-visible gain. GPUI's maintainers
  have deprioritized external use; Dioxus-native is alpha.
- **HTTP + SSE instead of WebSocket.** Fine for one-way push (opencode's
  choice), but approvals, composer interactions, and terminal-like futures
  want full duplex on one connection. JSON-RPC-shaped WS is what Codex's
  app-server, ACP, and the Claude Code IDE bridge all converged on.
- **gRPC.** No surveyed desktop-agent system chose it; codegen and tooling
  weight without benefit for a human-facing local daemon.
- **Splitting the server for remote ("local control plane").** Rejected on
  principle: remoteness is an access-endpoint concern of the client. The
  server is always whole — one running server is one environment.
- **PWA/browser as the only desktop story.** Loses tray and global shortcut,
  which are required (§6). The browser client exists and is first-class, but
  it is not the desktop story.

## 10. Settled questions (2026-07-12)

1. Two artifacts accepted: Electron shell app + standalone `ronna` binary
   bundled within it. The server binary is canonical.
2. Desktop shell is a v1 deliverable with **both** tray and global summon
   shortcut — the app is launched directly, not through a browser.
3. Multi-window is multiple clients on one server; no special machinery.
4. Localhost-only auth first (lockfile + token); the per-connection auth
   policy seam is built so LAN/bearer is an addition, not a rework.
5. The desktop app starting the server is the launch story. Headless
   supervision via systemd is recorded as a TODO — intentionally not built
   yet.

Second batch, 2026-07-16 (from the stage-2 dry-run gaps):

6. **v1 has no auth.** Loopback bind + OS firewall is the boundary; open the
   URL and you're in. The AuthPolicy seam and token machinery stay for v2
   (LAN/bearer); the v1 default policy challenges nothing.
7. **Tauri is dropped at stage 2**, not stage 3. Browser is the only client
   until Electron lands. No dual transport was ever built.
8. **Directory picking is a server RPC** (server lists, UI renders). The
   server is the authority on its own filesystem; the client-OS dialog was
   rejected outright as a leaked concern — no "naive first, migrate later".
9. **Connection-lifecycle UX**: full treatment, no splash — immediate UI,
   reconnecting banner + composer disabled while detached, per-RPC timeouts
   as inline retryable errors.
