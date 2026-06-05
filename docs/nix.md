# Nix Build System

## Flake Structure

The flake produces three outputs:

- **`packages.default`** — the full Ronna Lightspeed desktop binary (Rust + bundled frontend)
- **`apps.default`** — runnable app reference
- **`devShells.default`** — development environment with all native deps

## Build is split into three derivations for caching

`bunCache` (fixed-output, keyed on `bun.lock`) → `frontend` (Vite build) → `packages.default` (Rust, with the built frontend copied in for Tauri).

**Why three and not one:** each layer changes for a different reason. Dependency fetches (the slow, network-bound step) are cached independently of frontend source, which is cached independently of Rust source. A one-shot derivation would re-fetch and re-build everything on any change. The fixed-output bun cache is what lets dependency resolution stay cached across unrelated edits.

## devShell vs nix build: The Viewport Bug

`wrapGAppsHook4` (used in `nix build`) automatically sets GTK/GIO environment variables that webkit2gtk needs to determine correct display scaling. The devShell doesn't get this wrapper, so these must be set manually in `shellHook`:

- **`GIO_EXTRA_MODULES`** — points to `glib-networking` and `dconf` GIO modules. Without this, webkit2gtk can't determine the correct viewport scale on Wayland, causing an insane viewport size (~1.27 billion pixels).
- **`XDG_DATA_DIRS`** — prefixed with `gsettings-desktop-schemas`, `gtk4`, and `gtk3` schema paths. Without this, GTK settings (including display scale) can't be read.

If webkit2gtk renders everything microscopic in `nix develop` but looks fine in the `nix build` binary, it's almost certainly one of these two variables. Compare the wrapper script (`cat result/bin/ronna-lightspeed`) against the devShell env.

## Nix Flake for Claude Code

The Claude Code provider supports a `nix_flake` source mode — users point to a flake that builds the Claude Code CLI binary. During preflight, Ronna runs `nix build <flake_url> --impure --no-link --print-out-paths`, captures the store path, and caches the binary path in provider config.

The flake URL supports XDG environment variable expansion (`$HOME`, `$XDG_CONFIG_HOME`, etc.) so users can reference local flakes with paths like `$HOME/claude-code-flake#default`.
