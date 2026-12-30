# Mulai cepat

Dua cara mencoba Veyra di komputer sendiri. **Demo** langsung terisi dan bisa diklik-klik. **Instalasi lokal** mulai dari kosong, cocok untuk mengembangkan Veyra.

## Demo

```sh
scripts/demo.sh           # membuat semuanya dari nol, beberapa menit
scripts/demo.sh restart   # memasang perubahan kode, datanya tetap
scripts/demo.sh stop      # menghapus semuanya
```

Buka http://localhost:18090, masuk dengan `demo@example.com` dan `demo-password-local`.

Yang diperlukan: Docker, Rust, Node, `kubectl`, Helm, Terraform, dan AWS CLI. Demo memakai [Floci](https://floci.io/aws/), tiruan AWS yang berjalan di dalam Docker-nya sendiri. Profil AWS dan context `kubectl` milikmu tidak dipakai.

Data demo disimpan di memori. Setelah komputer dinyalakan ulang, jalankan lagi `scripts/demo.sh`; demo dimulai dari awal.

### Yang bisa dicoba

1. Buka environment `uji-bayar`, lalu **Show connections**. Setiap kartu adalah satu service; ikon di sudutnya membuka log.
2. Klik **Open preview** untuk membuka aplikasinya.
3. Klik **New environment**, pilih blueprint **Toko lengkap** pada **Contents**, beri nama, lalu **Create and deploy**.
4. Buka **Blueprints → Toko lengkap → Stages**, dan seret stage atau service untuk mengubah urutannya.
5. Hapus environment buatanmu dengan ikon tempat sampah.

## Instalasi lokal

Memerlukan Rust, Node, dan Docker, serta cluster kalau ingin men-deploy.

```sh
docker compose -f deploy/dev/compose.yaml up -d
(cd frontend && npm ci && npm run build)
cargo build
set -a; . deploy/dev/env; set +a
target/debug/eph-api & target/debug/eph-worker & target/debug/eph-scheduler &
```

1. Cari baris `create the first account at …` pada log API, lalu buka link itu. Kode di dalamnya memastikan hanya orang yang bisa membaca log yang dapat membuat akun pertama. Cara lain: `target/debug/eph-api setup-code`.
2. Buat akun, lalu organisasi. Kamu menjadi Owner-nya.
3. Overview menuntun tiga langkah berikutnya: daftarkan [cluster](clusters.md), buat project, lalu tambah aplikasi.

Kunci di `deploy/dev/env` hanya untuk komputer sendiri. Jangan dipakai di tempat lain.

## Berikutnya

- [Panduan pengguna](usage.md) untuk pemakaian sehari-hari
- [Blueprint](blueprints.md) untuk aplikasi dengan database dan migration
- [Instalasi dan pengaturan](configuration.md) untuk memasang Veyra di server
