# Operasional

Untuk yang menjaga Veyra tetap berjalan.

## Proses

| Proses | Tugas | Kalau mati |
|---|---|---|
| `eph-api` | Dashboard, API, webhook, koneksi agent | Dashboard tidak bisa dibuka. Environment tetap berjalan |
| `eph-worker` | Deploy, hapus, notifikasi | Pekerjaan menunggu di antrean, lalu dilanjutkan |
| `eph-scheduler` | Batas waktu, jadwal, pemeriksaan ulang | Batas waktu tertunda. Agent tetap mengakhiri environment kalau Veyra tidak terjangkau |

Semuanya boleh lebih dari satu. Worker lain mengambil alih pekerjaan worker yang mati, dan hanya satu scheduler yang bekerja pada satu waktu. State hanya ada di PostgreSQL.

## Memantau

| Alamat | Isi |
|---|---|
| `/healthz` | Proses hidup |
| `/readyz` | Database juga bisa dihubungi |
| port 9090, `/metrics` | Metrik Prometheus |

| Metrik | Arti |
|---|---|
| `ephemeral_environments{status}` | Environment yang ada, per status |
| `ephemeral_deployments_total{status}` | Deployment yang selesai, per hasil |
| `ephemeral_queue_jobs{kind,status}` | Isi antrean, tanpa yang sudah selesai |
| `ephemeral_clusters{status}` | Cluster, per status |
| `ephemeral_environments_expired_total` | Environment yang habis waktunya |
| `ephemeral_phase_duration_seconds` | Lama tiap tahap: `provision`, `build`, `deploy`, `cleanup` |

### Memberi akses ke Prometheus

Port metrics tidak memakai login, jadi chart menutupnya dengan NetworkPolicy. Sebutkan siapa yang boleh membacanya di values:

```yaml
metrics:
  allowFrom:
    - namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: monitoring}}
```

Ini memerlukan plugin jaringan yang menegakkan NetworkPolicy.

### Alarm yang disarankan


| Kondisi | Artinya |
|---|---|
| `ephemeral_clusters{status=~"disconnected\|unreachable"} > 0` selama 5 menit | Cluster putus |
| `ephemeral_environments{status="waiting_capacity"} > 0` selama 30 menit | Tempat di cluster kurang |
| `ephemeral_queue_jobs{status="queued"}` terus naik | Worker mati atau kewalahan |
| `ephemeral_queue_jobs{status="failed"} > 0` | Ada pekerjaan yang menyerah. Lihat log worker |

Log berupa JSON di stdout. `correlation_id` sama untuk satu permintaan, dari API sampai worker, dan muncul sebagai header `X-Request-Id` pada jawaban API. **Activity** di dashboard mencatat siapa mengubah apa, termasuk login dan penolakan izin.

## Backup

Dua hal, disimpan **terpisah**:

1. Database PostgreSQL, misalnya terjadwal dengan `pg_dump "$DATABASE_URL" > veyra.sql`
2. `MASTER_KEY`

Tanpa `MASTER_KEY`, database bisa dipulihkan tetapi semua secret di dalamnya tidak bisa dibaca. Data di dalam environment tidak ikut dibackup.

### Memulihkan

Urutannya penting: API harus lebih dulu mendengar kabar dari agent, sebelum scheduler mengakhiri environment yang menurut backup sudah habis waktunya.

1. Hentikan ketiga proses:
   ```sh
   kubectl scale deploy/platform-api deploy/platform-worker deploy/platform-scheduler --replicas=0
   ```
2. Pulihkan database ke database yang kosong, dan pasang `MASTER_KEY` yang berlaku saat backup dibuat.
   ```sh
   psql "$DATABASE_URL" < veyra.sql
   ```
3. Nyalakan **API saja**:
   ```sh
   kubectl scale deploy/platform-api --replicas=2
   ```
4. Buka **Clusters**, dan tunggu sampai semua cluster agent terhubung lagi.
5. Baru nyalakan sisanya:
   ```sh
   kubectl scale deploy/platform-worker --replicas=2
   kubectl scale deploy/platform-scheduler --replicas=1
   ```

