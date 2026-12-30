# CI, CLI, dan API

Tiga jalan otomatis menuju hal yang sama: GitHub Actions, command line `veyra`, dan REST API.

## GitHub Actions

Workflow tidak menyimpan token. Identitas OIDC dari job GitHub ditukar dengan sesi 30 menit, yang diperpanjang sendiri selama job menunggu.

1. Terbitkan `integrations/setup-veyra` sebagai repository sendiri, misalnya `YOUR_ORG/setup-veyra`, dengan tag `v1`. Action ini mengunduh CLI dari server Veyra kalian.
2. Di halaman project, tab **CI access**, klik **Trust a workflow**. Isi repository, file workflow, branch, dan apa yang boleh dilakukan.
3. Salin workflow dari `integrations/workflows` ke `.github/workflows/`, lalu ganti semua nilai yang ditulis dengan huruf kapital.

| File | Kegunaan |
|---|---|
| `preview.yml` | Pull request dengan label `pentest`: build, deploy, komentar alamat, lalu hapus saat ditutup atau labelnya dilepas |
| `environment.yml` | Dijalankan dengan tangan dari tab Actions: create, deploy, redeploy, start, stop, delete |
| `branch-cleanup.yml` | Menghapus environment saat branch-nya dihapus |

Inti sebuah workflow:

```yaml
permissions:
  contents: read
  id-token: write        # tanpa ini GitHub tidak memberi identitas
steps:
  - uses: YOUR_ORG/setup-veyra@v1
  - run: |
      veyra auth login --github-oidc
      veyra environment deploy --pr "$PR" --branch "$BRANCH" --commit "$SHA" --image "web=$SHA" --wait
```

Yang perlu diketahui:

