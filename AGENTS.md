# Working on Rust E-Learning (guide for AI coding agents and contributors)

Rust (Axum 0.8, SQLx 0.9, Tokio) backend in `backend/`, React 19 + Vite frontend in `frontend/`.
Read this before changing code. The rules come from how this codebase already works; a few are
adapted from the ohmyrust checklist.

## Before you say "done"

Run all of these and report the real result of each. If one could not run (no database, no
network, tool missing), say it was **skipped** and why. Never report a skipped check as passed.

```bash
cd backend
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked          # needs PostgreSQL 16 and Redis 7, see backend/tests/common/mod.rs
cargo deny check             # vulnerabilities, licenses, sources (deny.toml)

cd ../frontend
npm run build                # tsc + vite; missing translations are type errors
npm run lint
npm audit --omit=dev
```

## Rust rules

- **No panics in production code.** `unwrap`, `expect`, `panic!`, `todo!` are denied by clippy
  outside tests. Return `AppError` instead. A real exception needs
  `#[expect(clippy::..., reason = "...")]` (see the email regex in `common/validation.rs`).
- **No `unsafe`.** `unsafe_code` is forbidden for the crate.
- **Every `#[allow]` / `#[expect]` has a `reason`.**
- **Async:** never hold a `std::sync::Mutex` guard across `.await`; run blocking work (bcrypt,
  file system) in `tokio::task::spawn_blocking` or at startup.
- **Don't drop errors silently.** `let _ =` is only for sends that may fail by design (a closing
  WebSocket, a broadcast with no listeners, Ctrl-C), with a comment.

## Data and SQL

- Values always go through `.bind()`. SQL built with `format!` must be wrapped in
  `sqlx::AssertSqlSafe(...)` and may only interpolate our own constants.
- Multi-table writes use one transaction (`state.db.begin()`); per-row work inside it uses a
  savepoint (`sqlx::Connection::begin(&mut *tx)`).
- Anything that changes an exam attempt locks it first (`lock_attempt`, `SELECT … FOR UPDATE OF a`).
- Live (WebSocket) events are collected and sent **after** `tx.commit()`. Events that leave the
  system (e-mail) go through the transactional outbox in the same transaction.
- Schema changes are new files in `backend/migrations/` (`0008_…`). Never edit an applied migration.
- Timestamps use `common::time::now()` (local school time), not the database `NOW()`.

## Security rules

- Every handler checks authorization on the server: `principal.require(&[Role::…])` and, for
  owned data, the owner (teacher of the exam, student of the attempt). Unknown or foreign objects
  answer 404, not 403.
- Never send answer keys, explanations or unreleased scores to students.
- Accounts are created with a **random temporary password** returned once
  (`common/passwords.rs`); there is no shared default password. Users must change it at first sign-in.
- Security-relevant actions write an audit entry with `modules::audit::record(...)`: sign-ins,
  password changes, impersonation, account create/update/delete/import. Add one when you add a
  similar action. The audit table is append-only.
- Refresh tokens stay in the httpOnly cookie (`#[serde(skip)]`), never in JSON.
- Uploads: UUID names, extension allowlist, `validate_key` before any storage access.

## Tests

- Unit tests next to the code (`#[cfg(test)]`); integration tests in `backend/tests/` call the
  real router with a fresh database per test (`TestApp::spawn()`).
- A bug fix comes with a test that fails without the fix.

## Don't

- Don't add a second `RUSTC_WRAPPER` or build cache tool next to an existing one.
- Don't add dependencies from git or outside crates.io (`cargo deny` rejects them).
- Don't rewrite large parts of the app in one step; change one module at a time with its tests.
