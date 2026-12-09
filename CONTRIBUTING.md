# Contributing

- Pure logic lives in `src/store.rs`, `src/text.rs`, `src/settings.rs` and
  `src/persist.rs` and is unit-tested on the host; `src/lib.rs` is the thin
  plugin glue. Keep it that way.
- Before opening a PR: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --target wasm32-unknown-unknown --lib -- -D warnings`, then
  `./build.sh && cargo test` (the `tests/wasm.rs` test loads the built module under
  wasmi with the host limits; `EDITHISTORY_EXPECT_WASM=1` makes it fail instead of skip).
- Conventional Commits (`feat:`, `fix:`, `docs:`, `test:`, `chore:`).
- The privacy stance is not negotiable: no recording of deletions, nothing
  persisted unless the user opted in, no new permissions without a reason in the README.
- Branch from `development` as `feat/*` or `fix/*` and open the PR against `development`.
  The version is bumped automatically (see the Git workflow section in `CLAUDE.md`), never by hand.
