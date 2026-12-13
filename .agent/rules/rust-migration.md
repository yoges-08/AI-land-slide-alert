# LANDSAFE Rust Migration Rules

1. **Read the Migration Guide First**: Always read `RUST_MIGRATION_GUIDE.md` before doing anything and follow the migration phases strictly in order.
2. **Keep Existing Codebase Read-Only**: The existing Python/React codebase (`backend/`, `alembic/`, `frontend/`, `tests/`) is read-only during the Rust porting process unless explicitly requested otherwise.
3. **Incremental Development & Mandatory Quality Gates**:
   - Work on one file or small module at a time (~300 lines max before compiling).
   - Once the Rust toolchain is installed, run the full gate after every file and achieve 0 errors and 0 warnings before continuing:
     ```bash
     cargo fmt --all && cargo check --all-targets && cargo clippy --all-targets -- -D warnings && cargo test
     ```
4. **Error Handling Discipline**: Never use `unwrap()` or `expect()` outside of tests (`#[cfg(test)]` / `tests/`); propagate errors cleanly using `?` with `AppError`.
5. **No Shortcuts or Silenced Errors**: Never silence errors or warnings with `#[allow(...)]`, `todo!()`, `unimplemented!()`, or fake stubs.
6. **Dependency Management**: Always add dependencies with `cargo add <crate>` rather than hardcoding guessed crate versions or APIs.
7. **API & Data Integrity**:
   - Keep all API JSON field names strictly compatible with `landsafe-rs/tests/fixtures/`.
   - Never fabricate missing source data, fixture outputs, or model predictions.
   - Report all files changed, commands run, and gate outputs honestly.
