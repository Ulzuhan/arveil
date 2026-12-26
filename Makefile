.PHONY: build test bench lint fmt docs-serve docs-build hygiene hygiene-staged clean

build:
	cd relay && go build -o bin/arveil-relay ./cmd/arveil-relay
	cd core && cargo build --workspace

test:
	cd relay && go test ./...
	cd core && cargo test --workspace

# Several clients, a real relay and a network that is cut (scripts/bench).
bench:
	cd relay && go build -o bin/arveil-relay ./cmd/arveil-relay
	cd core && cargo build --locked -p arveil-cli
	cd core && cargo build --locked -p arveil-cli --features tamper --target-dir target/tamper
	python3 -m unittest discover -s scripts/bench -v

lint:
	cd relay && go vet ./...
	cd core && cargo fmt --all -- --check
	cd core && cargo clippy --workspace --all-targets -- -D warnings
	cd core && cargo clippy -p arveil-cli --features tamper --all-targets -- -D warnings

fmt:
	cd relay && gofmt -w .
	cd core && cargo fmt --all

docs-serve:
	uvx --with "mkdocs-material~=9.7" mkdocs serve

docs-build:
	uvx --with "mkdocs-material~=9.7" mkdocs build --strict

hygiene:
	gitleaks git --redact --no-banner --log-opts=HEAD .

hygiene-staged:
	gitleaks git --redact --no-banner --pre-commit --staged .

clean:
	rm -rf relay/bin core/target site
