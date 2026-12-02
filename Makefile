NIX_DEPS_DIR := .nix-deps

# Seconds each fuzz target runs in `make fuzz`.
FUZZ_TIME := 60

.PHONY: start-deps clean-deps setup-db reset-deps sqlx-prepare check-code test-book test-chapter serve-book fuzz creusot-prove creusot-replay

start-deps:
	@mkdir -p $(NIX_DEPS_DIR)
	@set -e; \
	  eval "$$(nix run .#dev-env)"; \
	  nix run .#nix-deps-base -- up -D; \
	  for i in $$(seq 1 60); do \
	    if nix run .#nix-deps-base -- project is-ready 2>/dev/null; then break; fi; \
	    if [ "$$i" = "60" ]; then \
	      echo "ERROR: deps not ready after 5 minutes" >&2; \
	      nix run .#nix-deps-base -- process list || true; \
	      exit 1; \
	    fi; \
	    sleep 5; \
	  done; \
	  nix run .#setup-db-dev

clean-deps:
	-@eval "$$(nix run .#dev-env)"; nix run .#nix-deps-base -- down
	chmod -R u+w $(NIX_DEPS_DIR) 2>/dev/null || true
	rm -rf $(NIX_DEPS_DIR)

setup-db:
	nix run .#setup-db-dev

reset-deps: clean-deps start-deps

test-book:
	./ci/test-book.sh

serve-book:
	mdbook serve book --open

test-chapter:
	./ci/test-book.sh --chapter "$(CHAPTER)"

check-code:
	nix flake check

# Coverage-guided fuzzing via the shared script (ci/fuzz.sh), also used by
# `nix run .#fuzz` and the Concourse `fuzz` job. Runs both targets in parallel
# for $(FUZZ_TIME)s; the corpus lives in fuzz/corpus/ (gitignored).
fuzz:
	FUZZ_SECONDS=$(FUZZ_TIME) bash ci/vendor/tasks/fuzz.sh

sqlx-prepare:
	cargo sqlx prepare --workspace -- --all-targets

# Creusot proofs of the errlanes contracts (errlanes/VERIFICATION.md).
# `creusot-prove` searches for proofs and rewrites why3find.proofs/. Its short
# time budget makes the prover split large goals into small ones, which replay
# reliably on other machines. `creusot-replay` checks the committed proofs and
# is what the `errlanes-creusot` flake check runs.
CREUSOT_PROVE_ARGS := --why3find-arg=--fast --why3find-arg=50ms \
	--why3find-arg=--time --why3find-arg=200ms

creusot-prove:
	nix develop .#creusot -c cargo creusot $(CREUSOT_PROVE_ARGS)

creusot-replay:
	nix develop .#creusot -c cargo creusot --replay
