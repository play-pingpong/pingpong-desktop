# PingPong for Mac · task runner

# Every recipe uses the tools of mise.toml. mise installs what is missing.
set shell := ["mise", "exec", "--", "sh", "-cu"]
set positional-arguments

# List all recipes
default:
    @just --list

# ── While you work ───────────────────────────────────────────

# Start the app, with a project folder or the last one (just run ~/my-api)
run *folder:
    cargo run --locked -- "$@"

# Run all tests, or those with a name (just test saved_value)
test *name:
    cargo test --locked "$@"

# Format the code
fmt:
    cargo fmt

# Everything that has to be right before a pull request: format, common mistakes, tests
check:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked

# ── The Mac app ──────────────────────────────────────────────

# Build dist/PingPong.app
build:
    packaging/bundle.sh

# Build dist/PingPong.app and open it
open: build
    open dist/PingPong.app

# Make dist/PingPong.dmg and dist/update for other people: signed, and checked by Apple. It publishes nothing.
release: check
    packaging/release.sh

# Delete everything that was built, which frees several GB
clean:
    cargo clean
    rm -rf dist