### Setelah pemulihan

Agent mencatat sendiri apa yang ia jalankan. Veyra memakai catatan itu untuk mengejar yang hilang dari backup:

| Keadaan | Yang terjadi | Yang kamu lakukan |
|---|---|---|
| Environment ada di backup dan masih ada di cluster | Lanjut seperti biasa, dengan batas waktu yang paling lama | Klik **Redeploy** kalau versinya di dashboard terlihat lama |
| Environment **dibuat setelah backup** | Tetap berjalan, dan namespace-nya disisihkan. Tidak pernah dihapus otomatis | Buka **Namespaces for previews**. Selamatkan datanya kalau perlu, lalu klik **Clean** |
| Environment **dihapus setelah backup** | Muncul lagi dengan status `health_check_failed` dan keterangan "no longer in the cluster" | Hapus lagi. Redeploy membuatnya dengan database kosong |
| Cluster **didaftarkan setelah backup** | Agent-nya tidak dikenali | Daftarkan ulang, atau pulihkan backup yang lebih baru |
| Agent **dipasangkan ulang setelah backup** | Agent ditolak | Buat **New token** di halaman cluster |
| Orang, role, blueprint, dan secret yang diubah setelah backup | Kembali ke keadaan saat backup | Ulangi perubahannya |

Ini memerlukan agent versi 0.3.1 atau lebih baru. Dengan agent yang lebih lama, deployment pertama setelah pemulihan bisa ditolak dengan pesan "generation … is not newer".

**Cluster langsung berbeda:** environment yang dibuat setelah backup **dihapus bersama datanya**, paling cepat sepuluh menit setelah dibuat.

## Mengganti `MASTER_KEY`

Lakukan kalau kuncinya mungkin bocor, atau secara berkala.

1. **Backup** database dan kunci yang sekarang.
2. Buat kunci baru dengan `openssl rand -base64 32`.
3. Di Secret, isi `MASTER_KEY` dengan kunci **baru** dan `MASTER_KEY_PREVIOUS` dengan kunci **lama**.
4. Nyalakan ulang ketiga proses, dan tunggu sampai tidak ada Pod lama:
   ```sh
   kubectl rollout restart deploy/platform-api deploy/platform-worker deploy/platform-scheduler
   kubectl rollout status deploy/platform-api
   kubectl rollout status deploy/platform-worker
   kubectl rollout status deploy/platform-scheduler
   ```
5. Tulis ulang semua secret dengan kunci baru:
   ```sh
   kubectl exec deploy/platform-api -- eph-api rotate-key
   ```
   Hasilnya menyebut jumlah secret per tabel. Boleh diulang kapan saja.
6. Kalau perintah itu berakhir dengan `Everything uses the new key`, jalankan sekali lagi. Semua angka `renewed` harus 0.
7. Hapus `MASTER_KEY_PREVIOUS` dari Secret, lalu nyalakan ulang ketiga proses.

Selama langkah 4, Pod lama belum bisa membaca secret yang ditulis Pod baru. Pekerjaan yang terkena dicoba lagi sendiri, tetapi pilih waktu yang sepi.

Kalau ada baris `unreadable`, nilai itu tidak cocok dengan kedua kunci dan dibiarkan apa adanya. **Jangan hapus kunci lama.** Periksa apakah kunci lamanya benar.

Penggantian ini tidak menarik kembali secret yang sudah terbaca orang lain. Kalau kunci **dan** database bocor, ganti juga secret-secret itu di sumbernya. Backup lama tetap memerlukan kunci lama.

## Memperbarui

