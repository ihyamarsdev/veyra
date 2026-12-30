# Instalasi dan pengaturan

## Yang diperlukan

- Kubernetes untuk menjalankan Veyra sendiri, dengan ingress controller dan sertifikat TLS
- PostgreSQL 15 atau lebih baru
- Registry untuk image Veyra

## Memasang

1. Buat database PostgreSQL.
2. Bangun dan kirim image:
   ```sh
   docker build -t REGISTRY/ephemeral-platform:0.1.0 .
   docker push REGISTRY/ephemeral-platform:0.1.0
   ```
3. Buat Secret berisi setelan rahasia. Simpan `MASTER_KEY` juga di luar cluster:
   ```sh
   kubectl create secret generic ephemeral-platform \
     --from-literal=DATABASE_URL='postgres://USER:PASSWORD@HOST:5432/DATABASE' \
     --from-literal=MASTER_KEY="$(openssl rand -base64 32)"
   ```
4. Pasang chart:
   ```sh
   helm install platform deploy/helm/ephemeral-platform \
     --set image.repository=REGISTRY/ephemeral-platform --set image.tag=0.1.0 \
     --set ingress.host=veyra.example.com
   ```
5. Ambil link untuk akun pertama dari log, lalu buka:
   ```sh
   kubectl logs deploy/platform-api | grep 'create the first account'
   ```
   Link itu membawa kode setup, sehingga orang lain yang lebih dulu membuka alamatnya tidak bisa mengambil alih. `eph-api setup-code` di dalam container API mencetak kodenya lagi.
6. Buat organisasi. Kamu menjadi Owner-nya.

Semua proses menjalankan migrasi database sendiri saat mulai.

## Setelan

Setelan rahasia masuk ke Secret, sisanya ke `config` pada values chart. `PUBLIC_URL` dan `TRUST_PROXY` sudah diatur chart.

### Wajib

