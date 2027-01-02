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

## Cakupan katalog dan simulasi

Sumber adaptasi tetap [PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/block) (LGPL-3.0). Kredit untuk para penulis Nukkit dan PowerNukkitX pada kelas terkait. Protokol, resep dan nama state berasal dari [BedrockData f02aa5b](https://github.com/axolotl-pm/BedrockData/tree/f02aa5bd4d07417e04e51f51ab0f21a7b6785263) (CC0). Runtime hanya memerlukan binary Rust.

| Acuan | Implementasi Rust |
|---|---|
| `registry/BlockRegistry.java`, `BlockID`, `BlockDefinition`, kelas induk dan builder | [Generator](tools/pnx_blocks.py) membaca 1.242 definisi. Kolom tabel berisi hardness dalam satuan 0,01, jenis alat, tier minimum, izin panen dengan tangan dan dukungan Silk Touch. Definisi mencakup state internal yang tidak bisa dipasang langsung. |
| `BlockGravel`, `BlockClay`, `BlockWeb`, `BlockSnow`, `BlockLeaves`, `BlockMelonBlock`, `BlockGlowstone`, `BlockSeaLantern`, `BlockBookshelf`, `BlockAmethystCluster` dan kelas tanaman | [Aturan hasil tambang](src/bedrock/mining/catalog.rs) mengatur jenis dan jumlah drop, alat, shears dan enchantment. Peluang baru diundi saat penggalian selesai. |
| `BlockComposter.registerDefaults`, `BlockCauldron`, `BlockSponge`, `BlockConcretePowder`, `BlockCake`, `BlockPumpkin`, `BlockCandle`, `BlockCampfire` dan `item/ItemSpawnEgg` | [Aktivasi](src/bedrock/block_use/active.rs) mencakup 114 aturan peluang kompos, pengisian wadah, interaksi alat dan tiga telur hewan. Perubahan banyak posisi divalidasi sebelum ditulis. |
| `BlockDoor`, `BlockTrapdoor`, `CommonPropertyMap` dan `level/Sound` | Arah pintu dikodekan sesuai `CommonProperties::doorProperties` di Axolotl-PM. Arah trapdoor berlawanan dengan arah pemain. Suara memakai `PlaySoundPacket`. |
| `BlockLiquid`, `BlockFlowingWater` dan `BlockFlowingLava` | [Aliran](src/bedrock/fluids.rs) memakai nilai `liquid_depth`, pencarian jalur turun terbatas, pembentukan sumber air dan pendinginan lava. |
| `item/ItemBoat`, `entity/item/EntityBoat` dan `entity/Entity` | [Perahu](src/bedrock/actors/boats.rs) mendukung varian kayu, rakit, dua kursi dan dayung. Server memeriksa permukaan air di sepanjang lambung. [Paket aktor](src/bedrock/actors/network.rs) membawa properti daya apung dan mengoreksi posisi saat penumpang diam. |
| `item/ItemChestBoat`, `entity/item/EntityChestBoat` dan `inventory/ChestBoatInventory` | [Chest boat dan rakit](src/bedrock/inventory/containers/boats.rs) memakai satu kursi, 27 slot bersama dan jendela yang terikat pada ID aktor. Konten disimpan bersama kendaraan. |
| `BlockTnt`, `entity/item/EntityTnt` dan `level/Explosion` | [Ledakan](src/bedrock/actors/explosions.rs) memakai 1.352 sinar, kekuatan 4, sumbu pendek untuk reaksi berantai dan tiga titik sampel per target. `tools/registries.py` menghasilkan `resistance.zlib` dari `blastResistance` di BedrockData yang sudah dinormalisasi. |
| `BlockButton.place`, `BlockLever.place` dan `LeverDirection.forFacings` | [Orientasi tombol dan tuas](src/bedrock/states.rs) mengikuti sisi yang diketuk dan sumbu pandang pemain. |
| `BlockUndyedShulkerBox.toItem` dan `BlockUndyedShulkerBox.place` | [Shulker](src/bedrock/inventory/containers.rs) membawa daftar `Items` beserta posisi tiap item. Server menyimpan isi dari inventory yang sudah divalidasi. |
| `BlockChest.findPair`, `BlockEntityChest`, `DoubleChestInventory` dan `BlockTrappedChest.getWeakPower` | [Pasangan chest](src/bedrock/inventory/containers/chests.rs) menggunakan dua penyimpanan 27 slot, tag pasangan pada chunk dan jumlah pemain yang membuka trapped chest. |
| `StonecutterInventory`, `SmithingInventory`, `GrindstoneInventory` dan `inventory/request/CraftGrindstoneActionProcessor` | [Workstation](src/bedrock/inventory/stations.rs) memakai slot UI per pemain. [Transaksi resep](src/bedrock/inventory/crafting.rs) memeriksa bahan dan hasil. Grindstone mempertahankan kutukan dan memberikan XP berdasarkan enchantment yang bisa dilepas. |
| `registry/FuelRegistry`, `BlockEntityFurnace`, `BlockEntityBrewingStand` dan `BlockEntityHopper` | [Mesin](src/bedrock/inventory/containers/machines.rs) memakai durasi bahan bakar yang diekstrak oleh `pnx_blocks.py`. Resep ramuan menggunakan metadata BedrockData. Resep dan XP peleburan dipetakan di Rust. Pembulatan XP mengikuti `BlockEntityFurnace.calculateXpDrop`. [Pengambilan item](src/bedrock/drops.rs) oleh hopper dibatasi kapasitas slot. |
| `BlockRedstoneWire`, `BlockRedstoneRepeater`, `BlockRedstoneTorch`, `TorchFacingDirection` dan `BlockCopperBulb` | [Rangkaian](src/bedrock/simulation/automation.rs) mengantrekan pembaruan lokal, menghubungkan debu antarlevel dan memeriksa ulang state sebelum menulis. |
| `BlockObserver`, `BlockRedstoneComparator` dan `BlockDaylightDetector` | Observer memeriksa perubahan di satu sisi. Comparator menghitung kekuatan sinyal berdasarkan isi wadah dan masukan samping. Sensor cahaya menggunakan pendekatan jam dunia dan ruang terbuka. |
| `BlockPistonBase` dan `BlockPistonArmCollision` | [Piston](src/bedrock/simulation/pistons.rs) memvalidasi seluruh deretan sebelum memindahkan blok. Batas dorong 12 blok dengan satu tarikan sticky piston. |
| `dispenser/TNTDispenseBehavior` dan `BlockTnt.onProjectileHit` | [Dispenser dan panah terbakar](src/bedrock/actors/projectiles.rs) memicu TNT di server. |
| `BlockFire`, `BlockFallable`, `BlockCactus` dan `BlockReeds` | [Fisika](src/bedrock/simulation/physics.rs) menggunakan perpindahan per sel dan data flammability BedrockData. |
| `ItemBow`, `EntityEgg`, `EntitySnowball` dan `EntityEnderPearl` | [Proyektil](src/bedrock/actors/projectiles.rs) memeriksa lintasan dengan interval maksimum 1/8 blok. Tembakan tidak dipulihkan dari disk. |
| `EntityChicken`, `EntityZombie`, `EntityHusk`, `EntitySpider`, `NearestTargetEntitySensor` dan `MeleeAttackExecutor` | [Mob](src/bedrock/mobs.rs) berbagi navigasi. [Target dan serangan](src/bedrock/mobs/hostile.rs) memeriksa mode, jarak dan penghalang. |
| `BlockCrops`, `BlockFarmland`, `BlockSweetBerryBush`, `BlockNetherWart`, `BlockButton` dan `Oxidizable` | [Simulasi](src/bedrock/simulation.rs) memproses maksimal 64 pembaruan per tick. Tanaman, kelembapan dan oksidasi aktif di sekitar pemain dalam jarak horizontal 64 blok per sumbu. Tombol lepas setelah 20 atau 30 tick. Jadwal dibentuk kembali dari state chunk saat restart. |
| `BlockStairs`, `BlockSlab`, `BlockLog`, `BlockDoor`, `BlockFenceGate` dan `BlockTrapdoor` | [State protokol](src/bedrock/states.rs) membedakan state di dunia dari item yang kembali ke inventory. Pintu memakai dua posisi. Pengupasan mempertahankan sumbu kayu. |

Regenerasi dengan kedua checkout pada revisi di atas

```sh
python3 rust/tools/pnx_blocks.py /path/to/PowerNukkitX
python3 rust/tools/registries.py /path/to/BedrockData
```

### Batas implementasi

- Tes menyapu 1.206 state blok inventory. Sebanyak 1.204 punya aturan penggalian Survival. Bedrock dan end portal frame dikecualikan. Angka ini mengukur kemampuan menggali. Perilaku khusus setiap kelas Java masih perlu diperluas. Blok Education dan varian wool atau concrete tanpa kelas PNX memakai pendekatan berdasarkan bahan. Drop standar mengembalikan item asal kecuali ada aturan khusus.
- Resep crafting memakai satu hasil konkret tanpa sisa wadah, NBT khusus atau varian metadata. ID 2.259 resep crafting tetap. Generator menambahkan 385 resep stonecutter dan 12 upgrade smithing sesudahnya. Furnace dan brewing memakai transaksi terpisah. Armor trim, enchanting table dan anvil belum tersedia.
- Oksidasi menggunakan perbandingan tetangga hingga jarak Manhattan empat. Interval acak, cahaya tanaman dan laju pertumbuhan masih pendekatan. Belum ada waterlogging, entitas falling block, animasi piston, tarikan kelompok slime dan honey, bentuk tabrakan lengkap atau sudut tangga otomatis.
- Belum ada crossbow, lemparan trident oleh pemain, kendaraan selain perahu dan rakit dengan atau tanpa chest, portal lintas dimensi, seluruh mob untuk spawn egg, editor sign, metadata khusus semua item atau seluruh efek enchantment. Hanya blok yang didukung yang dapat diaktifkan. Lihat [petunjuk uji](README.md) dan uji tampilan di klien Bedrock.

# Acuan prototipe hewan

Implementasi Rust di [mobs.rs](src/bedrock/mobs.rs) dan [mobs/](src/bedrock/mobs/) mengadaptasi aturan hewan dewasa dan anak dari PowerNukkitX, commit [9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876). Ketiga kelas mencantumkan BeYkeRYkt (Nukkit Project) sebagai penulis. Kredit juga untuk kontributor Nukkit dan PowerNukkitX. Lisensi upstream adalah [GNU Lesser General Public License v3](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/LICENSE). Lihat juga [lisensi repo](../LICENSE).

| Acuan | Aturan yang diadaptasi |
|---|---|
| [EntityCow.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityCow.java) | Ukuran, HP, gandum, ember susu, daging dan kulit |
| [EntitySheep.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntitySheep.java) | Ukuran, HP, warna alami, gandum, pencukuran, makan rumput dan drop |
| [EntityPig.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityPig.java) | Ukuran, HP, wortel, kentang, bit, pelana, penunggang dan daging. [Posisi duduk](src/bedrock/mobs/riding.rs) mengikuti `Entity.getSeatOffsetFor` dan `Entity.getMountedOffset` dengan tinggi mata pemain saat duduk. |
| [EntityAnimal.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityAnimal.java) | Makanan, tali dan XP. Kredit MagicDroidX dan kontributor Nukkit |
| [BreedableComponent.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/components/BreedableComponent.java) | Jeda bawaan 60 detik dan sepuluh kombinasi warna wol |
| [AgeableComponent.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/components/AgeableComponent.java) | Durasi tumbuh dan makanan untuk anak |
| [BreedingExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/BreedingExecutor.java) | Pencarian pasangan dan satu induk yang memproses kelahiran |
| [LoveTimeoutExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/LoveTimeoutExecutor.java) | Animasi hati setiap sepuluh tick dan batas waktu |
| [AnimalGrowExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/AnimalGrowExecutor.java) | Transisi anak menjadi dewasa |
| [EatGrassExecutor.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/executor/EatGrassExecutor.java) | Animasi makan rumput, perubahan blok dan pertumbuhan wol |

## Navigasi Cow, Sheep dan Pig

[SimpleFlatAStarRouteFinder](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/route/finder/impl/SimpleFlatAStarRouteFinder.java), [WalkingPosEvaluator](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/route/posevaluator/WalkingPosEvaluator.java) dan [WalkController](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/ai/controller/WalkController.java) menjadi acuan untuk [navigasi Rust](src/bedrock/mobs/navigation.rs). Saat jalur langsung tertutup atau menuju jurang, hewan yang mengejar target mencari rute A* dengan maksimal 100 titik yang diperiksa per pencarian. Rute boleh berbelok menjauhi target, naik satu blok dan turun sampai tiga blok. Gerak diagonal memerlukan dua sisi yang bebas pada ketinggian yang sama.

[Pemeriksaan tabrakan](src/bedrock/mobs/collision.rs) memakai dua palet protokol 2259 agar varian arah torch, umur tanaman dan bagian atas bunga tinggi ikut terdeteksi. Navigasi, pemeriksaan ruang, spawn dan proyektil memakai klasifikasi yang sama. Cairan bisa dimasuki tetapi tidak menjadi lantai untuk rute berjalan. Gerbang terbuka memakai properti `open_bit`.

Hewan memeriksa tabrakan lagi saat berjalan. Pagar dan tembok dikenali lewat nama blok di registry Bedrock. Keduanya memakai batas vertikal 1,5 blok dan tidak dipilih sebagai pijakan. Pemeriksaan ruang memperhitungkan ukuran anak dan tinggi penunggang babi. Tes WebRTC `test_fence_navigation` memasang tiga pagar, memancing sapi dengan gandum dan memeriksa posisi dari paket gerak.

## Gerak dan knockback hewan pasif

[Pengendali gerak Rust](src/bedrock/mobs/locomotion.rs) untuk sapi, babi, ayam dan domba mengadaptasi [PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx) oleh kontributor Nukkit dan PowerNukkitX, termasuk MagicDroidX (LGPL-3.0).

- `entity/ai/controller/WalkController`, `LookController`, `entity/ai/executor/FlatRandomRoamExecutor` dan kelas `entity/passive/EntityCow`, `EntityPig`, `EntityChicken`, `EntitySheep` menjadi acuan untuk berjalan, mengarahkan kepala ke target, dan membatasi laju turun ayam. Port Rust membatasi putaran badan hingga 30° per tick, mengubah kecepatan secara bertahap dan memeriksa makanan selama berjalan. Angka interpolasi dan durasi jelajah disesuaikan untuk simulasi Rust.
- `network/process/handler/InventoryTransactionHandler`, `entity/EntityLiving.knockBack`, `EntityPhysical`, `item/enchantment/EnchantmentKnockback` dan `bow/EnchantmentBowKnockback` menjadi acuan untuk impuls. Kekuatan dasar 0,30 ditambah 0,09 saat pemain berlari dan 0,50 per tingkat Knockback atau Punch. Setengah gerak sebelumnya dipertahankan dan kecepatan vertikal dibatasi 0,40 blok per tick.
- Saat bermain, koneksi membaca posisi sesudah simulasi dunia selesai. Koneksi yang tertinggal mengambil posisi terbaru. Server mengirim kecepatan berjalan saat mulai, berbelok, berubah kecepatan dan berhenti. Suara langkah atau renang mengikuti jarak yang benar-benar ditempuh.
- Untuk serangan yang tidak mematikan, server mengirim `SetActorMotion` sekali per pukulan lalu memperbarui posisi. Dorongan mengikuti arah pukulan atau lintasan panah. Simulasi memeriksa tabrakan per sumbu setiap maksimal ⅛ blok. Hambatan udara dan tanah memakai nilai umum, tanpa perbedaan permukaan khusus seperti es. Belum ada pembandingan visual dengan klien Bedrock fisik.

## Cairan dan monster

Acuan bagian ini adalah [PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx) oleh kontributor Nukkit dan PowerNukkitX (LGPL-3.0).

- [Gerak dalam cairan](src/bedrock/mobs/liquid.rs) mengadaptasi `entity/EntityPhysical`, `entity/ai/controller/FluctuateController`, `WalkController` dan `block/BlockLiquid.getFlowVector`. Rust memakai tinggi cairan, kotak tabrakan dan posisi mata. Kecepatan apung dan pencarian tepi dalam enam blok merupakan pendekatan. Monster memakai pengendali gerak dan knockback yang sama dengan hewan.
- [AI monster](src/bedrock/mobs/hostile.rs) mengacu pada `entity/mob/EntitySkeleton`, `EntityStray`, `EntityCaveSpider`, `EntityDrowned`, `EntityCreeper` dan `entity/ai/executor/BowShootExecutor`, `TridentThrowExecutor`, `EntityExplosionExecutor`. Skeleton, Stray dan Drowned bersenjata trisula memakai `TARGET_EID` dan `FACING_TARGET_TO_RANGE_ATTACK` selama 20 tick. Saat pandangan terhalang atau target berubah, waktu membidik diulang. Tes WebRTC `test_skeleton_draw` memeriksa paket membidik, pelepasan, panah dan suara busur. Tes ini tidak memeriksa hasil render atau audio dari perangkat. Server Rust memproses proyektil dan ledakan setelah melepas kunci daftar mob. Jika ada listener blok, ledakan Creeper tidak merusak blok karena tidak ada pemain yang bisa mewakili pemeriksaan izin.
- Tes WebRTC `test_mob_fluids` memakai ember air dan lava lalu memeriksa posisi, status pijakan dan damage babi. Tes Rust juga memeriksa arus, tenggelam, jalan keluar dari air, dorongan, efek serangan dan ledakan.

## Perbandingan dengan Bedrock 1.26.70.3

[Pengukuran BDS](tests/bedrock_mobs_1_26_70_3.jsonl) mencakup HP dasar, lebar, tinggi dan atribut gerak 12 mob dewasa serta tujuh varian anak. Tes `bedrock_12670` membandingkan keempat angka untuk setiap baris. Atribut gerak adalah input AI. Jarak tempuh per tick dipengaruhi putaran, lintasan, tabrakan dan cairan.

- [Definisi resmi Mojang](https://github.com/Mojang/bedrock-samples/tree/v1.26.70.3/behavior_pack) di `entities` dan `spawn_rules` menjadi acuan sensor target, serangan, transformasi, bobot kelompok, ukuran dan varian. Peluang loot mengacu pada tabel BDS sesuai versi.
- Di PowerNukkitX, `entity/ai/controller/ClimbController` menjadi acuan gerak vertikal Spider dan Cave Spider. `entity/data/property/EntityProperty` menjadi acuan pengiriman properti iklim dan suara Cow, Pig dan Chicken. `blockentity/BlockEntityMobSpawner` menjadi acuan radius, empat percobaan per siklus dan jeda 200–800 tick.
- [Panduan pengukuran](tests/mob_probe/README.md) menjelaskan cara mengulangi pengujian dengan world BDS terpisah. Server Rust tidak memerlukan BDS untuk menjalankan AI.

## Perbedaan implementasi dan verifikasi

- PowerNukkitX menjadi acuan perilaku. Server memakai kode Rust dan protokol 2259 tanpa JAR. Lihat [petunjuk uji](README.md#prototipe-hewan).
- Tes gerak memakai world flat pada 20 TPS. Spawn memakai waktu, permukaan, sebagian aturan biome dan cahaya blok dalam tujuh langkah. Pembacaan biome mendukung terrain Normal dan snapshot PNX. Pencarian gua, cahaya langit, cuaca, batas populasi dan kesulitan regional masih pendekatan. Spawner yang diatur dengan telur disimpan di file mob. Data spawner bawaan struktur impor belum dibaca. Hewan di luar jarak simulasi berhenti dan tetap tersimpan.
- Pencarian yang mencapai batas bisa berhenti di titik terdekat dan mencoba lagi. Tabrakan horizontal pagar dan tembok memakai lebar satu blok penuh. Bentuk sambungan, slab dan tangga belum disimulasikan secara rinci. Tali mendukung pemain, belum mendukung simpul di pagar. Kendali tunggangan mengikuti arah pandang dari server.
- Domba memakai peluang pink 0,164% dengan pengundian dari nol. Di revisi acuan, angka acak mulai dari 1 sehingga cabang pink tidak tercapai. Domba makan selama 36 tick dan dapat menghabiskan rumput pendek atau mengubah grass block menjadi dirt. Penyebaran rumput belum disimulasikan. Peluang mulai makan serta kecepatan gerak masih pendekatan.
- Anak memakai waktu simulasi aktif. Jika ruang belum cukup untuk tubuh dewasa, pertumbuhan berhenti pada tick terakhir. Pasangan perlu saling dekat tanpa penghalang. Kehamilan tidak disimpan sebagai transaksi terpisah. Bila server restart, pencarian pasangan dimulai lagi selama waktu untuk kawin masih tersisa.
- Survival dan Adventure menukar satu ember kosong dengan susu jika ada tempat. Creative mempertahankan ember kosong. Mencukur domba memakai satu durability gunting di mode dengan persediaan terbatas. Serangan dan Looting memakai sistem combat Rust. Simulasi belum mencakup semua sumber damage lingkungan atau perubahan mob akibat petir.
- Belum ada jockey, pengambilan perlengkapan dari tanah, semua enchantment acak, penghancuran pintu oleh Zombie atau transformasi ke jenis di luar 12 mob. Lintasan, variasi serangan, drop langka dan tampilan klien masih perlu pengujian pembanding.
- Tes Rust mencakup siklus hidup, warna, inventory, tali, pelana, spawn, pertarungan dan penyimpanan. Tes Python memeriksa restart binary serta paket WebRTC untuk kelahiran, pertumbuhan lewat makanan, susu, warna wol dan naik-turun babi. Tampilan, suara, prediksi posisi dan respons sentuhan masih perlu dibandingkan di klien Bedrock asli.

# Generator Normal

[Implementasi Rust](src/bedrock/terrain/normal.rs) mengadaptasi [PowerNukkitX 9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/level/generator) di bawah [LGPL-3.0](../LICENSE). Kredit untuk para kontributor PowerNukkitX dan Nukkit, termasuk Buddelbubi, Curse, Angelic47 dan SeedFinding Project.

* `noise.rs` mengadaptasi `utils/random/Xoroshiro128`, sampler Perlin dan NormalNoise di `noise/minecraft`, serta `densityfunction/DensityBase3dNoise`.
* `climate.rs` menggunakan urutan noise `NormalObjectHolder`, kurva offset, factor dan jaggedness, perhitungan `DensitySlopedCheese`, `OverworldBiomePicker` dan koreksi kedalaman `OverworldBiomeResult`.
* Normal v2 di [overworld.rs](src/bedrock/terrain/normal/overworld.rs) memakai kisi 4×8×4 dari Y −64 hingga 320. Biome dipilih per kolom dengan penyesuaian kedalaman. Pass permukaan mengikuti NormalSurfaceDataStage dan NormalSurfaceOverwriteStage termasuk pita terakota, rawa dan gunung es.
* `caves.rs` dan `aquifer.rs` mengadaptasi OverworldCavesDensity, OreVeinifier dan perhitungan tekanan fluida. `random.rs` membedakan inisialisasi MT19937 BedrockRandom dan NukkitRandom. Tes membandingkan sampel kepadatan gua, bilangan acak dan kandidat village dengan hasil Java pada revisi acuan.
* `features.rs` menggunakan 30 aturan bijih hasil ekstraksi dari kelas turunan OreGeneratorFeature. `features/decoration.rs` mengadaptasi CountGenerateFeature, WaterlilyFeature, ReedsFeature, DesertCactusFeature, ScatterPlainsFlowerFeature dan sejumlah tanaman lain. Sebagian fitur dibatasi pada chunk lokal agar tidak bergantung pada urutan eksplorasi.
* `structures.rs` memakai aturan sebaran, pemeriksaan biome dan seed kandidat PNX. `structures/pieces.rs` membangun village, sumur, piramida, kuil, igloo, gubuk, pos, mansion, reruntuhan, kapal, monumen, portal rusak, fosil, harta terpendam, tambang, stronghold, trial chambers dan ancient city dengan geometri prosedural buatan proyek ini. Rancangan yang melintasi batas chunk dihitung dari titik asal yang sama.
* `loot.rs` memakai pool berbobot dari RandomizableContainer dan VillageChestLoot. Seed peti berasal dari posisi dan seed world. Tabel yang diekstrak mencakup juga wadah yang belum ditempatkan. Entri yang membutuhkan metadata khusus atau enchantment yang belum didukung bisa menghasilkan slot kosong. Posisi peti yang sudah dijarah tetap disimpan saat blok dihancurkan.

## Desa native Rust

Normal v3 memakai [jigsaw.rs](src/bedrock/terrain/normal/jigsaw.rs) dan [registry.rs](src/bedrock/terrain/normal/jigsaw/registry.rs). Keduanya mengadaptasi `StructureRegistry`, `PNXStructure`, `VillagePopulator`, `JigsawStructure`, `VillageStructure`, `StructureRotationUtil` dan `LegacyBlockStateHashes` dari revisi PNX di atas. Server membaca data lokal dan menghasilkan chunk sesuai permintaan. Tidak ada proses Java atau Python saat bermain.

Dengan binary yang berisi template, jalankan `./axolotl-rs` untuk membuat world normal baru. Server melaporkan `Using embedded structures.nbt` saat memakai salinan di dalam binary.

* **Build lokal.** Letakkan registry PNX yang boleh kamu gunakan di `rust/assets/structures.nbt` sebelum `cargo build --release --locked`. Cargo mendeteksi penambahan, perubahan dan penghapusan file. Git mengabaikan file ini. Binary hasil build memuat seluruh data file sehingga pembagian binary juga perlu mengikuti izin penggunaan data.
* **Format.** Gunakan GZIP NBT big-endian dengan cabang `village/.../object`, ukuran, palet hash, indeks blok dan konektor jigsaw. File `.mcstructure` tunggal dan folder LevelDB memakai format lain.
* **Pemilihan.** Saat membuat world normal, server memprioritaskan `structures.nbt` di direktori kerja, lalu data di dalam binary. Jika keduanya tidak ada, mode normal membuat v2 dan mode `pnx-native` berhenti. Template rusak atau hash tidak dikenal menghasilkan error. Registry parsial bisa membuat desa atau bagian desa tidak muncul.
* **Restart.** World v3 memakai salinan di `worlds/<level-name>/structures.nbt` dan memeriksa SHA-256 di `level.dat`. Perubahan binary maupun file di direktori kerja tidak mengubah world lama. Cadangkan seluruh folder world.

Tabel build berisi 71 pool berbobot untuk plains, desert, savanna, snowy dan taiga serta pemetaan hash dan rotasi state protokol 2259. Tabel tidak berisi bentuk bangunan. Generator memakai aturan pemilihan, prioritas sambungan, empat rotasi, kedalaman tujuh, penyesuaian jalan per kolom dan loot peti. Perakitan dibatasi 512 bagian dan 250.000 percobaan rotasi per desa. Cache menyimpan maksimal 32 denah dan 128 peta tinggi tambahan. Batas berkas 32 MiB terkompresi, 128 MiB setelah dekompresi, dimensi bagian 64 per sumbu dan 256 konektor per bagian.

Tes `cargo test --locked jigsaw` memakai template sintetis. Untuk uji dua kali join dengan registry lokal dan binary release, jalankan `AXOLOTL_STRUCTURES_NBT=/path/to/structures.nbt python3 rust/tests/webrtc_interop.py -v Interop.test_native_villages` dengan dependensi tes WebRTC.

## Batas kompatibilitas

Generator belum identik per blok dengan PNX. Tinggi lokasi struktur, pemilihan material, distribusi vegetasi dan sebagian urutan acak masih berbeda. Geometri belum mengikuti semua aturan sambungan jigsaw. Penghuni, perangkap, mekanisme ruang dan pencahayaan struktur belum lengkap. Normal v3 membaca template desa dari file lokal. Adaptasi lereng, sambungan pada permukaan bertingkat dan rotasi sejumlah state belum setara dengan PNX. Struktur selain desa masih memakai implementasi v2. Seed yang sama di PNX dan Axolotl-Rs bisa memberi hasil berbeda.

World normal hanya menyimpan perubahan terhadap terrain dasar. Pertahankan versi generator dan data asli untuk tiap world. Perubahan yang menggeser blok dasar pada world tersimpan memerlukan versi generator baru atau migrasi. File penanda dan versi di `level.dat` diperiksa saat membuka world.

## Regenerasi tabel

Gunakan checkout Git PowerNukkitX yang memuat revisi di atas. Skrip pertama menjalankan metode Java dari revisi terkunci dengan Java 21. Dua skrip lainnya membaca source Java. Server Rust memakai hasil di `protocol/2259/` tanpa Java.

```sh
python3 rust/tools/pnx_world.py /path/to/PowerNukkitX
python3 rust/tools/pnx_ores.py /path/to/PowerNukkitX
python3 rust/tools/pnx_loot.py /path/to/PowerNukkitX
python3 rust/tools/pnx_jigsaw.py /path/to/PowerNukkitX
```
## Memakai terrain dan bangunan asli PNX

Pilih `level-type=pnx` untuk membaca **hasil generator PowerNukkitX**. [PNXStructureParser](https://github.com/PowerNukkitX/PNXStructureParser) membuat data template. PNX memuatnya lewat `StructureRegistry` dan menentukan potongan jigsaw, rotasi, material, jalan, pondasi serta posisi blok. Axolotl-Rs membaca blok akhir dari world PNX yang sudah disimpan. File `structures.nbt` saja tidak berisi hasil penempatan di suatu seed.

1. Siapkan Overworld di instalasi PNX milikmu. Kunjungi wilayah yang ingin dipakai atau gunakan helper di bawah. Jalankan `stop` dan tunggu PNX keluar.
2. Salin folder world yang berisi `level.dat` dan `db/CURRENT` ke VPS. Jangan arahkan `level-name` ke folder tersebut.
3. Hentikan Axolotl-Rs. Cadangkan world dan profil. Pilih nama tujuan yang belum ada di `worlds/`. Sesuaikan `pnx-source` di `server.properties`.

```properties
level-type=pnx
level-name=overworld-pnx
pnx-source=/home/ubuntu/pnx-world
```

4. Jalankan `./axolotl-rs`. Periksa pesan `PNX Overworld loaded` untuk jumlah chunk, seed, dan spawn. Bandingkan koordinat bangunan dengan world sumber. Seed mengikuti `level.dat` PNX. Koordinat contoh Normal v2 tidak berlaku di mode ini.

Path relatif dihitung dari direktori kerja. Default `pnx-source` ialah `pnx-world`. Saat impor pertama, Rust menyalin database ke direktori sementara untuk pemulihan jurnal, membaca chunk Overworld dengan status DONE, lalu menyimpan `pnx-overworld.zlib` di world baru. Sisakan ruang untuk salinan database. Sesudah impor berhasil, restart memakai snapshot dan perubahan pemain di LevelDB Axolotl-Rs. Simpan seluruh folder tujuan termasuk penanda tersembunyi saat membuat cadangan. World sumber bisa dipindahkan. Server tidak menyinkronkan perubahan dari PNX secara langsung.

**Batas wilayah.** Hanya chunk yang selesai dibuat PNX yang bisa dimainkan. Ada batas tak terlihat di luar area itu. Untuk wilayah lebih luas, buat lebih banyak chunk di PNX dan impor ke nama baru. Perubahan pemain di snapshot lama tidak digabung otomatis. Batas snapshot saat ini 256 MiB sebelum kompresi, di luar salinan DB sementara. Mulai dengan radius kecil di VPS 2 GB.

**Kompatibilitas.** Segment blok versi 9, kedua lapisan blok, arah dan properti blok serta biome tiga dimensi dibaca dari penyimpanan PNX. State yang tidak ada di protokol 2259 membatalkan impor. Chest, barrel dan shulker dapat memuat item biasa. Sebagian data block entity, item khusus, isi bersarang, enchantment dan metadata khusus hanya tersimpan dalam snapshot mentah. Mob, profil, jadwal tick, dimensi lain dan simulasi PNX tidak diimpor. Simulasi setelah impor mengikuti Axolotl-Rs.

**World lama.** Sebelumnya `pnx` merupakan alias `normal`. Bila world lama sudah dibuat oleh generator Rust, gunakan `level-type=normal` untuk membukanya. Mode `pnx` menolak nama world Rust yang sudah ada agar tidak menampilkan bangunan prosedural sebagai hasil PNX.

### Helper opsional untuk menyiapkan chunk

Lewati langkah ini bila wilayah sudah siap. Gunakan salinan instalasi PNX dengan world yang ingin disiapkan sebagai Overworld default. Helper memakai API 3.0.8 dari revisi acuan di atas. Build dari root Axolotl-Rs dengan JDK 21 dan berkas PNX milikmu.

```sh
sh rust/tools/pnx/build.sh '/path/to/pnx/PowerNukkitX.jar:/path/to/pnx/libs/*'
```

Tempatkan `AxolotlPrepare.jar` di `plugins/` milik PNX. Tambahkan `-Daxolotl.pnx.radius=8` sebelum `-jar` pada command Java PNX yang biasa digunakan. Tanpa opsi ini helper tidak melakukan apa pun. Radius 8 berarti 17 × 17 chunk di sekitar spawn, radius yang diterima 0 hingga 24. PNX bisa menghasilkan tetangga tambahan untuk menyelesaikan populasi. Helper meminta satu chunk pada satu waktu lewat `Level.generateChunk(x, z, true)`, memeriksa `isChunkPopulated`, lalu memanggil `save(true)`. Setelah muncul `Overworld saved`, jalankan `stop`, tunggu proses berhenti, lalu impor seperti langkah di atas. Hapus opsi JVM setelah selesai. Server Rust tidak memerlukan Java.

### Pengujian

`cargo test --locked storage::pnx` menguji data sintetis dengan dua lapisan, koordinat negatif, properti blok, isi peti, perubahan setelah restart, verifikasi snapshot dan penolakan state asing. Untuk uji join pada salinan world PNX yang sudah berhenti, build rilis dan jalankan dari root repo dengan aiortc 1.14.

```sh
AXOLOTL_PNX_TEST_WORLD=/path/to/world python3 rust/tests/webrtc_interop.py -v Interop.test_pnx_snapshot
```

Implementasi format mengacu pada `LevelDBChunkSerializer`, `LevelDBKeyUtil`, `Palette`, `LevelDBProvider` dan `ChunkFinalizationState` PowerNukkitX. Tabel tambahan `pnx_states.zlib` dihasilkan dari BedrockData CC0 oleh `rust/tools/registries.py`. Template dan world PNX tidak didistribusikan bersama server.