- Run dari push atau pull request hanya bisa menyentuh branch atau pull request-nya sendiri. Pull request dari fork dan `pull_request_target` ditolak.
- Kalau commit tidak bisa dibuktikan dari identitas job, yang selalu terjadi pada pull request, Veyra menanyakannya ke GitHub. Untuk repository privat ini memerlukan [GitHub App](configuration.md#github-app).
- Mengulang permintaan yang sama di dalam satu job dianggap satu operasi.
- Veyra tidak menulis komentar di pull request yang di-deploy workflow, karena workflow-nya sudah melakukannya.

`integrations/github-action` dan reusable workflow-nya adalah cara lama. Keduanya tetap berfungsi.

## CLI

Server menyediakan CLI untuk Linux di `/cli/veyra-linux-amd64` (atau `arm64`, sesuai arsitektur image server). Untuk sistem lain, bangun dengan `cargo build --release -p veyra`.

```sh
export VEYRA_API_URL=https://veyra.example.com VEYRA_PROJECT=shop
veyra auth login          # membuka halaman untuk menyetujui kode; berlaku 30 hari
veyra environment list
```

### Environment

```sh
veyra environment deploy --branch feature/pay --image web=v2 --wait
veyra environment deploy --name staging --redeploy --var LOG_LEVEL=debug --wait
veyra environment clone --name qa-checkout --blueprint toko --ttl 8h --deploy --wait
veyra environment status --pr 101
veyra environment wait --name staging --timeout 25m
veyra environment extend-ttl --name staging --ttl 24h
veyra environment stop --name staging          # datanya tetap
veyra environment start --name staging --wait
veyra environment cancel --name staging        # membatalkan deployment yang berjalan
veyra environment retry --name staging --wait  # melanjutkan dari yang gagal
veyra environment delete --pr 101 --yes
```

Pilih environment dengan salah satu: `--id`, `--name`, `--pr`, atau `--branch`. `deploy` memperbarui environment milik sumber itu, atau membuatnya dari blueprint bawaan project.

### Service, job, dan blueprint

```sh
veyra service list --name staging
veyra service logs web --name staging --follow
veyra service update-image web=v3 --name staging --wait
veyra job run migrate --name staging --wait
veyra blueprint list
veyra blueprint validate toko --file blueprint.yaml
veyra blueprint publish toko --file blueprint.yaml --note "tambah cache"
veyra cluster list
```

### Mengubah image dan variabel

| Opsi | Contoh | Keterangan |
|---|---|---|
| `--image` | `web=v2`, `web@sha256:…` | Bisa diulang |
| `--var` | `LOG_LEVEL=debug`, `web:LOG_LEVEL=debug` | Dengan awalan, hanya untuk service itu |
| `--alias` | `DB_HOST=services.db.host` | Menunjuk service lain |
| `--secret-from-env` | `API_TOKEN` | Nilainya dibaca dari variabel lingkungan dan disimpan sebagai secret |

Perubahan ini menetap untuk deployment berikutnya.

### Untuk skrip

Dengan `--output json`, stdout hanya berisi hasilnya; progres ditulis ke stderr.

| Kode keluar | Arti |
|---|---|
| 0 | Berhasil |
| 1 | Kesalahan tak terduga |
| 2 | Argumen salah |
| 3 | Belum masuk |
| 4 | Tidak diizinkan atau tidak ditemukan |
| 5 | Bentrok, atau digantikan deployment yang lebih baru |
| 6 | Deployment gagal |
| 7 | Waktu tunggu habis. Pekerjaannya tetap berjalan |
| 8 | Tidak ada tempat di cluster |
| 9 | Server tidak menjawab |

| Variabel | Pengganti |
|---|---|
| `VEYRA_API_URL` | `--api-url` |
| `VEYRA_PROJECT` | `--project` |
| `VEYRA_APPLICATION` | `--application`, bawaannya aplikasi dari blueprint default |
| `VEYRA_ORGANIZATION` | `--organization`, hanya kalau beberapa organisasi punya project itu |
| `VEYRA_OUTPUT` | `--output` |
| `VEYRA_TOKEN` | Token yang dipakai langsung, tanpa `auth login` |
| `VEYRA_AUDIENCE` | Audience OIDC, kalau `CI_OIDC_AUDIENCE` di server diubah |

Hasil login disimpan di `~/.config/veyra/config.json`, hanya bisa dibaca pemiliknya.

## CI selain GitHub

Di tab **CI access** pada project, klik **Create token**. Token hanya tampil sekali, berlaku paling lama 365 hari, dan hanya untuk satu project. Pakai lewat `VEYRA_TOKEN` pada CLI, atau sebagai Bearer token pada API.

## API

Alamat dasarnya `https://<veyra>/api/v1`. Daftar lengkap endpoint, isian, dan jawabannya ada di `/api/v1/openapi.json`, yang dibuat dari kode dan karena itu selalu cocok dengan server yang berjalan.

```sh
curl -sS https://veyra.example.com/api/v1/ci/environments/deploy \
  -H "Authorization: Bearer $VEYRA_TOKEN" -H 'Content-Type: application/json' \
  -H "Idempotency-Key: build-4711" \
  -d '{"project": "shop", "source": {"type": "manual", "name": "staging", "branch": "main"}, "images": {"web": {"tag": "v2"}}}'
```

`source.type` berisi `manual` (dengan `name`), `branch`, atau `pull_request` (dengan `pull_request_number`).

| Kelompok | Isi |
|---|---|
| `/ci/environments/…` | Untuk pipeline: `deploy`, `status`, `cleanup`, `extend`, `redeploy`, `stop`, `start`, `run-job`, `cancel` |
| `/environments`, `/deployments` | Environment, log, event, langkah deployment |
| `/projects`, `/applications`, `/blueprints` | Isi organisasi |
| `/clusters`, `/registries` | Cluster, agent, namespace, role ECR |
| `/organizations`, `/teams`, `/roles`, `/role-assignments`, `/audit-logs` | Orang, izin, dan catatan |
| `/auth`, `/me` | Masuk, sesi, 2FA, terminal |

**Autentikasi.** Bearer token dari terminal (`ephp_`), sesi workflow, atau token CI. Browser memakai cookie, dan perubahan hanya diterima dari `PUBLIC_URL`.

**Kesalahan** selalu berbentuk `{"error": {"code": "…", "message": "…"}}`:

| HTTP | `code` | Arti |
|---|---|---|
| 401 | `unauthorized` | Belum masuk, atau sesinya habis |
| 403 | `forbidden` | Izin kurang |
| 404 | `not_found` | Tidak ada, atau kamu tidak punya akses apa pun di sana |
| 409 | `conflict` | Bentrok dengan keadaan sekarang |
| 422 | `invalid` | Isian salah |
| 429 | `rate_limited` | Terlalu sering. Tunggu sesuai `Retry-After` |
| 500 | `internal` | Kesalahan server. Sertakan `X-Request-Id` saat melapor |

**Mengulang dengan aman.** Kirim `Idempotency-Key` pada POST untuk environment, blueprint, dan endpoint CI. Permintaan kedua dengan kunci yang sama mendapat jawaban yang pertama. Kunci diingat sehari.
