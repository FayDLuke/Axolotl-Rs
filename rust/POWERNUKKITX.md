# Acuan item vanilla

[PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876), karya kontributor PowerNukkitX dan Nukkit, dilisensikan dengan [LGPL-3.0](../LICENSE). [pnx_stacks.py](tools/pnx_stacks.py) mengadaptasi pemetaan `registry/ItemRegistry.java`, `item/ItemID.java`, aturan `Item.getMaxStackSize()`, definisi turunan di `item/`, pengecualian ember dan `BlockUndyedShulkerBox`. Hasilnya ada di [pnx_stacks.json](protocol/2259/pnx_stacks.json). Ekstraksi statis mengikuti deklarasi ukuran literal dan pewarisan kelas. Kelas yang tidak punya aturan khusus memakai 64. Generator Bedrock menerapkan ukuran shulker ke semua warna dan membatasi bed ke satu. Makanan tetap mengikuti Axolotl-PM.

Untuk regenerasi, checkout revisi di atas lalu jalankan dari root repo

```sh
python3 rust/tools/pnx_stacks.py /path/to/PowerNukkitX
python3 rust/tools/registries.py /path/to/BedrockData
```

# Interaksi blok dan hasil tambang

[Aturan hasil tambang](src/bedrock/mining/resources.rs) dan [interaksi alat](src/bedrock/block_use.rs) mengadaptasi kode Java [PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx) ke Rust. Lisensi [LGPL-3.0](../LICENSE). Kredit untuk kontributor PowerNukkitX dan Nukkit, termasuk joserobjr, LoboMetalurgico, MagicDroidX, kvetinac97 dan xtypr.

| Sumber di bawah `org/powernukkitx` | Aturan |
|---|---|
| `item/ItemTool.java`, `block/BlockOre.java`, kelas `Block*Ore` dan `utils/random/NukkitRandom.java` | Tier pickaxe, material mentah, bonus Fortune, Silk Touch, rentang XP dan kekerasan deepslate |
| `block/BlockRaw.java`, kelas blok mineral, `BlockAncientDebris`, `BlockObsidian`, `BlockCryingObsidian` dan `BlockEnderChest` | Syarat panen, kekerasan dan delapan obsidian dari ender chest |
| `block/BlockLog.java`, `BlockDirt`, `BlockGrassBlock`, `BlockGrassPath` dan `BlockCoarseDirt` | Pengupasan, pengolahan tanah dan botol air |
| `block/BlockCopperBase.java`, `Waxable` dan `Oxidizable` | Wax, pelepasan wax dan pengikisan satu tingkat oksidasi |

Server memakai state Creative yang tersedia di protokol 2259. Arah log mengikuti state bawaan. Transformasi tembaga mencakup blok biasa, cut, chiseled, grate dan bulb. Oksidasi otomatis, redstone pada bulb, hidrasi farmland, pertumbuhan tanaman dan bentuk tabrakan khusus belum disimulasikan. Durasi penambangan memakai perhitungan tick Rust yang sudah ada. Server membuat satu orb untuk total XP sebuah blok dan menolak penggalian jika ruang entitas tidak cukup.

# Acuan prototipe hewan

Implementasi Rust di [mobs.rs](src/bedrock/mobs.rs) dan [mobs/](src/bedrock/mobs/) mengadaptasi aturan hewan dewasa dan anak dari PowerNukkitX, commit [9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876). Ketiga kelas mencantumkan BeYkeRYkt (Nukkit Project) sebagai penulis. Kredit juga untuk kontributor Nukkit dan PowerNukkitX. Lisensi upstream adalah [GNU Lesser General Public License v3](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/LICENSE). Lihat juga [lisensi repo](../LICENSE).

