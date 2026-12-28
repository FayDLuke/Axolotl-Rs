# Axolotl-RS 0.1.0

Port bertahap dari [Axolotl-PM 5.53.1+dev](https://github.com/axolotl-pm/PocketMine-MP/tree/31a62bd1ae75f2a41dc98f2b18da5fe367bf4f21) ke Rust. Targetnya mempertahankan perilaku upstream tanpa penambahan mekanik vanilla. Source PHP asli tetap tersedia untuk pembanding. Lisensi LGPL-3.0-or-later mengikuti upstream.

**Status percobaan.** Daftar server Bedrock dan Query sudah bisa menerima paket UDP. Pemain belum bisa masuk. Sesi RakNet, login, autentikasi Xbox, world, entity, inventory, dan gameplay masih perlu di-port. Belum ada pengukuran RAM/CPU yang sebanding dengan server lengkap.

## Coba di Linux

Jalankan dari root repo dengan Rust stable. Kalau memakai arsip Linux x86-64, binary dan plugin contoh sudah tersedia di lokasi yang sama dengan hasil build. Lewati perintah build.

~~~sh
cargo build --release --locked --workspace
./target/release/axolotl-rs --config rust/loopback.properties
~~~

Konfigurasi contoh hanya mendengarkan di 127.0.0.1 port UDP 19132. Ketik `version`, `list`, atau `stop` di console. Ctrl+C juga menghentikan proses. Tanpa argumen, server membaca server.properties dari direktori kerja. Default upstream membuka semua antarmuka pada UDP 19132 dan 19133. Gunakan loopback untuk pengujian karena pembatasan trafik RakLib belum di-port.

Konfigurasi yang dibaca meliputi motd, gamemode, max-players, level-name, white-list, xbox-auth, enable-query, enable-ipv6, server-ip, server-ipv6, server-port, dan server-portv6. Untuk saat ini white-list dan xbox-auth hanya memengaruhi respons informasi. Nilai level-name dipakai sebagai nama world tanpa memuat world. Konfigurasi tidak ditulis ulang.

## Plugin yang dipilih secara eksplisit

Jalankan hanya kode yang dipercaya. Plugin native berjalan di proses server. Setiap PHAR menjalankan satu proses PHP CLI yang persisten dengan hak akses pengguna server. Proses tersebut tidak terisolasi dari sistem berkas. Tanpa PHAR, server tidak membutuhkan PHP.

Contoh plugin Rust di rust/examples/slots memakai axolotl-sdk untuk mengekspor axolotl_query_v1 dengan C ABI. Hook ini menerima dan mengembalikan dua nilai i64 untuk jumlah pemain dan kapasitas tampilan. Plugin contoh mengurangi satu slot yang ditampilkan. Nama library memakai ekstensi platform setempat.

~~~sh
./target/release/axolotl-rs --config rust/loopback.properties \
  --plugin target/release/libslots.so
~~~

Contoh kedua memakai PHP CLI 8.2+ dengan ekstensi Phar dan yaml. Perintah pertama hanya untuk membuat contoh PHAR dari source jika belum ada. Arsip Linux telah menyertakan QuerySlots.phar.

~~~sh
php -d phar.readonly=0 rust/examples/build-phar.php QuerySlots.phar
./target/release/axolotl-rs --config rust/loopback.properties \
  --plugin target/release/libslots.so --plugin QuerySlots.phar
~~~

Hook dipanggil sesuai urutan argumen saat startup dan setiap 20 tick. Dengan kapasitas awal 20, contoh Rust menghasilkan 19 lalu contoh PHAR menambah dua sehingga tampil 21. Perubahan tampilan tidak mengubah konfigurasi atau batas login.

Bridge PHP menerima plugin mandiri dengan plugin.yml, API 5 hingga 5.53.1, dan kelas utama turunan PluginBase. Dukungan mencakup onLoad, onEnable, onDisable, registerEvents untuk Listener dengan metode publik bertipe QueryRegenerateEvent, dan sebagian metode QueryInfo. Lihat rust/php/bridge.php untuk daftar persisnya. setServerName hanya memengaruhi Query, sesuai upstream. Belum ada Player, perintah plugin, dependensi antarplugin, prioritas event, atau scheduler di API PHP. PHAR yang gagal dimuat menghentikan startup dengan pesan error. Jika callback Query gagal, proses plugin dinonaktifkan dan nilai sebelumnya dipertahankan.

## Verifikasi

~~~sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
python3 rust/tests/udp.py -v
~~~

Pengujian UDP memerlukan PHP CLI dengan Phar dan yaml, Python 3, serta socket loopback. Skrip menjalankan binary release di port dinamis. Tes membandingkan payload Pong, Query pendek, dan Query panjang untuk empat gamemode dengan serializer PHP asli di src/network melalui rust/tests/reference.php. Harness menyediakan objek Server minimal dan konstanta dari BedrockProtocol b524414 yang dikunci di composer.lock. Ini menguji format paket tanpa menjalankan seluruh server PHP. Versi network 1.26.70 dan protokol 2259 mengikuti commit itu.

Tes lain mencakup token Query salah, IPv6, kedua plugin sekaligus, dan listener PHP yang gagal. Unit test Rust mencakup konfigurasi, paket terpotong, Query nonaktif, dan penjadwalan tugas. Seluruh tes dijalankan secara lokal tanpa klien Minecraft.
