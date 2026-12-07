# 🦀 Rust E-Learning & CBT Platform

[![Rust](https://img.shields.io/badge/Rust-2024_edition-000000?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Axum](https://img.shields.io/badge/Axum-0.8-6E56CF?style=flat-square)](https://github.com/tokio-rs/axum)
[![SQLx](https://img.shields.io/badge/SQLx-0.9-336791?style=flat-square)](https://github.com/launchbadge/sqlx)
[![React 19](https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react&logoColor=black)](https://react.dev)
[![PostgreSQL](https://img.shields.io/badge/PostgreSQL-16-4169E1?style=flat-square&logo=postgresql&logoColor=white)](https://www.postgresql.org)
[![Redis](https://img.shields.io/badge/Redis-7-DC382D?style=flat-square&logo=redis&logoColor=white)](https://redis.io)
[![License](https://img.shields.io/badge/License-MIT-green?style=flat-square)](LICENSE)

> 🇮🇩 [Baca dalam Bahasa Indonesia](README.id.md)

**Rust E-Learning** is a web-based **E-Learning** and **Computer Based Test (CBT)** platform for **Admin**, **Teacher** and **Student**: classes, subjects, learning materials, assignments with grading and discussions, and CBT exams with a live proctoring monitor. The backend is written in Rust (Axum + SQLx on Tokio), the frontend in React 19.

---

## ✨ Features

| Area | What it does |
|------|--------------|
| **Admin** | Teachers, students (with **Excel import** and printable exam cards), classrooms, subjects, announcements per audience, one-click **impersonation** |
| **Teacher** | Learning materials (document, video, text, link, audio) with uploads and view tracking; assignments with deadlines, file submissions, grading and threaded discussions |
| **CBT exams** | Duration, passing score, schedule window, shuffled questions/options, retries, show or hide the score; multiple choice, true/false, short answer (several accepted answers), essay; **Excel question import** |
| **Exam runner** | Server-side timer (deadline = start + duration, capped by the exam end), autosave, anti-cheat violation reports (5 violations submit the attempt), automatic submission when time runs out (also by a background job) |
| **Live monitor** | Teachers watch students join, answer, cheat and submit in real time (STOMP over SockJS/WebSocket) |
| **Grading** | Automatic grading on submit, manual essay grading, grade report per subject for students |
| **Security** | Stateless JWT access tokens, refresh tokens in an httpOnly cookie with **rotation in Redis**, **random temporary password per account** (shown once, no shared default) with a forced change at first sign-in, BCrypt, role checks per endpoint, per-file download authorization, rate limits (memory or Redis), an append-only **audit log** (sign-ins, password changes, impersonation and every write made while impersonating, account changes) with an admin page |

## 📸 Screenshots

### 🔐 Login Page

![Login Page](screenshots/login.png)

### 👨‍💼 Admin Panel

| Dashboard | Teachers Management |
|:---:|:---:|
| <img src="screenshots/admin-dashboard.png" alt="Dashboard"> | <img src="screenshots/admin-teachers.png" alt="Teachers Management"> |
| **Students Management** | **Classrooms Management** |
| <img src="screenshots/admin-students.png" alt="Students Management"> | <img src="screenshots/admin-classrooms.png" alt="Classrooms Management"> |
| **Subjects Management** | **Announcements** |
| <img src="screenshots/admin-subjects.png" alt="Subjects Management"> | <img src="screenshots/admin-announcements.png" alt="Announcements"> |

### 👨‍🏫 Teacher Panel

| Dashboard | Learning Materials |
|:---:|:---:|
| <img src="screenshots/teacher-dashboard.png" alt="Dashboard"> | <img src="screenshots/teacher-materials.png" alt="Learning Materials"> |
| **Assignments** | **CBT Exams** |
| <img src="screenshots/teacher-assignments.png" alt="Assignments"> | <img src="screenshots/teacher-exams.png" alt="CBT Exams"> |
| **Question Bank** | **Live Exam Monitor** |
| <img src="screenshots/teacher-questions.png" alt="Question Bank"> | <img src="screenshots/teacher-exam-monitor.png" alt="Live Exam Monitor"> |

### 👨‍🎓 Student Panel (Mobile-First Design)

| Dashboard | Learning Materials | Assignments |
|:---:|:---:|:---:|
| <img src="screenshots/student-dashboard.png" alt="Dashboard"> | <img src="screenshots/student-materials.png" alt="Learning Materials"> | <img src="screenshots/student-assignments.png" alt="Assignments"> |
| **CBT Exams** | **Grades** |   |
| <img src="screenshots/student-exams.png" alt="CBT Exams"> | <img src="screenshots/student-grades.png" alt="Grades"> |   |

### 🛡️ Exam Runner & Security

| Exam Runner (server-side timer) | Temporary Passwords (shown once) | Audit Log |
|:---:|:---:|:---:|
| <img src="screenshots/student-exam-runner.png" alt="Exam Runner (server-side timer)"> | <img src="screenshots/admin-temporary-password.png" alt="Temporary Passwords (shown once)"> | <img src="screenshots/admin-audit-log.png" alt="Audit Log"> |

## 🏗️ Architecture

![Rust E-Learning architecture](docs/images/architecture.png)

The React app talks to a single Axum binary through nginx (`/api`, `/ws`). PostgreSQL is the system of record, Redis holds refresh tokens and (optionally) rate limits and realtime fan-out, and uploads go to local disk or S3-compatible storage.

```
backend/
├── migrations/            # SQLx migrations, applied automatically on start
├── seed/                  # optional demo data
├── src/
│   ├── main.rs, lib.rs    # startup, router, CORS, limits
│   ├── config.rs          # environment variables
│   ├── security/          # JWT, auth middleware, refresh-token store, cookies, rate limiting, client IP
│   ├── modules/           # auth, users, academic, announcements, materials, assignments, files, exams, grades, audit
│   │   └── exams/         # CRUD + question bank, runner, grader, seeded shuffle, outbox events
│   ├── realtime/          # STOMP broker, SockJS + WebSocket endpoints, Redis fan-out
│   ├── storage.rs         # local disk / S3 (object_store)
│   └── jobs.rs            # expired-attempt finalizer, outbox relay (log or Google Pub/Sub)
└── tests/                 # integration tests against real PostgreSQL + Redis
frontend/                  # React 19 + Vite + Tailwind CSS app
```

## 🚀 Quick start (Docker)

```bash
cp .env.example .env
echo "JWT_SECRET=$(openssl rand -base64 32)" >> .env
docker compose up -d --build
```

Open http://localhost. The first account is `admin@elearning.com` / `password`; you are asked to choose a new password at the first login.

Optional demo data (teachers, students, classes, two exams; every password is `password`):

```bash
docker exec -i rust-elearning-postgres psql -U postgres -d elearning < backend/seed/seed_demo_data.sql
```

## 💻 Local development

Requirements: Rust (stable), Node.js 22, PostgreSQL 16 and Redis 7 (e.g. `docker compose up -d postgres redis`).

```bash
# backend (http://localhost:8080)
cd backend
export DATABASE_URL=postgres://postgres:postgres@localhost:5433/elearning
export JWT_SECRET=$(openssl rand -base64 32)
export APP_REFRESH_COOKIE_SECURE=false
cargo run

# frontend (http://localhost:3000, proxies /api and /ws to :8080)
cd frontend
npm install
npm run dev
```

## ⚙️ Configuration

Every setting comes from an environment variable; only `JWT_SECRET` is required.

| Variable | Default | Meaning |
|----------|---------|---------|
| `DATABASE_URL` | `postgres://postgres:postgres@localhost:5432/elearning` | PostgreSQL connection |
| `REDIS_URL` | `redis://localhost:6379` | Redis connection |
| `JWT_SECRET` | – (required) | Base64, at least 32 bytes (`openssl rand -base64 32`) |
| `SERVER_PORT` | `8080` | HTTP port |
| `TZ` | system | School time zone; exam schedules are local wall-clock times (`Asia/Jakarta` in Docker) |
| `APP_CORS_ALLOWED_ORIGINS` | `http://localhost:3000,http://localhost:5173` | Allowed origins (also for `/ws`), `*` patterns allowed |
| `APP_DEMO_MODE` | `false` | Public demo: no forced password change, password change disabled |
| `APP_REGISTRATION_ENABLED` | `false` | Public self-registration |
| `APP_REFRESH_COOKIE_SECURE` / `APP_REFRESH_COOKIE_SAME_SITE` | `true` / `Strict` | Refresh-token cookie flags (`false` for plain-HTTP local runs) |
| `APP_JWT_ACCESS_TOKEN_EXPIRATION_MS` / `APP_JWT_REFRESH_TOKEN_EXPIRATION_MS` | `900000` / `604800000` | Token lifetimes |
| `APP_STORAGE_TYPE` | `local` | `local` (`STORAGE_UPLOAD_DIR`) or `s3` (`APP_STORAGE_S3_*`) |
| `APP_RATE_LIMIT_STORE` | `memory` | `memory` (one instance) or `redis` (shared) |
| `APP_RATE_LIMIT_*` | 100 / 5 / 200 / 120 / 120 / 300 | Login per IP, login per e-mail, auth per IP, exam writes per user, API per user, anonymous per IP (per minute) |
| `APP_REALTIME_MODE` | `local` | `redis` relays monitor events between instances |
| `APP_EXAM_FINALIZER_ENABLED` / `_INTERVAL_MS` | `true` / `60000` | Background submission of expired attempts |
| `APP_NOTIFY_EXAM_RESULTS` | `false` | Write "exam result ready" events to the outbox |
| `APP_OUTBOX_PUBLISHER` / `APP_OUTBOX_PUBSUB_TOPIC` | `log` / – | `log` or `pubsub` (Google Pub/Sub via the metadata server) |
| `LOG_LEVEL_APP` (or `RUST_LOG`) | `info` | Log level |

**Scaling** to several backend instances: set `APP_RATE_LIMIT_STORE=redis`, `APP_REALTIME_MODE=redis` and `APP_STORAGE_TYPE=s3`. A single instance with Docker Compose needs none of these (Terraform is not required).

## 🧪 Tests

```bash
cd backend
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test        # needs PostgreSQL and Redis
cargo deny check  # known vulnerabilities, licenses and sources (deny.toml)

cd ../frontend
npm run build && npm run lint && npm audit --omit=dev
```

Clippy denies `unwrap`, `expect` and `panic!` outside tests and forbids `unsafe` (see `[lints]` in `Cargo.toml`). CI runs all of the above, plus a weekly dependency audit. Rules for AI coding agents and contributors are in [AGENTS.md](AGENTS.md).

Integration tests create a fresh database per test. Defaults: `TEST_DATABASE_ADMIN_URL=postgres://postgres:postgres@localhost:5432/postgres`, `TEST_REDIS_URL=redis://localhost:6379`. They cover authentication and token rotation, roles, CRUD and Excel imports, uploads and download authorization, assignments, the full exam flow (grading, hidden results, retries, expiry, finalizer, outbox), the live monitor over SockJS, and Redis fan-out. Question shuffling is deterministic per attempt and checked against fixed reference orders, so a student who reloads the exam sees the same order.

## 🩺 Health checks

`GET /health` (database and Redis), `GET /health/liveness` and `GET /health/readiness` answer `{"status":"UP"}`; the Docker healthcheck uses `/health`. The frontend's nginx does not proxy these paths, so they stay internal.

## 📄 License

[MIT](LICENSE)