1. Backup database.
2. Perbarui Veyra dengan `helm upgrade`. Migrasi berjalan sendiri saat proses mulai.
3. Baru perbarui [agent](clusters.md#memperbarui-agent).

Tidak ada migrasi mundur. Untuk kembali ke versi lama, pulihkan backup.

## Memeriksa library

```sh
node scripts/check-dependencies.mjs
```

Mencocokkan semua library Rust dan frontend dengan daftar kerentanan di [osv.dev](https://osv.dev). Yang dikirim hanya nama dan versi library publik. Perintahnya gagal kalau ada yang rentan; `note` berarti library itu hanya tidak lagi dirawat.

`.github/workflows/dependencies.yml` menjalankannya setiap Senin dan setiap kali daftar library berubah, setelah repository ini ada di GitHub. Image dasar container tidak ikut diperiksa.

## Yang dibersihkan sendiri

| Data | Disimpan |
|---|---|
| Sesi browser | 12 jam |
| Token terminal | 30 hari |
| Kunci idempotensi | 1 hari |
| Antrean yang selesai | 7 hari |
| Perintah ke agent, catatan webhook GitHub | 30 hari |
| Activity, riwayat environment, versi blueprint | Tidak dihapus |

## Mengatasi masalah

### Environment

| Gejala | Kemungkinan | Yang dilakukan |
|---|---|---|
| Lama di `waiting_capacity` | Semua tempat terpakai, atau agent baru diperbarui | Lihat **Namespaces for previews**. Hapus yang tidak dipakai, atau tambah tempat |
| `provision_failed`, menyebut image | Tag belum di-push, atau repository belum terdaftar | Periksa langkah push, dan **Clusters → Registries** |
| `deploy_failed` di job migration | Perintahnya gagal | Baca log job-nya, perbaiki, lalu **Retry** |
| `deploy_failed`, container tidak siap | Port atau path pemeriksaan salah, atau variabel kurang | Baca log service-nya |
| "its services need more than any namespace of this cluster allows" | Jumlah limit semua service melebihi kuota | Turunkan `resources` di blueprint, atau naikkan [kuota](clusters.md#kuota-cpu-dan-memori) sebuah namespace |
| Container ditolak karena root | Image tidak menyebut user berupa angka | Isi `run_as_user` |
| Sudah `ready` tetapi alamat tidak terbuka | DNS, VPN, atau sertifikat | Coba dari jaringan yang benar, lalu jalankan **Verify** pada cluster |
| Aplikasi tidak bisa memanggil layanan luar | Lalu lintas keluar diblokir | Tambah tujuannya di `network.egressCidrs` pada chart agent |
| Variabel yang diubah tidak berlaku | Belum di-deploy ulang | **Redeploy**, bukan Retry |

### Cluster

| Gejala | Yang dilakukan |
|---|---|
| Agent tidak pernah tersambung | Lihat log agent. Biasanya `veyra.url` tidak terjangkau dari cluster, atau token sudah kedaluwarsa. Buat **New token** |
| **Disconnected** | Periksa Pod agent di namespace `veyra` |
| Verifikasi gagal | Setiap pemeriksaan menampilkan alasan dan sarannya. Perbaiki, lalu **Verify** |
| Namespace **Set aside** | Pembersihannya gagal. Lihat alasannya, lalu **Clean again** |
| Namespace berisi environment yang "Veyra does not know" | Biasanya setelah [memulihkan backup](#setelah-pemulihan). Selamatkan isinya kalau perlu, lalu **Clean** |
| Namespace **Could not add** | Lihat alasannya, lalu **Try again** |
| Cluster hilang selamanya | Environment-nya tertahan di `deleting`, dan cluster tidak bisa dilepas. Belum ada jalan keluar dari dashboard |

### Masuk dan lain-lain

| Gejala | Kemungkinan |
|---|---|
| "cross-origin request refused" | Veyra dibuka lewat alamat yang bukan `PUBLIC_URL` |
| "too many attempts for this account" | 10 percobaan salah. Tunggu 15 menit |
| Semua orang terkena batas permintaan bersamaan | `TRUST_PROXY` belum menyala, sehingga semua tampak dari satu alamat |
| Kode 2FA selalu salah | Jam ponsel tidak tepat |
| Notifikasi "not on the public internet" | Tujuannya alamat internal. Lihat `PRIVATE_WEBHOOKS` |
