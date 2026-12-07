.DEFAULT_GOAL := check
.PHONY: check check-ui
UI := crates/hackman
ASSETS := $(UI)/node_modules/.studio/layout.js

$(ASSETS): $(UI)/package.json $(UI)/package-lock.json
	npm ci --prefix $(UI)

.PHONY: check guard stock-runner conformance
check: $(ASSETS)
	cargo fmt --all -- --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo test --locked --workspace
	$(MAKE) guard
	bash -n harness/stock-runner.sh
	bash -n harness/playlet_image.sh
	bash -n harness/playlet_guest.sh
	node --check crates/worker/guest/job.mjs
	$(MAKE) expression-conformance
	node --test crates/worker/guest/agent.test.mjs crates/worker/guest/job.test.mjs
	cargo test --locked -p brokkr-worker job::guest_tests -- --ignored
	go test deploy/lab/construction/main.go deploy/lab/construction/main_test.go
	node --check crates/server/assets/policies.js
	node --check crates/server/assets/search.js
	node --check crates/server/assets/agents.js
	python3 -B harness/conformance.py --list > /dev/null
	python3 -B -m unittest discover -s harness
	node --check crates/server/assets/brokkr.js
	node --check crates/server/assets/operator.js
	node --check crates/server/assets/view.js
	node --check crates/server/examples/preview.js
	python3 -B harness/lab_run.py --render > /dev/null
	$(MAKE) check-ui

guard:
	@rg -n 'tokio::|sqlx::|reqwest::|std::(fs|net|time|env)::' crates/engine/src; test $$? -eq 1

stock-runner:
	./harness/stock-runner.sh

conformance:
	python3 -B harness/conformance.py $(CASES)

.PHONY: local-up local-test local-down
local-up:
	python3 -B harness/local.py up

local-test:
	python3 -B harness/local.py test $(CASES)

local-down:
	python3 -B harness/local.py down

.PHONY: local-s3
local-s3:
	python3 -B harness/local.py s3

.PHONY: local-view lab-run preview
local-view:
	python3 -B harness/local.py view

lab-run:
	python3 -B harness/lab_run.py

preview:
	cargo run --locked -p brokkr --example preview

.PHONY: expression-conformance reference-conformance
expression-conformance:
	npm --prefix crates/worker/guest ci --ignore-scripts --no-audit --no-fund
	node --test --test-reporter=dot crates/worker/guest/reference.test.mjs

reference-conformance: expression-conformance
	GHA_STRICT_REFERENCE=1 cargo test --locked --no-fail-fast -p brokkr-engine --test github_reference --test workflows -- --nocapture

check-ui: $(ASSETS)
	cargo build --locked -p hackman
	HACKMAN_BIN="$$(cargo metadata --no-deps --format-version 1 | python3 -c 'import sys,json; print(json.load(sys.stdin)["target_directory"])')/debug/hackman" npm test --prefix $(UI)
