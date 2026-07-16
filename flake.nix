{
  description = "Ronna Lightspeed - Multi-agent coding orchestration";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs { inherit system overlays; };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" ];
        };

        tauriNativeDeps = with pkgs; [
          pkg-config
          gobject-introspection
          wrapGAppsHook4
        ];

        tauriBuildInputs = with pkgs; [
          at-spi2-atk
          atkmm
          cairo
          gdk-pixbuf
          glib
          glib-networking
          gtk3
          harfbuzz
          librsvg
          libsoup_3
          pango
          webkitgtk_4_1
          openssl
        ];

        tauriDevDeps = with pkgs; [
          pkg-config
          gobject-introspection

          at-spi2-atk
          atkmm
          cairo
          gdk-pixbuf
          glib
          gtk3
          harfbuzz
          librsvg
          libsoup_3
          pango
          webkitgtk_4_1
          openssl
        ];

        # Fixed-output derivation: fetch bun dependencies into global cache
        bunCache = pkgs.stdenvNoCC.mkDerivation {
          name = "ronna-bun-cache";
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./package.json
              ./bun.lock
            ];
          };
          nativeBuildInputs = [ pkgs.bun pkgs.cacert ];
          impureEnvVars = pkgs.lib.fetchers.proxyImpureEnvVars;
          dontConfigure = true;
          dontFixup = true;
          buildPhase = ''
            export HOME=$TMPDIR
            bun install --frozen-lockfile --cache-dir=$TMPDIR/bun-cache
          '';
          installPhase = ''
            cp -r $TMPDIR/bun-cache $out
          '';
          outputHashMode = "recursive";
          outputHashAlgo = "sha256";
          outputHash = "sha256-hBOpTQFQkkVjPxGl+WUPsP+7R9qT9Sduq/cTMFQkgPU=";
        };

        # Fixed-output derivation: vendor Deno standard library for the runtime harness
        denoCache = pkgs.stdenvNoCC.mkDerivation {
          name = "ronna-deno-vendor";
          src = pkgs.lib.fileset.toSource {
            root = ./harness/runtime;
            fileset = pkgs.lib.fileset.unions [
              ./harness/runtime/deno.json
              ./harness/runtime/deno.lock
              ./harness/runtime/_vendor_all.ts
            ];
          };
          nativeBuildInputs = [ pkgs.deno pkgs.cacert ];
          impureEnvVars = pkgs.lib.fetchers.proxyImpureEnvVars;
          dontConfigure = true;
          dontFixup = true;
          buildPhase = ''
            export HOME=$TMPDIR
            deno install
          '';
          installPhase = ''
            cp -r vendor $out
          '';
          outputHashMode = "recursive";
          outputHashAlgo = "sha256";
          outputHash = "sha256-7SpahrCqjSo3tlTRQheRj6ihYWjxXeyhj2He7wIroBU=";
        };

        # Harness runtime source files (shipped alongside the binary)
        harnessSource = pkgs.lib.fileset.toSource {
          root = ./harness/runtime;
          fileset = pkgs.lib.fileset.unions [
            ./harness/runtime/deno.json
            ./harness/runtime/deno.lock
            ./harness/runtime/main.ts
            ./harness/runtime/sdk
            ./harness/runtime/_vendor_all.ts
          ];
        };

        # Build the Vue/Tailwind frontend to static assets
        frontend = pkgs.stdenvNoCC.mkDerivation {
          name = "ronna-frontend";
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./package.json
              ./bun.lock
              ./index.html
              ./tsconfig.json
              ./tsconfig.node.json
              ./vite.config.ts
              ./src
            ];
          };
          nativeBuildInputs = [ pkgs.bun pkgs.nodejs ];
          dontFixup = true;
          configurePhase = ''
            export HOME=$TMPDIR
            cp -r ${bunCache} $TMPDIR/bun-cache
            chmod -R u+w $TMPDIR/bun-cache
            bun install --frozen-lockfile --cache-dir=$TMPDIR/bun-cache
            patchShebangs node_modules
          '';
          buildPhase = ''
            bun run vue-tsc --noEmit
            bun run vite build
          '';
          installPhase = ''
            cp -r dist $out
          '';
        };
      in
      {
        # The Rust backend is a Cargo workspace now (docs/client-server.md §3):
        # the Tauri shell `src-tauri` builds against the Tauri-free core crates
        # under `crates/`. The build source is therefore the repo root (it must
        # carry the workspace `Cargo.toml`/`Cargo.lock` and every member), and
        # the build is scoped to the shell member via `buildAndTestSubdir`.
        # NOTE: this derivation is proven by `cargo build`/`cargo test` in the
        # devShell; it was not re-verified with `nix build` in this change.
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "ronna-lightspeed";
          version = "0.1.0";
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates/ronna-server/Cargo.toml
              ./crates/ronna-server/src
              ./crates/ronna-server/tests
              ./crates/ronna-contracts/Cargo.toml
              ./crates/ronna-contracts/src
              ./src-tauri/Cargo.toml
              ./src-tauri/build.rs
              ./src-tauri/tauri.conf.json
              ./src-tauri/capabilities
              ./src-tauri/src
              ./src-tauri/icons
              ./src-tauri/gen
            ];
          };

          cargoLock.lockFile = ./Cargo.lock;
          buildAndTestSubdir = "src-tauri";

          # preBuild runs from the unpacked source root (repo root) before the
          # `buildAndTestSubdir` cd; `frontendDist` is `../dist` relative to
          # src-tauri, i.e. repo-root/dist.
          preBuild = ''
            cp -r ${frontend} dist
            mkdir -p harness/runtime
            cp -r ${harnessSource}/. harness/runtime/
            cp -r ${denoCache} harness/runtime/vendor
          '';

          postInstall = ''
            harness=$out/share/ronna-lightspeed/harness/runtime
            mkdir -p "$harness"
            cp -r ${harnessSource}/. "$harness/"
            cp -r ${denoCache} "$harness/vendor"
          '';

          nativeBuildInputs = tauriNativeDeps;
          nativeCheckInputs = [ pkgs.deno ];
          buildInputs = tauriBuildInputs;
        };

        apps.default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/ronna-lightspeed";
        };

        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustToolchain
            cargo-tauri
            bun

            git
            bubblewrap
          ] ++ tauriDevDeps;

          shellHook = ''
            export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath tauriDevDeps}:$LD_LIBRARY_PATH"

            # Keep cargo build artifacts OUT of the flake tree: a `path:` fetch copies
            # the whole directory into the nix store, and an in-tree target/ turns every
            # such copy into a multi-GB store path (observed: 7 x 17 GB in one session).
            export CARGO_TARGET_DIR="''${XDG_CACHE_HOME:-$HOME/.cache}/ronna-lightspeed/target"

            # Match wrapGAppsHook4 environment so webkit2gtk renders correctly on Wayland
            export GIO_EXTRA_MODULES="${pkgs.glib-networking}/lib/gio/modules:${pkgs.dconf.lib}/lib/gio/modules''${GIO_EXTRA_MODULES:+:$GIO_EXTRA_MODULES}"
            export XDG_DATA_DIRS="${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk4}/share/gsettings-schemas/${pkgs.gtk4.name}:${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}''${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
          '';
        };
      }
    );
}
