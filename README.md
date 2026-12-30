# Veyra

Veyra memberi setiap branch dan pull request salinan aplikasi yang berjalan sendiri di Kubernetes, lengkap dengan database dan alamatnya, lalu menghapusnya ketika waktunya habis. Salinan itu disebut **environment**. Siapa boleh melakukan apa diatur lewat role di dalam Veyra.

![Overview](docs/images/overview.png)

## Mulai dari mana

| Kamu ingin | Baca |
|---|---|
| Mencoba Veyra di komputer sendiri | [Mulai cepat](docs/getting-started.md) |
| Membuat, membuka, dan memperpanjang environment | [Panduan pengguna](docs/usage.md) |
| Menyusun service, database, dan migration | [Blueprint](docs/blueprints.md) |
| Menghubungkan GitHub Actions, CLI, atau API | [CI, CLI, dan API](docs/ci.md) |
| Memasang Veyra dan mengatur akun | [Instalasi dan pengaturan](docs/configuration.md) |
| Menghubungkan cluster Kubernetes atau EKS | [Cluster](docs/clusters.md) |
| Memantau, membackup, memperbarui, mengatasi masalah | [Operasional](docs/operations.md) |
| Menilai keamanannya | [Keamanan](docs/security.md) |
| Mengubah kodenya | [Arsitektur dan pengembangan](docs/architecture.md) |

## Istilah

| Istilah | Arti |
|---|---|
| **Organization** | Wadah teratas: orang, project, dan cluster |
| **Project** | Sekumpulan aplikasi dengan aturan dan orang yang sama |
| **Application** | Satu repository GitHub dan cara menjalankannya |
| **Blueprint** | Resep satu environment: service, database, job, urutan, variabel |
| **Environment** | Satu salinan yang berjalan, dengan alamat, data, dan batas waktu sendiri |
| **Cluster** | Kubernetes tempat environment berjalan |
| **Namespace** atau **tempat** | Satu slot di cluster. Satu slot memuat satu environment |
| **Agent** | Program kecil di cluster yang menghubungi Veyra dan menjalankan perintahnya |

## Coba sekarang

```sh
scripts/demo.sh
```

Beberapa menit kemudian buka http://localhost:18090, masuk dengan `demo@example.com` dan `demo-password-local`. Isinya organisasi yang sudah terisi, dengan EKS tiruan dan dua environment yang berjalan. Tidak menyentuh AWS maupun `kubectl` kamu.
