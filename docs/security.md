# Keamanan

## Yang ditegakkan

**Izin**
- Semua ditolak kecuali diizinkan. Orang tanpa akses mendapat 404, sehingga tidak tahu bahwa sesuatu ada.
- Tidak ada yang bisa memberi, membuat, atau mengubah role dengan izin yang tidak ia miliki, atau memasukkan orang ke team dengan role seperti itu.
- Admin hanya bisa membuat link password atau mematikan 2FA seseorang yang tidak punya izin lebih besar darinya dan tidak menjadi anggota organisasi lain.

**Masuk**
- Password minimal 12 karakter, disimpan sebagai hash Argon2id.
- Paling banyak 20 percobaan per menit per alamat, dan 10 per akun dalam 15 menit. Jawabannya sama untuk akun yang ada maupun tidak.
- Two-step sign-in (TOTP) tersedia untuk setiap orang. Setiap kode hanya berlaku sekali, dan link password tidak melewatinya. Menyalakan dan mematikannya memerlukan password.
- Akun pertama memerlukan kode setup dari log server.
- Terminal hanya mendapat token setelah pemiliknya menyetujui kode di browser. Token itu tidak bisa menyetujui token lain.

**Pipeline**
- Identitas workflow terpisah dari orang, hanya untuk satu project, dan hanya bisa mengurus environment.
- `pull_request_target` dan pull request dari fork ditolak.
- Repository terikat ke organisasi setelah pemasangan GitHub App dibuktikan. ID repository dicatat, sehingga nama yang didaftarkan ulang orang lain tidak mewarisi apa pun.

**Secret**
- Dienkripsi AES-256-GCM dan terikat pada tempat penyimpanannya. Tidak pernah ditampilkan, dicatat, atau masuk Activity.
- Token sesi, terminal, CI, dan kode cadangan hanya disimpan sebagai hash.
- `MASTER_KEY` [bisa diganti](operations.md#mengganti-master_key) tanpa kehilangan data.

**Environment**
- Masing-masing punya namespace sendiri, Pod Security `restricted`, kuota, dan tidak mendapat token Kubernetes.
- Lalu lintas masuk hanya dari gateway. Di cluster agent, lalu lintas keluar diblokir kecuali DNS dan yang dicantumkan admin. Di cluster langsung, DNS dan internet publik diizinkan.
- Verifikasi cluster menguji isolasi ini, bukan hanya memasangnya.

**Agent**
- Hanya membuka koneksi keluar. Perintahnya berasal dari daftar tetap dengan isian bertipe; manifest bebas tidak bisa dikirim.
- Setiap perintah diperiksa lagi terhadap setelan di cluster: image yang diizinkan, batas CPU dan memori, dan pool. Veyra tidak bisa mengubah setelan itu.
- Admission policy menjadi lapis kedua.

**Browser dan notifikasi**
- Perubahan hanya diterima dari `PUBLIC_URL`. Dashboard memakai Content-Security-Policy, dan HSTS bila lewat HTTPS.
- Notifikasi hanya bisa menuju HTTPS di internet publik, diperiksa lagi saat mengirim, dan tidak mengikuti pengalihan. Webhook ditandatangani.

**Catatan**
- Activity mencatat setiap perubahan, login dan penolakannya, serta permintaan yang ditolak karena izin (paling banyak sekali per jam untuk permintaan yang sama).

## Batas yang perlu diketahui

- **Orang yang bisa mengubah blueprint atau environment dapat menjalankan image yang diizinkan dengan secret milik environment itu.** Pakai secret khusus preview, jangan milik staging atau production.
- **Orang yang bisa mengubah aplikasi** dapat mengarahkannya ke repository mana pun yang terhubung dengan organisasinya, lalu membaca kodenya lewat build.
- **Admin cluster** bisa membaca secret environment yang sedang berjalan.
- **Build Dockerfile** di cluster langsung punya akses jaringan dan bisa membaca kredensial build-nya sendiri: token GitHub read-only satu jam untuk repository-nya, dan login registry aplikasinya. Pakai login yang terbatas pada image itu. Pod build memerlukan seccomp dan AppArmor `unconfined`; untuk kode yang tidak dipercaya, sediakan cluster terpisah.
- **2FA tidak bisa diwajibkan** untuk semua orang. Gunakan SSO kalau itu diperlukan, atau `CLUSTER_ADMIN_MFA` untuk pengelolaan cluster.
- **Akun password tidak membuktikan kepemilikan email.** Kalau organisasi yang tidak saling percaya berbagi satu instalasi, pakai SSO.
- **Siapa pun yang tahu email seseorang** bisa menahan login password-nya dengan terus menebak. Sesi yang sudah terbuka, terminal, dan SSO tidak terpengaruh.
- **Batas permintaan per alamat** dihitung per replika API. Batas per akun berlaku untuk semuanya.
- **Port metrics** tidak memakai login. Chart menutupnya dengan NetworkPolicy, yang hanya berlaku kalau plugin jaringan cluster menegakkannya.
- **Belum pernah diaudit pihak luar.**

## Daftar periksa sebelum dipakai tim

- [ ] Alamatnya HTTPS, dan domain preview terpisah dari domain Veyra
- [ ] `MASTER_KEY` tersimpan di luar cluster, terpisah dari backup database
- [ ] SSO menyala, atau semua Owner dan Admin memakai two-step sign-in
- [ ] Ada lebih dari satu Owner
- [ ] Port metrics tidak bisa dibuka dari Pod sembarang
- [ ] `node scripts/check-dependencies.mjs` tidak menemukan kerentanan
- [ ] Secret preview berbeda dari staging dan production
- [ ] Cluster lulus **Verify**, dengan service staging tercantum di `verification.stagingEndpoints`
- [ ] Notifikasi **Cluster** dan **Failed** terpasang
- [ ] Pemulihan backup sudah pernah dicoba di instalasi kalian
