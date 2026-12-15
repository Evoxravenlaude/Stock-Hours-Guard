# Keeper image: release Rust binaries on a slim Debian base (glibc, system CA roots).
# The base keeps a shell so `railway ssh` still works; it does not change runtime memory.

FROM rust:1.100-slim-trixie AS build
WORKDIR /app

# Dependency layer: build against stub sources so code edits don't recompile alloy and friends.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
 && echo 'fn main() {}' > src/main.rs \
 && touch src/lib.rs \
 && cargo build --release --locked \
 && rm -rf src

COPY src ./src
# COPY keeps the sources' older mtimes; touch them so cargo rebuilds over the stubs.
RUN touch src/main.rs src/lib.rs \
 && cargo build --release --locked --bins

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/keeper /app/target/release/sentinel /app/target/release/register /usr/local/bin/
USER nobody
CMD ["keeper"]
