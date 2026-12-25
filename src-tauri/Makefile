.PHONY: dev
dev:
	portless sa-api cargo watch -x 'run --bin sa -- server start-server'

.PHONY: schema
schema:
	cargo run -q --bin sa -- --output text schema get-graphql-schema > ../frontend/schema.graphql

.PHONY: dev-tauri
dev-tauri:
	cargo tauri dev

.PHONY: build
build:
	cargo tauri build

.PHONY: check
check:
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

.PHONY: fmt
fmt:
	cargo fmt

.PHONY: clean
clean:
	cargo clean
	rm -rf dist
