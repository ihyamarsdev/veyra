# Panduan pengguna

Untuk developer, QA, dan siapa pun yang memakai environment. Nama tombol ditulis seperti yang tampil di layar.

## Membuat environment

Klik **New environment** di Overview atau Environments.

| Isian | Keterangan |
|---|---|
| **Contents** | Blueprint yang dipakai, atau **The application alone** untuk aplikasi saja |
| **Name** | Menjadi bagian alamatnya, misalnya `qa-checkout` |
| **Version** | Versi blueprint. Muncul kalau ada lebih dari satu |
| **Image tag of …** | Tag lain untuk satu service. Kosong berarti sesuai blueprint |
| **Branch**, **Commit** | Kosong berarti commit terbaru di branch utama |
| **Address** | Nama lain di depan domain preview |
| **Keep it for** | Masa hidup, misalnya `4h`, `24h`, `7d` |
| **Variables that differ** | Variabel yang berbeda dari blueprint, hanya untuk environment ini |
| **Deploy now** | Kalau dimatikan, environment dibuat tanpa memakai tempat di cluster sampai kamu men-deploy |

Pull request dan branch biasanya tidak perlu dibuat dengan tangan, karena [workflow GitHub](ci.md) yang melakukannya.

## Satu sumber, satu environment

| Sumber | Dikenali dari | Dibuat oleh |
|---|---|---|
| Pull request | Nomornya | Workflow atau webhook |
| Branch | Namanya | Workflow atau webhook |
| Manual | Nama yang kamu beri | Dashboard, CLI, atau API |
| Scheduled | Branch-nya | Jadwal |

Commit baru memperbarui environment yang sama; alamatnya tetap. Pull request mengambil alih environment milik branch-nya, dan menutup pull request membersihkannya. Kejadian yang datang terlambat tidak pernah mengembalikan commit lama.

## Halaman environment

![Environment](images/environment.png)

| Tombol | Yang terjadi |
|---|---|
| **Open preview** | Membuka aplikasinya |
| **Redeploy** | Men-deploy lagi, termasuk menjalankan migration lagi. Dipakai setelah mengubah variabel |
| **Retry** | Setelah gagal atau dibatalkan: melanjutkan, dan melewati job yang sudah sukses |
| **End deployment** | Membatalkan deployment yang sedang berjalan. Versi sebelumnya tetap berjalan. Migration yang sudah mulai dibiarkan selesai, kecuali kamu memilih menghentikannya |
| **Restart** | Menyalakan ulang container tanpa deployment baru |
| **Stop** / **Start** | Mematikan container dan mempertahankan data serta alamat. Waktunya tetap berjalan |
| **Extend** | Mengatur sisa waktu, dihitung dari sekarang |
| Ikon tempat sampah | Menghapus environment beserta datanya |

Tombol yang tidak muncul berarti tidak berlaku untuk status saat ini, atau role kamu tidak mengizinkannya.

| Tab | Isi |
|---|---|
| **Services** | Status tiap service, lognya, dan diagram koneksi. **Run** di sebelah job menjalankan job itu saja |
| **Deployments** | Riwayat deployment dan langkah-langkahnya |
| **History** | Semua yang pernah terjadi |
| **Variables** | Variabel khusus environment ini. Klik **Redeploy** supaya berlaku |
| **Resources** | CPU dan memori yang dipesan dibanding kuotanya |

Environment tanpa blueprint memiliki tab **Logs** sendiri sebagai pengganti Services.

### Log

Klik ikon log di sebelah service, di daftar maupun di diagram. Yang tampil adalah 1.000 baris terakhir dari setiap Pod.

### Diagram

![Diagram koneksi](images/environment-diagram.png)

**Show connections** menampilkan service dan hubungannya. Garis yang mengalir berarti kedua ujungnya sehat. Service yang mati tampak merah, dan garis yang bergantung padanya terputus. Diagram menunjukkan kondisi service, bukan lalu lintas data yang sebenarnya.

## Beberapa environment sekaligus

Di halaman **Environments**, centang yang kamu mau, lalu **Extend** atau **Delete**. **Select all** memilih semua yang sedang tampil, jadi saring dulu dengan pencarian, misalnya nama branch. Yang tersembunyi oleh saringan tidak pernah ikut.

Extend menghitung dari sekarang untuk semuanya, termasuk yang sisa waktunya lebih panjang. Kalau ada yang ditolak, yang lain tetap dikerjakan dan alasannya tampil di sebelah namanya. Tombolnya hanya muncul kalau kamu berhak atas semua yang dicentang.

## Status

| Status | Arti |
|---|---|
| `created` | Dibuat, belum pernah di-deploy |
| `pending` | Menunggu giliran |
| `waiting_capacity` | Semua tempat di cluster terpakai. Lanjut sendiri begitu ada yang kosong |
| `provisioning`, `building`, `deploying`, `updating` | Sedang dikerjakan |
| `ready` | Bisa dibuka |
| `provision_failed`, `build_failed`, `deploy_failed` | Gagal pada tahap itu. Alasannya tampil di halaman |
| `health_check_failed` | Pernah siap, sekarang tidak sehat. Kembali `ready` sendiri bila pulih |
| `cancelled` | Deployment terakhir dibatalkan. Versi sebelumnya masih berjalan |
| `stopping`, `stopped` | Dimatikan. Data masih ada |
| `expired`, `deleting`, `deleted` | Waktunya habis atau dihapus |

## Batas waktu

Setiap environment berakhir sendiri, secara bawaan setelah 24 jam. Setiap deployment baru dan setiap **Extend** menghitung ulang dari sekarang, paling lama sampai batas dari aturan (bawaan 7 hari).

