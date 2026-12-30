# Arsitektur dan pengembangan

## Gambaran

```mermaid
flowchart LR
  D[Dashboard dan CLI] --> A[eph-api]
  G[GitHub Actions dan webhook] --> A
  A --> P[(PostgreSQL<br>state dan antrean)]
  S[eph-scheduler] --> P
  P --> W[eph-worker]
  W -->|cluster langsung| K[Kubernetes API]
  W -->|perintah lewat database| A
  E[eph-agent di cluster] -->|WebSocket keluar| A
  E --> N[Namespace preview]
  W --> R[ECR, GitHub, Doppler, Slack]
```

Prinsipnya:

- **PostgreSQL adalah sumber kebenaran.** Perubahan keadaan dan pekerjaan yang mengikutinya disimpan dalam satu transaksi, sehingga tidak ada pekerjaan yang hilang atau berjalan tanpa dasar.
- **Satu pintu.** Dashboard, CLI, webhook, dan jadwal semuanya lewat `Engine::deploy` di `crates/environment`.
- **Setiap pekerjaan bisa diulang** dari titik mana pun setelah proses mati.
- **Reconciler** membandingkan cluster dengan database dan membereskan selisihnya.

## Perjalanan satu deployment

1. API memeriksa izin dan aturan, menyimpan environment dan deployment, lalu memasukkan job `deploy` ke antrean.
2. Worker mengambil job, meminjam satu namespace kosong, mencari digest setiap image di ECR, dan menghitung variabel.
3. Worker menyimpan perintah `apply`. API mengirimkannya ke agent lewat WebSocket yang dibuka agent.
4. Agent memeriksa perintah terhadap setelannya sendiri, mencatatnya di ledger, lalu menjalankan stage demi stage sambil melaporkan langkahnya.
5. Setelah verifikasi lulus, statusnya menjadi `ready`, dan status GitHub serta notifikasi dikirim oleh job terpisah supaya tidak menghambat.

## Isi repository

| Path | Isi |
|---|---|
| `apps/api` | REST API, dashboard, koneksi agent, webhook |
| `apps/worker`, `apps/scheduler` | Menjalankan antrean; pekerjaan berkala |
| `apps/agent` | Agent, dan `eph-agent provision` untuk membuat namespace |
| `apps/cli` | `veyra` |
| `crates/environment` | Engine, status, job, reconciler, notifikasi, penggantian kunci |
| `crates/core` | Spec blueprint, aturan, penamaan, enkripsi. Tidak bergantung pada database atau Kubernetes |
| `crates/rbac`, `crates/auth` | Izin; password, 2FA, SSO, identitas workflow |
| `crates/database`, `crates/job-queue` | Tipe tabel; antrean di PostgreSQL |
| `crates/kubernetes`, `crates/github`, `crates/registry` | Satu-satunya kode yang bicara dengan masing-masing |
| `crates/agent-protocol` | Pesan antara Veyra dan agent, sekarang versi 3 |
| `frontend` | Dashboard: React, TypeScript, Vite, Tailwind |
| `migrations` | Migrasi SQL, berjalan sendiri saat proses mulai |
| `integrations` | Action dan workflow GitHub |
| `deploy` | Chart Helm, contoh GitOps, Terraform role ECR, lingkungan lokal |
| `scripts` | Demo dan uji menyeluruh |

## Menjalankan tes

| Perintah | Yang diuji | Perkiraan waktu |
|---|---|---|
| `cargo test --workspace` | API dan engine terhadap PostgreSQL sungguhan. Isi `TEST_DATABASE_URL` dengan server tempat database boleh dibuat | 1 menit setelah dikompilasi |
| `cd frontend && npm test` | Pengubahan blueprint oleh form | detik |
| `node --test integrations/github-action/` | GitHub Action | detik |
| `node --test scripts/` | Pembaca daftar library | detik |
| `scripts/e2e.sh` | Semuanya, di PostgreSQL dan k3d sekali pakai | sekitar 20 menit |
| `scripts/e2e-floci.sh` | Jalur AWS, di EKS, ECR, dan IAM tiruan | sekitar 7 menit lebih |

Tes yang memerlukan cluster dilewati kecuali lewat skripnya. `scripts/e2e.sh` memakai kubeconfig sendiri dan tidak menyentuh context kamu. Pakai `ONLY=<nama tes>` untuk satu tes, dan `KEEP=1` supaya cluster-nya tidak dihapus.

EKS tiruan membuktikan IAM, pengambilan image, dan isolasi. Ia tidak membuktikan VPC, load balancer, DNS, atau sertifikat yang sebenarnya.

Sebelum commit:

```sh
cargo clippy --workspace --all-targets
(cd frontend && npm run build && npm test)
```

## Kebiasaan di kode ini

- **Tabel atau kolom baru:** tambah file baru di `migrations`; jangan mengubah yang sudah ada. Proses versi lama masih berjalan sebentar saat pembaruan.
- **Kolom terenkripsi baru:** daftarkan juga di `crates/environment/src/keys.rs`, supaya ikut saat `MASTER_KEY` diganti. Tes `the_master_key_is_replaced` gagal kalau lupa.
- **Izin baru:** tambah di `crates/rbac`, dan beri ke role yang sudah ada lewat migrasi.
- **Pesan agent baru:** agent versi lama masih harus dilayani. Naikkan versi protokol kalau maknanya berubah.
- **Agent melaporkan catatannya** (`Report.held`) di setiap heartbeat, dan `recall` di `apps/api/src/routes/agents.rs` mencocokkannya. Database harus selalu tahu lebih dulu dari agent: simpan perubahan sebelum mengirimnya, dan lepas namespace setelah agent selesai.
- **Kejadian environment** selalu lewat `transition` atau `event` di `status.rs`. Notifikasi menggantung di sana.
- Komentar `shortcut:` menandai jalan pintas yang disengaja, beserta kapan harus diganti.
