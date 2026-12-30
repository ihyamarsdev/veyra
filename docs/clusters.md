# Cluster

Environment berjalan di cluster Kubernetes milik kalian. Veyra tidak membuat cluster dan tidak mengubah node, jaringan, atau IAM.

| | Lewat agent (AWS EKS) | Langsung |
|---|---|---|
| Arah koneksi | Agent keluar ke Veyra | Veyra masuk ke API Kubernetes |
| Blueprint, database, job | Ya | Tidak, hanya aplikasi tunggal |
| Membangun image dari Dockerfile | Tidak, image dibuat di CI | Ya |
| Tempat environment | Pool namespace yang sudah disiapkan | Satu namespace baru per environment |
| Routing | Gateway API | Ingress |

Gunakan jalur agent kecuali ada alasan lain.

## EKS lewat agent

![Halaman cluster](images/cluster.png)

### Yang harus ada lebih dulu

- **Gateway API** dengan satu Gateway yang listener-nya menerima route dari namespace berlabel `veyra.dev/preview-pool: "true"`.
- **DNS wildcard dan sertifikat** untuk domain preview, misalnya `*.veyra.staging.example.com`, menuju Gateway itu. Pakai domain yang tidak dipakai hal lain.
- **NetworkPolicy yang ditegakkan** oleh plugin jaringan cluster.
- **Alamat `https://` Veyra** yang bisa dijangkau dari cluster.
- **Image agent** di registry kalian, dan chart `deploy/helm/veyra-agent`.
- Untuk database: **StorageClass** dengan reclaim policy `Delete`, dan salinan image `postgres` di ECR.

Membangun dan mengirim image agent:

```sh
docker build --target agent -t ACCOUNT.dkr.ecr.REGION.amazonaws.com/veyra-agent:0.3.2 .
docker push ACCOUNT.dkr.ecr.REGION.amazonaws.com/veyra-agent:0.3.2
```

### Langkahnya

1. **Role ECR.** Di **Clusters → Registries**, klik **Add ECR role** dan isi ARN-nya. Role itu boleh belum ada: Veyra menampilkan Terraform lengkap dengan External ID. Terapkan di repository kalian, lalu klik **Test**. Worker Veyra perlu identitas AWS yang dipercaya role itu.
2. **Daftarkan.** Klik **Add cluster → AWS**, isi nama EKS, region, role, dan domain preview. Simpan token yang muncul; ia tampil sekali dan berlaku 24 jam.
3. **Pasang.** Tab **Installation** membuat filenya: folder Kustomize untuk ArgoCD dengan token di Doppler, atau perintah Helm. Ganti semua yang masih huruf kapital.
4. **Verify.** Klik setelah statusnya Connected. Dua tempat harus kosong.
5. **Tambahkan project** yang boleh memakainya.

Kalau token kedaluwarsa atau agent kehilangan identitasnya, buat yang baru dengan **New token**.

### Yang diperiksa saat verifikasi

| Pemeriksaan | Memastikan |
|---|---|
| Agent connection | Heartbeat datang |
| Registry connection | Role ECR bisa dipakai |
| Agent permissions | Izin agent sebatas pool |
| Image pull and start | Node bisa mengambil image, dan Pod berjalan dengan Pod Security `restricted` |
| Outgoing isolation | Preview tidak bisa mencapai API Kubernetes, metadata cloud, maupun service staging yang kamu cantumkan |
| Route, TLS | Alamat preview sampai lewat Gateway, dengan sertifikat |
| Isolation between previews | Preview tidak bisa saling menjangkau |
| Incoming isolation | Pod di luar pool tidak bisa langsung ke preview |
| Cleanup | Namespace kosong lagi setelahnya |

Mengubah values atau versi chart meminta verifikasi baru. Veyra menjalankannya sendiri begitu dua tempat kosong. Sementara itu, environment yang sudah punya tempat tetap bisa di-deploy, dan yang baru menunggu.

### Setelan penting di chart

| Nilai | Bawaan | Keterangan |
|---|---|---|
| `veyra.url`, `veyra.clusterId` | wajib | Diisi otomatis oleh tab Installation |
| `image.repository`, `image.digest` | wajib | Image agent |
| `preview.domain` | wajib | Harus sama dengan yang didaftarkan |
| `gateway.name`, `gateway.namespace` | wajib | Gateway yang sudah ada |
| `pool.namespaces` | tiga nama | Satu nama berarti satu environment |
| `pool.quota` | 1 CPU, 2 GiB diminta; 3 CPU, 4 GiB batas | Kuota tiap namespace bawaan |
| `provisioner.maxQuota` | 4 CPU, 8 GiB diminta; 8 CPU, 16 GiB batas | Kuota tertinggi yang bisa diatur dari Veyra |
| `workloads.allowedImages` | kosong | `registry/repository` yang boleh dijalankan, tanpa tag |
| `workloads.nodeSelector` | kosong | Isi `kubernetes.io/arch` kalau node-nya campuran amd64 dan arm64 |
| `workloads.maxReplicas`, `maxCpu`, `maxMemory` | 2, 1, 1Gi | Batas per container |
| `databases.storageClasses` | kosong | Kosong berarti tidak ada database |
| `databases.runAsUser` | 999 | 70 untuk image Alpine |
| `network.egressCidrs` | kosong | Tujuan keluar yang diizinkan. Selain itu diblokir, termasuk internet |
| `verification.stagingEndpoints` | kosong | `host:port` yang tidak boleh dijangkau preview |
| `verification.gatewayAddress` | kosong | Isi kalau Pod tidak bisa memakai alamat publik Gateway |
| `offlineCleanup` | `true` | Agent mengakhiri environment yang habis waktunya walaupun Veyra tidak bisa dihubungi |