Satu jam sebelum habis, halamannya menampilkan peringatan, dan pembuatnya melihatnya di semua halaman. Environment yang masa hidupnya dua jam atau kurang tidak diperingatkan.

**Setelah waktunya habis, environment dihapus bersama datanya. Tidak ada backup.**

## Variabel

Variabel bisa disimpan di empat tingkat. Yang lebih sempit menang: environment, lalu application, project, dan organization.

- Aplikasi tanpa blueprint menerima semua variabel dari keempat tingkat.
- Service dalam blueprint hanya menerima yang disebut di blueprint-nya, supaya secret tidak masuk ke container yang tidak memerlukannya. Lihat [Blueprint](blueprints.md#variabel).
- Variabel bertanda **Secret** disimpan terenkripsi dan tidak pernah ditampilkan lagi.
- Perubahan berlaku pada deployment berikutnya. Klik **Redeploy**, bukan Retry.

## Notifikasi

**Settings → Notifications** mengirim kabar ke Slack atau ke program sendiri. Yang bisa mengatur adalah Owner, Admin, atau role lain dengan izin `organization.update`.

![Notifikasi](images/notifications.png)

| Pilihan | Dikirim saat |
|---|---|
| **Ready** | Environment siap dibuka, atau pulih |
| **Failed** | Deployment gagal, atau environment berhenti sehat |
| **Ending** | Sisa waktunya kurang dari satu jam |
| **Cluster** | Cluster tidak menjawab selama tiga menit, dan saat kembali |

Untuk Slack: buat app di Slack, nyalakan **Incoming Webhooks**, tambahkan ke channel, lalu tempel alamatnya. **Send test** langsung memberi tahu apakah pesannya sampai. Kalau penerima sedang terganggu, Veyra mencoba lagi beberapa kali; kalau ditolak, alasannya tampil di daftar. Notifikasi berlaku untuk seluruh organisasi, belum bisa per project.

### Menerima webhook

Veyra mengirim POST berisi JSON:

```json
{
  "event": "environment.failed",
  "at": "2026-12-30T08:00:00Z",
  "message": "image not found",
  "environment": {
    "id": "0b6f…", "name": "pr-12", "application": "Shop", "branch": "feature/pay",
    "commit": null, "pull_request": 12, "preview_url": "https://pr-12-shop.example.com",
    "expires_at": "2026-12-31T08:00:00Z", "url": "https://veyra.example.com/environments/0b6f…"
  }
}
```

`event` berisi `environment.ready`, `environment.failed`, `environment.expiring`, `cluster.disconnected`, `cluster.connected`, atau `test`. Dua kejadian cluster membawa `cluster` sebagai pengganti `environment`.

| Header | Isi |
|---|---|
| `X-Veyra-Signature-256` | `sha256=` diikuti HMAC-SHA256 dari isi mentah, dengan signing secret sebagai kunci. Sama seperti GitHub |
| `X-Veyra-Delivery` | Tetap sama bila pesan yang sama dikirim ulang. Pakai untuk menyaring duplikat |

Periksa tanda tangannya sebelum membaca isinya:

```js
import { createHmac, timingSafeEqual } from 'node:crypto'

export function fromVeyra(rawBody, header, secret) {
  const expected = Buffer.from('sha256=' + createHmac('sha256', secret).update(rawBody).digest('hex'))
  const given = Buffer.from(header ?? '')
  return given.length === expected.length && timingSafeEqual(given, expected)
}
```

## Aturan (policy)

Aturan dipasang di organization (**Settings → Rules**), project, atau application. Tingkat di bawah hanya bisa lebih ketat. Bentuk lengkapnya di API, dengan nilai bawaannya kecuali pada `branch` dan `scheduled`:

```json
{
  "triggers": {
    "pull_request": {"enabled": false},
    "branch": {"enabled": true, "include": ["feature/**", "develop"], "exclude": ["main"]},
    "workflow": {"enabled": true},
    "manual": {"enabled": true},
    "scheduled": {"enabled": true, "cron": "0 2 * * *", "branch": "main"}
  },
  "lifecycle": {
    "default_ttl": "24h", "max_ttl": "168h",
    "cleanup_on_expiration": true, "cleanup_on_pr_close": true, "cleanup_on_branch_delete": true
  },
  "resources": {
    "defaults": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}},
    "quota": {"requests.cpu": "4", "requests.memory": "8Gi", "limits.cpu": "8", "limits.memory": "16Gi", "pods": 20}
  }
}
```

- **Branch:** tidak ada branch yang ikut sampai kamu mencantumkannya di `include`.
- **Pull request lewat webhook** mati secara bawaan, karena workflow GitHub sudah men-deploy-nya. Nyalakan hanya kalau menginginkan keduanya.
- **Schedule** mati secara bawaan. Cron memakai UTC.

## Mencari dan berpindah

**Ctrl K** (atau ⌘ K) membuka pencarian untuk environment, blueprint, project, aplikasi, dan halaman. Nama di bagian atas layar juga bisa diklik untuk berpindah. Tema terang dan gelap ada di menu avatar.

## Akunmu

Menu avatar → **Security**:

![Security](images/security.png)

- **Password:** mengubahnya mengeluarkan semua browser dan terminal lain.
- **Two-step sign-in:** setelah password, Veyra meminta kode dari aplikasi seperti Google Authenticator atau 1Password. Simpan delapan kode cadangan yang muncul sekali. Kalau ponsel dan kode cadangan hilang, admin bisa mematikannya lewat **Access**.
- **Browsers** dan **Terminals:** tempat kamu sedang masuk. Keluarkan yang tidak kamu kenal, lalu ganti password.
