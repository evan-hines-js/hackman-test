.PHONY: check conformance
check:
	cargo fmt --all -- --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo test --locked --workspace
	node --test crates/hacksman/guest/agent.test.mjs
	go test examples/northline/main.go examples/northline/main_test.go
	python3 -B -m unittest discover -s crates/gha/harness
	python3 -B crates/gha/harness/conformance.py --list > /dev/null

conformance:
	python3 -B crates/gha/harness/conformance.py $(CASES)
