# 🦀 Rust E-Learning & CBT Platform

> 🇬🇧 [Read in English](README.md)

**Rust E-Learning** adalah platform **E-Learning** dan **Computer Based Test (CBT)** berbasis web untuk **Admin**, **Guru**, dan **Siswa**: kelas, mata pelajaran, materi belajar, tugas dengan penilaian dan diskusi, serta ujian CBT dengan monitor pengawasan langsung. Backend ditulis dengan Rust (Axum + SQLx di atas Tokio), frontend dengan React 19.

---

## ✨ Fitur

| Area | Fungsi |
|------|--------|
| **Admin** | Guru, siswa (dengan **impor Excel** dan kartu ujian siap cetak), kelas, mata pelajaran, pengumuman per sasaran, **impersonasi** satu klik |
| **Guru** | Materi belajar (dokumen, video, teks, tautan, audio) dengan unggahan dan pelacakan siapa yang sudah membaca; tugas dengan tenggat, pengumpulan file, penilaian, dan diskusi berjenjang |
| **Ujian CBT** | Durasi, KKM, jendela jadwal, acak soal/opsi, ujian ulang, tampilkan atau sembunyikan nilai; pilihan ganda, benar/salah, isian singkat (beberapa jawaban benar), esai; **impor soal dari Excel** |
| **Ruang ujian** | Timer di server (batas = mulai + durasi, tidak melewati akhir ujian), simpan otomatis, laporan pelanggaran (5 pelanggaran = dikumpulkan otomatis), dikumpulkan otomatis saat waktu habis (juga oleh job latar belakang) |
| **Monitor langsung** | Guru melihat siswa masuk, menjawab, melanggar, dan mengumpulkan secara real time (STOMP lewat SockJS/WebSocket) |
| **Penilaian** | Koreksi otomatis saat dikumpulkan, koreksi esai manual, rapor nilai per mapel untuk siswa |
| **Keamanan** | Access token JWT stateless, refresh token di cookie httpOnly dengan **rotasi di Redis**, **password sementara acak per akun** (ditampilkan sekali, tanpa password bawaan bersama) dan wajib diganti saat login pertama, BCrypt, cek peran per endpoint, otorisasi per file unduhan, rate limit (memori atau Redis), **log audit** yang tidak bisa diubah (login, ganti password, impersonasi beserta setiap perubahan selama impersonasi, perubahan akun) dengan halaman admin |

## 🏗️ Arsitektur

```
React 19 + Vite (nginx) ──/api, /ws──▶ Backend Rust E-Learning (Axum, Tokio)
                                         ├── PostgreSQL 16 (SQLx, migrasi jalan saat start)
                                         ├── Redis 7 (refresh token; opsional rate limit dan fan-out realtime)
                                         └── Unggahan: disk lokal atau S3 / MinIO / Cloud Storage
```

Struktur folder backend dijelaskan di [README.md](README.md#️-architecture).

## 🚀 Mulai cepat (Docker)

```bash
cp .env.example .env
echo "JWT_SECRET=$(openssl rand -base64 32)" >> .env
docker compose up -d --build
```

Buka http://localhost. Akun pertama `admin@elearning.com` / `password`; saat login pertama Anda diminta membuat password baru.

Data contoh (opsional; guru, siswa, kelas, dua ujian; semua password `password`):

```bash
docker exec -i rust-elearning-postgres psql -U postgres -d elearning < backend/seed/seed_demo_data.sql
```

## 💻 Pengembangan lokal

Butuh Rust (stable), Node.js 22, PostgreSQL 16, dan Redis 7 (misalnya `docker compose up -d postgres redis`).

```bash
# backend (http://localhost:8080)
cd backend
export DATABASE_URL=postgres://postgres:postgres@localhost:5433/elearning
export JWT_SECRET=$(openssl rand -base64 32)
export APP_REFRESH_COOKIE_SECURE=false
cargo run

# frontend (http://localhost:3000, meneruskan /api dan /ws ke :8080)
cd frontend
npm install
npm run dev
```

## ⚙️ Konfigurasi

Semua pengaturan diambil dari variabel environment; hanya `JWT_SECRET` yang wajib. Daftar lengkap ada di [README.md](README.md#️-configuration).

Yang paling penting:

- `JWT_SECRET` (wajib): base64 minimal 32 byte, buat dengan `openssl rand -base64 32`.
- `TZ`: zona waktu sekolah. Jadwal ujian disimpan sebagai jam lokal (`Asia/Jakarta` di Docker).
- `APP_CORS_ALLOWED_ORIGINS`: domain frontend (juga dipakai untuk `/ws`).
- `APP_DEMO_MODE=true` hanya untuk demo publik.

**Skala** ke beberapa instance backend: set `APP_RATE_LIMIT_STORE=redis`, `APP_REALTIME_MODE=redis`, dan `APP_STORAGE_TYPE=s3`. Satu instance dengan Docker Compose tidak butuh semua itu (tidak perlu Terraform).

## 🧪 Pengujian

```bash
cd backend
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test        # butuh PostgreSQL dan Redis
cargo deny check  # celah keamanan dependensi, lisensi dan sumber crate (deny.toml)

cd ../frontend
npm run build && npm run lint && npm audit --omit=dev
```

Clippy menolak `unwrap`, `expect` dan `panic!` di luar tes serta melarang `unsafe` (lihat `[lints]` di `Cargo.toml`). CI menjalankan semua perintah di atas, ditambah audit dependensi mingguan. Aturan untuk AI coding agent dan kontributor ada di [AGENTS.md](AGENTS.md).

Tes integrasi membuat database baru untuk setiap tes. Bawaan: `TEST_DATABASE_ADMIN_URL=postgres://postgres:postgres@localhost:5432/postgres`, `TEST_REDIS_URL=redis://localhost:6379`. Yang diuji: autentikasi dan rotasi token, peran, CRUD dan impor Excel, unggahan dan otorisasi unduhan, tugas, alur ujian lengkap (penilaian, nilai tersembunyi, ujian ulang, waktu habis, finalizer, outbox), monitor langsung lewat SockJS, dan fan-out Redis. Urutan acak soal tetap untuk setiap attempt dan dicek terhadap urutan acuan, jadi siswa yang memuat ulang ujian melihat urutan yang sama.

## 🩺 Health check

`GET /health` (database dan Redis), `GET /health/liveness`, dan `GET /health/readiness` menjawab `{"status":"UP"}`; healthcheck Docker memakai `/health`. Nginx frontend tidak meneruskan path ini, jadi tetap internal.

## 📄 Lisensi

[MIT](LICENSE)
