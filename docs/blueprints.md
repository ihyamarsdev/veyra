# Blueprint

Blueprint adalah resep satu environment: container, database, job seperti migration, urutannya, dan variabelnya. Satu blueprint bisa menghasilkan banyak environment yang terpisah.

![Blueprint](images/blueprint.png)

## Alurnya

1. **Buat** blueprint di Blueprints. Yang pertama di sebuah project menjadi **Default**, dipakai saat workflow tidak menyebut blueprint.
2. **Add service** untuk setiap container, database, atau job. Klik kartunya untuk mengubah. Setiap simpan masuk ke draft.
3. **Atur urutan** di tab Stages.
4. **Publish.** Setiap publish membuat versi baru yang tidak pernah berubah. Yang masih salah ditampilkan di atas gambar, dan form publish menampilkan semua yang berubah sejak versi terakhir.
5. **Create environment** dari versi itu.

Mengubah blueprint tidak menyentuh environment yang sudah ada. Di tab **Versions**, **Compare** membandingkan satu versi dengan versi lain atau dengan draft, setelan demi setelan. Urutan penulisan service dan variabel tidak dihitung sebagai perubahan. **Use as draft** mengembalikan versi lama ke draft. Tab **Definition** berisi hal yang sama dalam JSON, termasuk setelan yang tidak ada di form.

Blueprint hanya bisa dijalankan di cluster yang terhubung lewat [agent](clusters.md).

## Contoh lengkap

Toko dengan PostgreSQL, service tiruan, migration, dan aplikasi yang bisa dibuka:

```json
{
  "services": [
    {"type": "database", "name": "postgres", "engine": "postgresql", "version": "17", "storage": {"size": "1Gi"}},
    {"type": "container", "name": "mock-api", "image": {"repository": "mock-api", "tag": "v1"}, "port": 8080},
    {
      "type": "job", "name": "migrate", "image": {"from": "web"},
      "command": ["/app/migrate", "up"], "hooks": ["before_deploy"],
      "exclusive": "postgres", "timeout": "5m", "depends_on": ["postgres"],
      "variables": [{"key": "DATABASE_URL", "alias": "services.postgres.connection_url"}]
    },
    {
      "type": "container", "name": "web", "image": {"repository": "shop"}, "port": 8080, "exposure": "public",
      "health": {"readiness": {"type": "http", "path": "/healthz"}},
      "depends_on": ["postgres", "migrate", "mock-api"],
      "variables": [
        {"key": "DATABASE_URL", "alias": "services.postgres.connection_url"},
        {"key": "PAYMENT_URL", "value": "${{ services.mock-api.internal_url }}/v1"},
        {"key": "APP_URL", "alias": "environment.public_url"},
        {"key": "SESSION_KEY", "generated": 32},
        {"key": "SMTP_PASSWORD", "secret_ref": {"connection": "application", "name": "SMTP_PASSWORD"}}
      ]
    }
  ],
  "stages": [
    {"name": "Infrastructure", "services": ["postgres", "mock-api"]},
    {"name": "Initialization", "services": ["migrate"]},
    {"name": "Application", "services": ["web"]}
  ],
  "lifecycle": {"default_ttl": "24h"}
}
```

`web` tidak menyebut tag, jadi memakai commit yang sedang di-deploy. `migrate` memakai image yang sama dengan `web`.

## Service

Berlaku untuk semua: nama 1 sampai 30 huruf kecil, angka, dan tanda hubung, diawali huruf. Paling banyak 20 service, dan satu di antaranya boleh database.

### Container