| Variabel | Dipakai | Keterangan |
|---|---|---|
| `DATABASE_URL` | semua | Rahasia |
| `MASTER_KEY` | semua | Rahasia. Mengenkripsi semua secret yang disimpan. **Kalau hilang, semua secret itu ikut hilang.** Cara menggantinya ada di [Operasional](operations.md#mengganti-master_key) |
| `PUBLIC_URL` | api, worker | Alamat yang dibuka orang. Perubahan dari alamat lain ditolak, dan link di notifikasi memakainya |

### Masuk

| Variabel | Dipakai | Keterangan |
|---|---|---|
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | api | Single sign-on. Isi semua atau tidak sama sekali |
| `PASSWORD_LOGIN` | api | Bawaan `true` tanpa SSO, `false` dengan SSO |
| `CLUSTER_ADMIN_MFA` | api | `true`: mengelola cluster memerlukan sesi dengan faktor kedua |
| `CI_OIDC_AUDIENCE` | api | Bawaan `PUBLIC_URL` |

### GitHub

| Variabel | Dipakai | Keterangan |
|---|---|---|
| `GITHUB_APP_ID`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET` | semua | Isi semua atau tidak sama sekali |
| `GITHUB_WEBHOOK_SECRET` | api | Tanpa ini webhook dijawab 404 |
| `GITHUB_URL`, `GITHUB_API_URL`, `GITHUB_OIDC_ISSUER` | semua | Untuk GitHub Enterprise Server |

### Lainnya

| Variabel | Dipakai | Keterangan |
|---|---|---|
| `MASTER_KEY_PREVIOUS` | semua | Rahasia. Hanya selama mengganti `MASTER_KEY` |
| `TRUST_PROXY` | api | `true` di belakang tepat satu proxy yang mengisi `X-Forwarded-For`. Tanpa ini, alamat IP yang tercatat adalah milik proxy |
| `REQUESTS_PER_MINUTE` | api | Per alamat dan per replika, bawaan 600 |
| `PRIVATE_WEBHOOKS` | api, worker | `true`: notifikasi boleh ke alamat internal dan HTTP biasa. Siapa pun yang bisa mengatur organisasi lalu dapat menjangkau layanan di jaringan kalian |
| `DOPPLER_API_URL` | semua | Bawaan `https://api.doppler.com`. Ubah hanya untuk lewat proxy |
| `WORKER_CONCURRENCY` | worker | Bawaan 8 |
| `LISTEN_ADDR` | api | Bawaan `0.0.0.0:8080` |
| `METRICS_ADDR` | api | Bawaan `0.0.0.0:9090`. Tertutup oleh chart, lihat [memberi akses ke Prometheus](operations.md#memberi-akses-ke-prometheus) |
| `STATIC_DIR` | api | Folder dashboard. Sudah diatur di image |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | semua | Menyalakan trace lewat OTLP/HTTP |
| `RUST_LOG` | semua | Bawaan `info` |

## Identitas AWS untuk worker

Diperlukan kalau ada cluster EKS, supaya worker bisa memakai [role ECR](clusters.md#langkahnya). Tidak ada access key yang disimpan. Chart membuat ServiceAccount `<rilis>-worker`, misalnya `platform-worker`.

1. Buat role IAM untuk worker. Izinnya cukup `sts:AssumeRole` pada role ECR yang didaftarkan di Veyra.
2. Hubungkan role itu dengan ServiceAccount worker:
   - **IRSA:** beri anotasi di values chart, dan izinkan ServiceAccount itu di trust policy role-nya:
     ```yaml
     worker:
       serviceAccountAnnotations:
         eks.amazonaws.com/role-arn: arn:aws:iam::ACCOUNT:role/veyra-worker
     ```
   - **EKS Pod Identity:** buat association untuk ServiceAccount itu. Anotasi tidak diperlukan.
3. Klik **Test** di **Clusters → Registries**. Hasilnya menyebut identitas yang dipakai worker; isi itu sebagai `trusted_principal_arn` pada Terraform role ECR.

Kalau Veyra berjalan di luar AWS, berikan kredensial lewat variabel `AWS_*` di Secret.

## Akun dan izin

### Menambah orang

Di **Access → Add person**, isi emailnya. Veyra menampilkan link undangan yang berlaku sekali, selama tiga hari. Veyra tidak mengirim email, jadi kirim sendiri link itu secara pribadi. Orang baru tidak melihat apa pun sampai kamu memberi role lewat **Give access**.

Role bisa diberikan untuk seluruh organisasi, satu project, satu aplikasi, atau satu environment, dan berlaku juga untuk semua di bawahnya. Memberi role ke **team** berlaku untuk semua anggotanya.

### Role bawaan

| Kemampuan | Owner | Admin | Platform Engineer | Developer | QA Engineer | Viewer |
|---|:-:|:-:|:-:|:-:|:-:|:-:|
| Melihat project, blueprint, environment | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Membaca log | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Membuat, men-deploy, menghapus environment | ✓ | ✓ | ✓ | ✓ | | |
| Mengubah aplikasi dan blueprint | ✓ | ✓ | ✓ | ✓ | | |
| Menghapus blueprint, membuat project | ✓ | ✓ | ✓ | | | |
| Mengelola cluster dan namespace | ✓ | ✓ | ✓ | | | |
| Melihat Activity | ✓ | ✓ | ✓ | | | |
| Mengatur orang, role, dan setelan organisasi | ✓ | ✓ | | | | |
| Menghapus organisasi | ✓ | | | | | |

Di **Access → Roles** kamu bisa mengubah role ini atau membuat yang baru. Tidak ada yang bisa memberi izin yang tidak ia miliki sendiri, dan organisasi selalu punya minimal satu Owner.

### Lupa password atau kehilangan 2FA

| Keadaan | Jalan keluar |
|---|---|
| Lupa password | Admin membuat **New password link** di Access |
| Ponsel hilang, kode cadangan ada | Masuk dengan salah satu kode cadangan |
| Ponsel dan kode cadangan hilang | Admin mengklik **Turn off two-step** di Access, setelah memastikan itu benar orangnya |
| Satu-satunya Owner terkunci | Jalankan perintah di bawah di dalam container API |

```sh
eph-api password-link owner@example.com
eph-api second-factor-off owner@example.com
```

### Single sign-on

Buat OIDC client dengan redirect URI `https://<host>/api/v1/auth/callback`, lalu isi variabel `OIDC_*`. Penyedianya harus mengirim `email` yang terverifikasi.

- Login password mati, kecuali `PASSWORD_LOGIN=true`.
- Orang yang pertama kali masuk lewat SSO mempertahankan role-nya, dan password lamanya dihapus.
- Faktor kedua diatur oleh penyedia SSO, bukan Veyra.
- Siapa pun yang diloloskan penyedia bisa membuat organisasi sendiri. Batasi aksesnya di sana.

## GitHub App

Diperlukan untuk webhook, repository privat, serta status dan komentar pull request. Tanpa App, workflow, API, dan repository publik tetap berfungsi.

Buat GitHub App dengan:

- Izin repository: Contents (read), Commit statuses (write), Pull requests (write)
- Event: Push, Pull request, Delete
- Webhook `https://<host>/api/v1/webhooks/github`, dengan secret
- Callback `https://<host>/api/v1/integrations/github/callback`, dengan "Request user authorization (OAuth) during installation" menyala

Isi variabel `GITHUB_*`, lalu buka **Settings → GitHub → Connect GitHub**.

## Berikutnya

- [Menghubungkan cluster](clusters.md)
- [Backup, pemantauan, dan pembaruan](operations.md)
- [Batas keamanan yang perlu diketahui](security.md)
