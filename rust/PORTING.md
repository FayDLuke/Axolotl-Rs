# Cakupan port Axolotl-RS

Acuan adalah [Axolotl-PM 5.53.1+dev](https://github.com/axolotl-pm/PocketMine-MP/tree/31a62bd1ae75f2a41dc98f2b18da5fe367bf4f21). Targetnya perilaku server tersebut. Binary Rust menjalankan server tanpa proses PHP kecuali jika operator memilih plugin PHAR. Fitur dalam tabel masih perlu uji klien Bedrock asli. Jumlah file di bawah membantu menemukan bagian upstream yang perlu diperiksa dan tidak mengukur persentase kesiapan.

## Peta source

Kolom pertama merujuk ke direktori dalam `src/` upstream. Baris `root` mencakup file langsung di dalamnya. Path modul Rust relatif terhadap `rust/src/`. Jalankan `python3 rust/tools/check_port_map.py` di root repo untuk memeriksa bahwa peta mencakup semua kelompok file PHP, command bawaan dan kelas transport NetherNet.

| Bagian | File PHP | Modul Rust dan perilaku yang tersedia | Pekerjaan tersisa |
|---|---:|---|---|
| root | 11 | `main.rs`, `config.rs` menjalankan loop 20 TPS, startup, shutdown dan sebagian konfigurasi | reload, pengelolaan memori, opsi server lainnya |
| block | 402 | `bedrock/terrain.rs`, `bedrock/mining.rs` menangani blok flat, sebagian katalog dan efek pecah blok | state berarah, bentuk collision, update tetangga, tile, cairan, mekanik blok khusus |
| command | 53 | `bedrock/catalog.rs`, `bedrock/chat.rs`, `bedrock/commands.rs` menangani console, chat, bantuan dan saran klien | command map yang dapat diperluas, izin dan perintah di bawah |
| console | 5 | `main.rs` menerima stdin dan menghentikan server | penyuntingan input dan saran perintah |
| crafting | 25 | `bedrock/inventory/crafting.rs` menangani grid 2×2, meja 3×3 dan 456 resep manual atau otomatis | sisa resep, furnace dan brewing |
| crash | 5 | Belum tersedia | pelaporan dan penyimpanan crash dump |
| data | 99 | `bedrock/inventory/storage.rs`, `bedrock/terrain/storage.rs` dan generator registry | konversi data lama, entity, biome, item dan tag lengkap |
| entity | 77 | `bedrock/peers.rs` dan `bedrock/drops.rs` mengirim pemain, item dan orb XP. `bedrock/effects.rs` dan `bedrock/vitals.rs` memproses efek, HP dan rasa lapar | collision lengkap, interaksi efek lainnya, projectile, entity lain dan penyimpanan entity |
| event | 152 | `plugins.rs` menyediakan QueryRegenerateEvent terbatas | event bus, prioritas, pembatalan, event pemain dan world |
| form | 2 | Belum tersedia | pengiriman form dan validasi respons |
| inventory | 35 | `bedrock/inventory.rs` menangani transaksi stack, hotbar, kursor, inventory utama, buka-tutup inventory pribadi dan crafting table, armor dan totem di offhand | item offhand lain dan container lainnya |
| item | 154 | `bedrock/inventory/` menangani subset item blok, buku, alat, armor, totem, durability dan tag enchantment. `bedrock/food.rs` menangani 38 makanan | makanan lainnya, efek enchantment lengkap, NBT khusus |
| lang | 3 | Belum tersedia | terjemahan dan pemilihan bahasa |
| network | 110 | `nethernet/`, `raknet.rs`, `network.rs`, `bedrock/` menangani NetherNet, RakNet 11, login terenkripsi dan Query | uji lintas klien, UPnP, packet handler lengkap |
| permission | 14 | `bedrock/access.rs` memuat dan memperbarui ops, whitelist serta ban nama dan IP | attachment, inheritance, wildcard, izin per plugin |
| player | 16 | `bedrock/player.rs`, `bedrock/profiles.rs`, `bedrock/interaction.rs` dan `bedrock/death.rs` menangani login, mode, profil, gerakan, interaksi dasar, PvP, jatuh, kematian, XP dan respawn | damage lingkungan, makanan, Mending, validasi gerak penuh |
| plugin | 22 | `plugins.rs`, SDK C ABI dan bridge PHAR untuk plugin terpilih | dependensi, API Rust tambahan dan adapter PHAR yang dipilih sesuai kebutuhan |
| promise | 3 | Tokio dan future Rust untuk operasi async | integrasi dengan lifecycle plugin |
| resourcepacks | 9 | `bedrock/packs.rs` membaca arsip lokal dan menyajikan chunk dengan receipt | provider lain dan perubahan stack oleh plugin |
| scheduler | 15 | `scheduler.rs` menjadwalkan, mengulang dan membatalkan task | API penjadwalan plugin, pengelolaan tugas per plugin |
| stats | 1 | Belum tersedia | statistik penggunaan upstream |
| thread | 13 | Tokio, worker UDP dan thread stdin | penyetaraan lifecycle worker dan pengukuran beban |
| timings | 3 | `bedrock/diagnostics.rs` mengukur waktu proses per kategori dan menyimpan laporan JSON | handler plugin, unggahan dan format laporan PHP |
| updater | 3 | Belum tersedia | pemeriksaan versi upstream |
| utils | 33 | utilitas Rust tersebar di modul pemakai | audit perilaku parser, filesystem dan utilitas yang diperlukan |
| wizard | 1 | Belum tersedia | panduan instalasi awal |
| world | 278 | `bedrock/world.rs`, `bedrock/environment.rs`, `bedrock/terrain/` serta `bedrock/particles.rs` menyediakan waktu, difficulty, partikel, world flat, streaming chunk dan penyimpanan LevelDB | generator upstream lainnya, lighting, provider lama, multiworld, simpan dan bongkar entity |
| generated | 15 | `../tools/registries.py` dan data protocol 2259 | seluruh registry item, blok, efek, enchantment, biome, bahasa dan konfigurasi |

## Perintah bawaan

Nama berikut mengacu pada file di `src/command/defaults` dengan akhiran `Command.php`. Kelas dasar abstrak `VanillaCommand` tidak dihitung sebagai perintah. Dukungan parsial mencakup perintah yang masih terbatas pada console, operator, katalog item atau parameter tertentu. Lihat [cara pakai](README.md).

| Dukungan | Kelas perintah |
|---|---|
| Parsial | Ban, BanIp, BanList, Clear, DefaultGamemode, Deop, Difficulty, DumpMemory, Effect, Enchant, Gamemode, GarbageCollector, Give, Help, Kick, Kill, List, Me, Op, Pardon, PardonIp, Particle, Plugins, Save, SaveOff, SaveOn, Say, Seed, SetWorldSpawn, Spawnpoint, Status, Stop, Tell, Teleport, Time, Timings, Title, TransferServer, Version, Whitelist, Xp |

## NetherNet

Nama kelas di bawah memakai awalan `NetherNet` dalam `src/network/mcpe/nethernet`. Library transport merujuk versi 0.4.0 di composer.lock.

| Kelas | Implementasi dan batas |
|---|---|
| BuiltinSignalingFactory, SignalingContext | `nethernet/http.rs`, `lan.rs`, `info.rs` menangani HTTP(S), discovery LAN dan metadata sesi |
| IceConfiguration, IceServer, IdentityKey | `nethernet/config.rs`, `identity.rs`, `sdp.rs` memproses ICE dan tanda tangan identitas. Relay TURN dan jaringan NAT eksternal belum diuji |
| Channel, Negotiation, PacketSender, SessionListener | `nethernet/channel.rs`, `peer.rs` menangani data channel, segmentasi, receipt untuk pack dan penghitung byte. Belum ada API callback unreliable dan ping per pemain |
| Interface, ServerConfigurator, Thread, Transport | `nethernet/mod.rs` dan `main.rs` menjalankan service Tokio dan menghubungkan sesi ke game |
| Ipc, IpcSignaling, SignalingFactory | Kanal internal Rust dan future menggantikan komunikasi thread PHP untuk signaling bawaan. Integrasi signaling kustom belum tersedia |

## Bukti dan celah pengujian

- `rust/src/nethernet/tests.rs` menguji WebRTC loopback, transfer pack, penolakan versi lama, login dan spawn. Tes HTTP dengan issuer lokal memeriksa token RS256, tanda tangan klien ES384, pencocokan identitas WebRTC dan konversi skin Persona sampai spawn. Tes gameplay tambahan memakai sesi Bedrock di memori, termasuk dua pemain dan pemulihan profil.
- `rust/src/raknet/tests.rs` menguji login dan spawn lewat sesi UDP terenkripsi dengan klien Rust, serta receipt saat retransmisi.
- `rust/tests/nethernet.py` dan `rust/tests/udp.py` menjalankan binary release, membandingkan sebagian serializer dengan PHP dan memuat plugin contoh.
- Klien aiortc di `rust/tests/webrtc_interop.py` juga memeriksa buka-tutup inventory, perubahan blok, event suara dan serpihan, serta tag Sharpness V pada pedang, membaca ID resep dan stack dari paket server, lalu menukar satu oak log menjadi empat planks melalui transaksi buku resep.
- Pemeriksaan peta hanya memvalidasi inventaris source. Uji perilaku tetap diperlukan per fitur. Uji Bedrock pada HP yang terhubung ke VPS menggunakan NetherNet (`f7be059d9`) sudah mencapai spawn, chat dan penghancuran blok. Log putus setelah chat sesuai dengan pemain keluar. Pengujian lokal memeriksa paket inventory dan efek blok. Tampilan, suara dan respons aksi pada HP setelah perubahan ini masih perlu diverifikasi. Pembukaan world PHP serta perbandingan resource di beban pemain yang setara belum diuji.
