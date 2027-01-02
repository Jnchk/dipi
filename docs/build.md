# Build

## Requirements and commands

Requirements: stable Rust (edition 2024; tested with Rust 1.100) and Cargo.
TLS uses `rustls + ring` (no OpenSSL dependency).

```sh
cargo build --release
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

The release binary is `target/release/dipi`.

For a fully static Linux release binary (`static-pie`, no system OpenSSL/libc
dependency), install the musl target and compiler and build:

```sh
rustup target add x86_64-unknown-linux-musl
sudo apt-get install -y musl-tools
cargo build --release --target x86_64-unknown-linux-musl
# static binary: target/x86_64-unknown-linux-musl/release/dipi
```

On Windows, build natively with `cargo build --release` (binary
`target/release/dipi.exe`); the Windows GNU target can also be cross-compiled on
Linux with `cargo build --release --target x86_64-pc-windows-gnu` (mingw-w64
linker required). macOS uses the normal native `cargo build --release`.

In this restricted environment the lockfile resolves against crates already cached
locally; `--offline` is optional once `Cargo.lock` is present.
