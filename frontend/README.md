# Rust E-Learning — Frontend

React 19 + TypeScript + Vite + Tailwind CSS v4 web app for administrators, teachers and students.
It talks to the Rust (Axum) backend in [`../backend`](../backend) over REST (`/api/v1`) and
STOMP over SockJS (`/ws`). See the [root README](../README.md) for the full project.

## Features

- **Admin:** teachers, students (Excel import, exam cards, temporary passwords shown once),
  classrooms, subjects, announcements, impersonation and the audit log
- **Teacher:** learning materials, assignments with grading and discussions, CBT exams with a
  question editor, Excel question import and a live exam monitor
- **Student:** materials, assignments, the exam runner (server-driven timer, autosave,
  violation reports) and grades
- Indonesian and English UI

## Development

```bash
npm install
npm run dev      # http://localhost:3000, proxies /api and /ws to http://localhost:8080
```

Start the backend first (see the root README), for example with `docker compose up -d`.

## Scripts

| Command | What it does |
|---|---|
| `npm run dev` | Vite dev server with the API proxy |
| `npm run build` | Type-check (`tsc -b`) and production build to `dist/` |
| `npm run lint` | Oxlint |
| `npm run preview` | Serve the production build locally |

## Configuration

Optional analytics are configured at build time; see [`.env.example`](.env.example).
In Docker, [`nginx.conf`](nginx.conf) serves the build, proxies `/api` and `/ws` to the backend,
and sets security headers (CSP, `nosniff`, HSTS when the request arrived over HTTPS).