| Acuan | Aturan yang diadaptasi |
|---|---|
| [EntityCow.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityCow.java) | Ukuran, HP, gandum, ember susu, daging dan kulit |
| [EntitySheep.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntitySheep.java) | Ukuran, HP, warna alami, gandum, pencukuran, makan rumput dan drop |
| [EntityPig.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityPig.java) | Ukuran, HP, wortel, kentang, bit, pelana, penunggang dan daging |
| [EntityAnimal.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityAnimal.java) | Makanan, tali dan XP. Kredit MagicDroidX dan kontributor Nukkit |
| [BreedableComponent.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/components/BreedableComponent.java) | Jeda bawaan 60 detik dan sepuluh kombinasi warna wol |
| [AgeableComponent.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/components/AgeableComponent.java) | Durasi tumbuh dan makanan untuk anak |
| [BreedingExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/BreedingExecutor.java) | Pencarian pasangan dan satu induk yang memproses kelahiran |
| [LoveTimeoutExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/LoveTimeoutExecutor.java) | Animasi hati setiap sepuluh tick dan batas waktu |
| [AnimalGrowExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/AnimalGrowExecutor.java) | Transisi anak menjadi dewasa |
| [EatGrassExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/EatGrassExecutor.java) | Animasi makan rumput, perubahan blok dan pertumbuhan wol |

## Navigasi Cow, Sheep dan Pig

[SimpleFlatAStarRouteFinder](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/route/finder/impl/SimpleFlatAStarRouteFinder.java), [WalkingPosEvaluator](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/route/posevaluator/WalkingPosEvaluator.java) dan [WalkController](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/controller/WalkController.java) menjadi acuan untuk [navigasi Rust](src/bedrock/mobs/navigation.rs). Saat jalur langsung tertutup atau menuju jurang, hewan yang mengejar target mencari rute A* dengan maksimal 100 titik yang diperiksa per pencarian. Rute boleh berbelok menjauhi target, naik satu blok dan turun sampai tiga blok. Gerak diagonal memerlukan dua sisi yang bebas pada ketinggian yang sama.

Hewan memeriksa tabrakan lagi saat berjalan. Pagar dan tembok dikenali lewat nama blok di registry Bedrock. Keduanya memakai batas vertikal 1,5 blok dan tidak dipilih sebagai pijakan. Pemeriksaan ruang memperhitungkan ukuran anak dan tinggi penunggang babi. Tes WebRTC `test_fence_navigation` memasang tiga pagar, memancing sapi dengan gandum dan memeriksa posisi dari paket gerak.

## Perbedaan implementasi dan verifikasi

- PowerNukkitX menjadi acuan perilaku. Server memakai kode Rust dan protokol 2259 tanpa JAR. Lihat [petunjuk uji](README.md#prototipe-hewan).
- Simulasi 20 TPS memakai world flat. Spawn kawanan mengandalkan waktu dan rumput terbuka. Belum ada perhitungan cahaya per blok, varian iklim per biome atau varian suara Cow dan Pig. Hewan di luar jarak simulasi berhenti dan tetap tersimpan.
- Pencarian yang mencapai batas bisa berhenti di titik terdekat dan mencoba lagi. Tabrakan horizontal pagar dan tembok memakai lebar satu blok penuh. Bentuk sambungan, gerbang terbuka, slab, tangga dan air belum disimulasikan secara rinci. Tali mendukung pemain, belum mendukung simpul di pagar. Kendali tunggangan mengikuti arah pandang dari server.
- Domba memakai peluang pink 0,164% dengan pengundian dari nol. Di revisi acuan, angka acak mulai dari 1 sehingga cabang pink tidak tercapai. Domba makan selama 40 tick dan dapat mengubah grass block menjadi dirt. Tall grass dan penyebaran rumput belum disimulasikan. Peluang mulai makan serta kecepatan gerak masih pendekatan.
- Anak memakai waktu simulasi aktif. Jika ruang belum cukup untuk tubuh dewasa, pertumbuhan berhenti pada tick terakhir. Pasangan perlu saling dekat tanpa penghalang. Kehamilan tidak disimpan sebagai transaksi terpisah. Bila server restart, pencarian pasangan dimulai lagi selama waktu untuk kawin masih tersisa.
- Survival dan Adventure menukar satu ember kosong dengan susu jika ada tempat. Creative mempertahankan ember kosong. Mencukur domba memakai satu durability gunting di mode dengan persediaan terbatas. Serangan dan Looting memakai sistem combat Rust. Simulasi belum mencakup semua sumber damage lingkungan atau perubahan mob akibat petir.
- Tes Rust mencakup siklus hidup, warna, inventory, tali, pelana, spawn, pertarungan dan penyimpanan. Tes Python memeriksa restart binary serta paket WebRTC untuk kelahiran, pertumbuhan lewat makanan, susu, warna wol dan naik-turun babi. Tampilan, suara, prediksi posisi dan respons sentuhan masih perlu dibandingkan di klien Bedrock asli.
