{
  description = "EsEntity";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs = {
        nixpkgs.follows = "nixpkgs";
      };
    };
    advisory-db = {
      url = "github:rustsec/advisory-db";
      flake = false;
    };
    crane.url = "github:ipetkov/crane";
    process-compose-flake.url = "github:Platonic-Systems/process-compose-flake";
    # The Creusot verifier, release v0.15.0. Used by `devShells.creusot` and
    # the `errlanes-creusot` check; see errlanes/VERIFICATION.md. The version
    # must match `creusot-std` in errlanes/Cargo.toml.
    creusot.url = "github:creusot-rs/creusot/fd4d85b2c237ef93147e99f6a0c04acfc89a6a17";
  };
  outputs = {
    self,
    nixpkgs,
    flake-utils,
    rust-overlay,
    advisory-db,
    crane,
    process-compose-flake,
    creusot,
  }:
    flake-utils.lib.eachDefaultSystem
    (system: let
      overlays = [
        (import rust-overlay)
      ];
      pkgs = import nixpkgs {
        inherit system overlays;
      };
      rustVersion = pkgs.pkgsBuildHost.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      rustToolchain = rustVersion.override {
        extensions = [
          "rust-analyzer"
          "rust-src"
          "rustfmt"
          "clippy"
        ];
      };

      craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;
      creusotPkg = creusot.packages.${system}.free;
      rustSource = pkgs.lib.cleanSourceWith {
        src = craneLib.path ./.;
        filter = path: type:
          (builtins.match ".*\.sqlx/.*" path != null)
          || (builtins.match ".*deny\.toml$" path != null)
          || (builtins.match ".*/README\.md$" path != null)
          || (builtins.match ".*/migrations/.*\.sql$" path != null)
          || (craneLib.filterCargoSources path type);
      };
      commonArgs = {
        src = rustSource;
        SQLX_OFFLINE = "true";
      };
      # For the `errlanes-creusot` check: the Rust sources plus the prover
      # configuration and the committed proof certificates.
      creusotSource = pkgs.lib.cleanSourceWith {
        src = craneLib.path ./.;
        filter = path: type:
          (builtins.match ".*/why3find\.json$" path != null)
          || (builtins.match ".*/why3find\.proofs(/.*)?$" path != null)
          || (rustSource.filter path type);
      };
      creusotVendor = craneLib.vendorCargoDeps {src = rustSource;};
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;

      # `fly` — the Concourse CLI, used by `ci/repipe` to set the pipeline.
      # Mirrors the lana-bank flake: fetch the binary from ci.galoy.io per arch.
      concourseFly = let
        artifacts = {
          x86_64-linux = {
            arch = "amd64";
            platform = "linux";
            hash = "sha256-2K+9KcGyIXUxN/dbOsju6EKLcXDCMKEDwLXSZgIFnZc=";
          };
          aarch64-linux = {
            arch = "arm64";
            platform = "linux";
            hash = "sha256-si+WUXm8B3ItRrUYER0SHAgIHlhjYdZTNLhO4JDNS34=";
          };
          x86_64-darwin = {
            arch = "amd64";
            platform = "darwin";
            hash = "sha256-G9ZHUaAjdChzOhnQdnKuhXTpoO0RzVPY6PleuWOaktM=";
          };
          aarch64-darwin = {
            arch = "arm64";
            platform = "darwin";
            hash = "sha256-j8AqvNbyCgl+AyOHwwlgfxss72Az10fxTlnqI/1lv5g=";
          };
        };
        artifact = artifacts.${system} or (throw "Unsupported fly platform: ${system}");
      in
        pkgs.stdenvNoCC.mkDerivation {
          pname = "fly";
          version = "8.2.4";

          src = pkgs.fetchurl {
            url = "https://ci.galoy.io/api/v1/cli?arch=${artifact.arch}&platform=${artifact.platform}";
            hash = artifact.hash;
          };

          dontUnpack = true;

          installPhase = ''
            install -D -m755 "$src" "$out/bin/fly"
          '';
        };

      nativeBuildInputs = with pkgs; [
        rustToolchain
        alejandra
        sqlx-cli
        cargo-nextest
        cargo-audit
        cargo-deny
        mdbook
        bacon
        postgresql
        process-compose
        curl
        ytt
        concourseFly
      ];

      pgPort = 5432;
      pgUser = "user";
      pgPassword = "password";
      pgDatabase = "pg";

      # ── Per-worktree dev env ───────────────────────────────────────────
      # Derives a base port from a CRC32 of the checkout path so multiple
      # es-entity checkouts can run their dev Postgres in parallel
      devEnv = pkgs.writeShellApplication {
        name = "es-entity-dev-env";
        runtimeInputs = [pkgs.coreutils];
        text = ''
          cwd_hash=$(printf '%s' "$PWD" | cksum | cut -d' ' -f1)
          base_port=$((20000 + (cwd_hash % 120) * 100))

          PGPORT="''${PGPORT:-$base_port}"
          PC_PORT_NUM="''${PC_PORT_NUM:-$((base_port + 1))}"
          DATABASE_URL="postgres://${pgUser}:${pgPassword}@127.0.0.1:$PGPORT/${pgDatabase}?sslmode=disable"

          emit() { printf 'export %s=%q\n' "$1" "$2"; }
          emit PGPORT "$PGPORT"
          emit PC_PORT_NUM "$PC_PORT_NUM"
          emit PGHOST 127.0.0.1
          emit PGUSER ${pgUser}
          emit PGPASSWORD ${pgPassword}
          emit PGDATABASE ${pgDatabase}
          emit DATABASE_URL "$DATABASE_URL"
          emit PG_CON "$DATABASE_URL"
        '';
      };

      # ── Postgres start helper ──────────────────────────────────────────
      pg-start = pkgs.writeShellApplication {
        name = "pg-start";
        runtimeInputs =
          [pkgs.postgresql pkgs.coreutils]
          ++ pkgs.lib.optionals pkgs.stdenv.isLinux [pkgs.util-linux];
        text = ''
          NAME="$1" PORT="$2" PGUSER="$3" DB="$4"
          PGDATA="$PWD/.nix-deps/$NAME"

          # PostgreSQL refuses to run as root. When running as root (e.g. CI),
          # drop privileges to _pgdev (UID 70) via setpriv.
          PG_UID=70
          PG_GID=70
          IS_ROOT=false
          if [ "$(id -u)" = "0" ]; then
            IS_ROOT=true
          fi

          run_pg() {
            if [ "$IS_ROOT" = "true" ]; then
              setpriv --reuid=$PG_UID --regid=$PG_GID --clear-groups -- "$@"
            else
              "$@"
            fi
          }

          mkdir -p "$PWD/.nix-deps"

          if [ ! -f "$PGDATA/PG_VERSION" ]; then
            echo "[$NAME] Initializing data directory at $PGDATA..."
            mkdir -p "$PGDATA"
            if [ "$IS_ROOT" = "true" ]; then chown -R $PG_UID:$PG_GID "$PGDATA"; fi
            run_pg initdb -D "$PGDATA" --username="$PGUSER" --auth=trust --no-locale -E UTF8
            {
              echo "port = $PORT"
              echo "unix_socket_directories = '/tmp'"
              echo "listen_addresses = '127.0.0.1'"
            } >> "$PGDATA/postgresql.conf"
          else
            if [ "$IS_ROOT" = "true" ]; then chown -R $PG_UID:$PG_GID "$PGDATA"; fi
          fi

          if [ -f "$PGDATA/postmaster.pid" ]; then
            run_pg pg_ctl -D "$PGDATA" stop -m immediate 2>/dev/null || rm -f "$PGDATA/postmaster.pid"
          fi

          run_pg postgres -D "$PGDATA" -p "$PORT" -k /tmp &
          PG_PID=$!
          trap 'kill $PG_PID 2>/dev/null; wait $PG_PID 2>/dev/null' EXIT

          while ! pg_isready -p "$PORT" -U "$PGUSER" -h 127.0.0.1 -q 2>/dev/null; do
            kill -0 "$PG_PID" 2>/dev/null || {
              echo "[$NAME] ERROR: postgres exited during startup (port $PORT)" >&2
              exit 1
            }
            sleep 0.1
          done

          if [ "$DB" != "$PGUSER" ]; then
            createdb -p "$PORT" -U "$PGUSER" -h 127.0.0.1 "$DB" 2>/dev/null || {
              if psql -p "$PORT" -U "$PGUSER" -h 127.0.0.1 -lqt | cut -d \| -f 1 | grep -qw "$DB"; then
                echo "[$NAME] Database '$DB' already exists"
              else
                echo "[$NAME] ERROR: Failed to create database '$DB'" >&2
                exit 1
              fi
            }
          fi

          echo "[$NAME] Ready on port $PORT (database: $DB)"
          wait $PG_PID
        '';
      };

      setupDbDev = pkgs.writeShellApplication {
        name = "setup-db-dev";
        runtimeInputs = [pkgs.sqlx-cli pkgs.coreutils];
        text = ''
          eval "$(${devEnv}/bin/es-entity-dev-env)"
          exec sqlx migrate run
        '';
      };

      # ── process-compose: core-pg ───────────────────────────────────────
      pcLib = import process-compose-flake.lib {inherit pkgs;};

      mkPg = {
        name,
        port,
        user,
        db,
      }: {
        command = "${
          pkgs.writeShellApplication {
            name = "start-${name}";
            runtimeInputs = [pg-start];
            text = ''
              exec pg-start ${name} "''${PGPORT:-${toString port}}" ${user} ${db}
            '';
          }
        }/bin/start-${name}";
        readiness_probe = {
          exec.command = "${
            pkgs.writeShellApplication {
              name = "ready-${name}";
              runtimeInputs = [pkgs.postgresql];
              text = ''
                exec psql -p "''${PGPORT:-${toString port}}" -U ${user} -h 127.0.0.1 -d ${db} -c 'SELECT 1' -t -q
              '';
            }
          }/bin/ready-${name}";
          initial_delay_seconds = 1;
          period_seconds = 1;
          failure_threshold = 60;
        };
        shutdown = {
          signal = 2;
          timeout_seconds = 10;
        };
      };

      # Only long-running services live in process-compose. Migrations are run
      # synchronously by callers (Makefile start-deps / nextest-runner) after
      # core-pg is healthy, so tests never start mid-migration.
      baseProcesses = {
        core-pg = mkPg {
          name = "core-pg";
          port = pgPort;
          user = pgUser;
          db = pgDatabase;
        };
      };

      nix-deps-base = pcLib.makeProcessCompose {
        name = "nix-deps-base";
        modules = [
          {
            settings = {
              log_level = "info";
              log_location = ".nix-deps/process-compose.log";
              processes = baseProcesses;
            };
          }
        ];
      };

      # ── CI test runner ────────────────────────────────────────────────
      nextest-runner = pkgs.writeShellScriptBin "nextest-runner" ''
        set -e

        export PATH="${pkgs.lib.makeBinPath [
          pkgs.sqlx-cli
          pkgs.cargo-nextest
          pkgs.coreutils
          pkgs.findutils
          pkgs.gnused
          pkgs.gnumake
          rustToolchain
          pkgs.mdbook
          pkgs.stdenv.cc
        ]}:$PATH"

        # Derive per-worktree ports (PGPORT, PC_PORT_NUM) and connection vars
        # from the checkout path. process-compose and its children inherit
        # this environment, so PG comes up on the derived port.
        eval "$(${devEnv}/bin/es-entity-dev-env)"

        cleanup() {
          echo "Stopping deps..."
          ${nix-deps-base}/bin/nix-deps-base down 2>/dev/null || true
        }
        trap cleanup EXIT

        mkdir -p .nix-deps

        # process-compose reads/writes config under XDG_CONFIG_HOME; the
        # stripped CI image has no /root/.config. Point it at a writable dir.
        export XDG_CONFIG_HOME="''${XDG_CONFIG_HOME:-$PWD/.nix-deps/config}"
        mkdir -p "$XDG_CONFIG_HOME"

        # Create _pgdev user (UID 70) for pg-start's setpriv drop when running as root.
        # Done once here to avoid /etc/passwd races if multiple PGs ever start in parallel.
        if [ "$(id -u)" = "0" ]; then
          if ! getent passwd 70 >/dev/null 2>&1; then
            echo "_pgdev:x:70:70::/tmp:/bin/false" >> /etc/passwd
            echo "_pgdev:x:70:" >> /etc/group
          fi
        fi

        echo "Starting PostgreSQL via process-compose..."
        ${nix-deps-base}/bin/nix-deps-base up -D

        # Bounded readiness wait. `is-ready --wait` has no timeout and hangs on failure
        for i in $(seq 1 60); do
          if ${nix-deps-base}/bin/nix-deps-base project is-ready 2>/dev/null; then
            echo "Services ready after ''${i}x5s"
            break
          fi
          if [ "$i" = "60" ]; then
            echo "ERROR: services not ready after 5 minutes" >&2
            ${nix-deps-base}/bin/nix-deps-base process list || true
            exit 1
          fi
          sleep 5
        done

        echo "Running database migrations..."
        ${setupDbDev}/bin/setup-db-dev

        echo "Running mdbook tests..."
        ./ci/test-book.sh

        echo "Running nextest..."
        cargo nextest run --workspace --features errlanes/classify-reqwest,es-entity/tracing-context --verbose

        echo "Running doc tests..."
        cargo test --doc --workspace

        echo "Building docs..."
        cargo doc --no-deps --workspace

        echo "Tests completed successfully!"
      '';

      # ── Fuzz runner (cargo-fuzz / libFuzzer) ───────────────────────────
      # Wraps the shared ci/vendor/tasks/fuzz.sh (from galoy-concourse-shared)
      # with the Rust toolchain + cargo-fuzz on PATH so the same script runs
      # locally (`nix run .#fuzz`) and in the Concourse `fuzz` job. Pure targets
      # — no Postgres. FUZZ_SECONDS etc. are passed through the environment.
      fuzz-runner = pkgs.writeShellScriptBin "fuzz" ''
        set -e
        export PATH="${pkgs.lib.makeBinPath [
          rustToolchain
          pkgs.cargo-fuzz
          pkgs.gnutar
          pkgs.coreutils
          pkgs.git
          pkgs.stdenv.cc
        ]}:$PATH"
        exec bash ${./ci/vendor/tasks/fuzz.sh} "$@"
      '';
    in
      with pkgs; {
        packages = {
          nextest = nextest-runner;
          fuzz = fuzz-runner;
          setup-db-dev = setupDbDev;
          dev-env = devEnv;
          inherit nix-deps-base;
        };

        apps.setup-db-dev = flake-utils.lib.mkApp {
          drv = setupDbDev;
          name = "setup-db-dev";
        };

        apps.dev-env = flake-utils.lib.mkApp {
          drv = devEnv;
          name = "es-entity-dev-env";
        };

        checks = {
          workspace-fmt = craneLib.cargoFmt commonArgs;
          workspace-clippy = craneLib.cargoClippy (commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-features -- --deny warnings";
            });
          workspace-audit = craneLib.cargoAudit {
            inherit advisory-db;
            src = rustSource;
          };
          workspace-deny = craneLib.cargoDeny {
            src = rustSource;
          };
          # Replays the committed Creusot proofs of the errlanes contracts
          # (errlanes/VERIFICATION.md): fails if a contract no longer holds or
          # a certificate is missing. Dependencies come from the vendored
          # lockfile, so this needs no network.
          errlanes-creusot = stdenv.mkDerivation {
            name = "errlanes-creusot";
            src = creusotSource;
            nativeBuildInputs = [creusotPkg];
            dontConfigure = true;
            buildPhase = ''
              # Everything the tools write stays under the build directory.
              export HOME="$TMPDIR/home"
              export CARGO_HOME="$TMPDIR/cargo-home"
              mkdir -p "$HOME" "$CARGO_HOME"
              cp ${creusotVendor}/config.toml "$CARGO_HOME/config.toml"
              export CARGO_NET_OFFLINE=true
              cargo creusot --replay
            '';
            installPhase = ''
              mkdir -p $out
            '';
          };
          check-fmt = stdenv.mkDerivation {
            name = "check-fmt";
            src = ./.;
            nativeBuildInputs = [alejandra];
            dontBuild = true;
            doCheck = true;
            checkPhase = ''
              alejandra -qc .
            '';
            installPhase = ''
              mkdir -p $out
            '';
          };
        };

        devShells.default = mkShell {
          inherit nativeBuildInputs;
          shellHook = ''
            eval "$(${devEnv}/bin/es-entity-dev-env)"
          '';
        };

        # `nix develop .#creusot -c cargo creusot` proves the errlanes
        # contracts (errlanes/VERIFICATION.md). The `free` package bundles
        # cargo-creusot, its pinned nightly toolchain, Why3, why3find and the
        # SMT solvers; the default package needs the unfree Alt-Ergo 2.6.
        # cargo-creusot writes a why3.conf under $HOME, so HOME points into
        # .nix-deps/ to keep everything inside the checkout.
        devShells.creusot = mkShell {
          packages = [creusotPkg coreutils gnumake git];
          shellHook = ''
            CREUSOT_ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
            export HOME="$CREUSOT_ROOT/.nix-deps/creusot-home"
            mkdir -p "$HOME"
          '';
        };

        formatter = alejandra;
      });
}