| Kolom | Bawaan | Keterangan |
|---|---|---|
| `image` | wajib | Lihat [Image](#image) |
| `port` | wajib | Port tempat aplikasi mendengarkan |
| `exposure` | `internal` | `public` membuatnya bisa dibuka lewat alamat environment |
| `replicas` | `1` | 1 sampai 50, dan tidak melebihi batas di cluster (bawaan 2) |
| `command`, `args` | dari image | Daftar kata, bukan satu kalimat |
| `run_as_user` | dari image | Angka, tidak boleh 0. Wajib kalau image memakai nama user |
| `health` | koneksi TCP | `startup`, `readiness`, `liveness`, dan `verify` |
| `resources` | dari cluster | `requests` dan `limits` untuk `cpu` dan `memory`. Jumlahnya menentukan [namespace mana yang cukup](clusters.md#kuota-cpu-dan-memori) |
| `variables` | kosong | Lihat [Variabel](#variabel) |
| `depends_on` | kosong | Service yang harus siap lebih dulu |
| `required` | `true` | `false`: kegagalannya hanya peringatan |

Probe memakai `type` (`http`, `https`, atau `tcp`), `path`, `port`, `initial_delay`, `interval`, `timeout`, `failure_threshold`, dan `success_threshold`. `verify` memeriksa service publik sekali setelah rollout, dengan `path` dan `expected_status` berupa daftar status.

### Database

PostgreSQL 14, 15, 16, atau 17, dengan `storage.size` dan `storage.class` (opsional). Setiap environment mendapat database kosong dengan password acak. Versi dan ukurannya tidak bisa diubah pada environment yang sudah ada.

Datanya bertahan saat redeploy, restart, dan stop, lalu hilang bersama environment.

Image-nya diambil dari repository bernama `postgres` di registry kalian, dengan versi sebagai tag, misalnya `postgres:17`. Salin image resminya ke sana lebih dulu.

### Job

| Kolom | Bawaan | Keterangan |
|---|---|---|
| `hooks` | wajib | Kapan job berjalan, lihat di bawah |
| `timeout` | `10m` | 1 detik sampai 30 menit |
| `retries` | `0` | Paling banyak 10 |
| `on_failure` | `stop` | `continue`: deployment jalan terus walaupun job gagal |
| `exclusive` | kosong | Nama database yang diubah job ini. Dua job seperti itu tidak pernah berjalan bersamaan, dan tidak dipotong di tengah jalan |

| Hook | Kapan |
|---|---|
| `before_deploy` | Di dalam stage-nya, pada setiap deployment. Untuk migration |
| `after_deploy` | Setelah semua stage dan pemeriksaan lulus |
| `before_start` | Saat environment yang dimatikan dinyalakan lagi |
| `before_delete` | Sebelum environment dihapus, juga ketika waktunya habis |

**Migration harus aman dijalankan dua kali.** Setiap deployment menjalankan `before_deploy` lagi. Hanya **Retry** yang melewati job yang sudah sukses, selama image dan definisinya sama.

### Image

Pilih salah satu:

- `{"repository": "shop", "tag": "v2"}`. Tulis repository seperti namanya di registry cluster, tanpa alamat. Tanpa `tag`, dipakai commit yang sedang di-deploy.
- `{"repository": "shop", "digest": "sha256:…"}` untuk satu image yang pasti.
- `{"from": "web"}` untuk memakai image service lain.

Registry-nya ECR yang terhubung dengan cluster. Repository harus terdaftar di **Clusters → Registries** dan di daftar image agent.

## Stage

![Stages](images/blueprint-stages.png)

Stage berjalan satu per satu. Service di dalam satu stage mulai bersamaan, kecuali ada `depends_on`. Seret stage untuk mengubah urutannya, atau seret service ke stage lain; tombol panah melakukan hal yang sama. Service tidak bisa ditaruh sebelum yang ia butuhkan.

Stage **Verification** selalu ditambahkan di akhir. Ia memeriksa HTTP, routing, dan TLS.

Kalau satu langkah gagal, stage setelahnya dilewati. Pada redeploy, versi lama tetap berjalan.

## Variabel

Setiap variabel memakai tepat satu dari empat sumber:

| Sumber | Contoh | Dipakai untuk |
|---|---|---|
| `value` | `"debug"` atau `"${{ services.mock-api.internal_url }}/v1"` | Teks biasa, boleh berisi referensi |
| `alias` | `"services.postgres.connection_url"` | Satu referensi saja |
| `generated` | `32` | Secret acak 16 sampai 128 karakter, dibuat sekali per environment |
| `secret_ref` | `{"connection": "application", "name": "SMTP_PASSWORD"}` | Secret yang disimpan di Veyra atau Doppler |

### Referensi

| Tentang | Yang tersedia |
|---|---|
| Container | `host`, `port`, `internal_url`, dan `public_url` kalau publik |
| Database | `host`, `port`, `database`, `username`, `password`, `connection_url` |
| Environment | `environment.id`, `environment.name`, `environment.public_url`, `environment.expires_at` |
| Deployment | `deployment.commit_sha`, `deployment.branch`, `deployment.number` |
| Variabel lain di service yang sama | `variables.NAMA` |

Tulis `$${{` untuk teks `${{` apa adanya. `connection_url` tidak membawa opsi; untuk driver yang memaksa TLS, tulis `${{ services.postgres.connection_url }}?sslmode=disable`.

### Secret

- `"connection": "application"` mengambil variabel yang disimpan di Veyra, dari environment, application, project, atau organization. Yang pertama memiliki nama itu dipakai.
- Nama lain berarti koneksi Doppler, yang dipasang di tab **Secrets** pada project dengan service token read-only. Nilainya dibaca pada setiap deployment dan tidak disimpan di Veyra.

Secret yang berubah tidak dianggap perubahan oleh Retry. Pakai **Redeploy**.

## Alamat

Template di `domain` membentuk nama di depan domain preview milik cluster:

| Kunci | Bawaan |
|---|---|
| `pull_request` | `pr-{{pr_number}}-{{project_name}}` |
| `branch` | `{{branch_slug}}-{{project_name}}` |
| `named` | `{{environment_name}}-{{project_name}}` |

Bisa juga memakai `{{service_name}}` dan `{{blueprint_name}}`. Kalau ada lebih dari satu service publik, `{{service_name}}` wajib ada. Titik tidak boleh dipakai, karena sertifikat wildcard tidak mencakupnya.

## Memeriksa definisi

`veyra blueprint validate toko --file blueprint.yaml` atau `POST /api/v1/blueprints/{id}/validate` menampilkan kesalahan tanpa menyimpan apa pun. YAML dan JSON sama-sama diterima CLI. Bentuk pastinya ada di `crates/core/src/spec.rs` dan di OpenAPI.