Daftar lengkap dengan penjelasan ada di `deploy/helm/veyra-agent/values.yaml`.

Kalau security group node hanya membuka port 1025 ke atas antar node, aplikasi harus mendengarkan di atas 1024.

### Menambah tempat

Satu namespace memuat satu environment. Ada dua cara menambah:

- **Lewat GitOps:** tambah nama di `pool.namespaces`.
- **Dari Veyra:** dengan `provisioner.enabled: true`, buka cluster → **Namespaces for previews → Add namespace**. Diperlukan izin `cluster.namespaces.manage`, yang dimiliki Owner, Admin, dan Platform Engineer.

#### Kuota CPU dan memori

Setiap namespace membatasi CPU dan memori yang dipakai semua service di dalamnya bersama-sama. Ukurannya tampil di bawah nama namespace.

Untuk namespace yang ditambahkan dari Veyra, klik **Limits** untuk mengubahnya, juga selama ada environment di dalamnya. **Add namespace** menawarkan isian yang sama. Batas tertingginya ditentukan pengelola cluster di chart:

```yaml
provisioner:
  maxQuota: {requests.cpu: "4", requests.memory: 8Gi, limits.cpu: "8", limits.memory: 16Gi}
```

- **Requested** adalah yang disisihkan di node. **Limit** adalah yang paling banyak boleh dipakai.
- Namespace bawaan instalasi mengikuti `pool.quota` di chart, dan hanya diubah di sana.
- Kalau kuota diturunkan di bawah pemakaian saat ini, yang sedang berjalan tetap berjalan, tetapi Pod baru tidak bisa mulai sampai ada ruang.
- `workloads.maxCpu` dan `workloads.maxMemory` tetap membatasi tiap container.

Veyra menghitung kebutuhan setiap environment dari `resources` semua container dan database-nya, lalu memilih **namespace kosong terkecil yang cukup**. Kalau yang cukup sedang terpakai, environment menunggu. Kalau tidak ada yang cukup, deployment langsung gagal dengan menyebut kekurangannya. Job tidak ikut dihitung, jadi sisakan ruang untuk migration yang berat.

Memerlukan agent 0.3.2 atau lebih baru.

Yang membuat namespace adalah program terpisah dari agent. Ia dibatasi admission policy pada awalan `provisioner.prefix`, jumlah `provisioner.maxNamespaces` (bawaan 10), dan namespace buatannya sendiri. Namespace dari chart hanya bisa diubah lewat chart.

### Memperbarui agent

Perbarui Veyra lebih dulu, baru agent. Agent lama tetap dilayani. Setelah agent diperbarui, cluster diverifikasi ulang secara otomatis.

### Kalau koneksinya putus

Veyra menganggap agent terputus setelah 90 detik tanpa kabar. Environment yang sedang berjalan tidak terganggu; deployment baru menunggu. Environment yang waktunya habis selama itu diakhiri sendiri oleh agent.

### Memutus cluster

1. Hapus dulu namespace yang dibuat dari Veyra. Setelah terputus, itu harus dihapus dengan tangan.
2. Klik **Disconnect**. Preview-nya dihapus dan akses agent dicabut.
3. Kalau masih ada preview yang sedang dihapus, tunggu lalu klik **Finish disconnecting**.
4. Hapus rilis Helm atau folder GitOps-nya.

Cluster EKS dan semua yang bukan buatan Veyra tetap ada.

## Cluster langsung

Untuk cluster yang API-nya bisa dijangkau Veyra, misalnya k3s:

```sh
kubectl apply -f deploy/kubernetes/cluster-access.yaml
kubectl -n ephemeral-platform get secret ephemeral-platform-token -o jsonpath='{.data.token}' | base64 -d
kubectl -n ephemeral-platform get secret ephemeral-platform-token -o jsonpath='{.data.ca\.crt}' | base64 -d
```

Pastikan dulu context `kubectl` menunjuk cluster yang benar. Isikan token dan sertifikatnya di **Clusters → Add cluster**, bersama alamat API server dan domain preview yang DNS wildcard-nya menuju ingress controller. Isi nama ClusterIssuer cert-manager untuk HTTPS.

Aplikasi di cluster ini dibangun dan dijalankan menurut pengaturannya:

```json
{"type": "image", "image": "ghcr.io/acme/shop:{commit_sha}"}
{"type": "dockerfile", "dockerfile": "Dockerfile", "context": "", "image_repository": "ghcr.io/acme/shop"}
```

```json
{"port": 8080, "replicas": 1, "health_path": "/healthz", "run_as_user": 1000, "command": []}
```

Container tidak boleh berjalan sebagai root. Isi `run_as_user` kalau image tidak menyebut user berupa angka. Aplikasi sebaiknya mendengarkan di `PORT`.

## Memilih domain preview

Jangan memakai domain yang menjadi induk atau saudara dari alamat Veyra sendiri. Preview menjalankan kode yang belum ditinjau, dan domain yang terpisah mencegahnya menyentuh cookie Veyra.
