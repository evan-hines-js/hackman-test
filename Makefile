.DEFAULT_GOAL := check
.PHONY: check check-ui
UI := crates/hackman
ASSETS := $(UI)/node_modules/.studio/layout.js

$(ASSETS): $(UI)/package.json $(UI)/package-lock.json
	npm ci --prefix $(UI)

check: $(ASSETS)
	go test crates/playlet/tools/image-rootfs.go crates/playlet/tools/image-rootfs_test.go
	cargo fmt --all -- --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo test --locked --workspace
	$(MAKE) check-ui

check-ui: $(ASSETS)
	cargo build --locked -p hackman
	HACKMAN_BIN="$$(cargo metadata --no-deps --format-version 1 | python3 -c 'import sys,json; print(json.load(sys.stdin)["target_directory"])')/debug/hackman" npm test --prefix $(UI)
