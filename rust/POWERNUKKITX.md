# Acuan prototipe hewan

Implementasi Rust di [mobs.rs](src/bedrock/mobs.rs) dan [mobs/](src/bedrock/mobs/) mengadaptasi sebagian aturan hewan dewasa dari PowerNukkitX, commit [9ac06e126](https://github.com/PowerNukkitX/PowerNukkitX/tree/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876). Ketiga kelas mencantumkan BeYkeRYkt (Nukkit Project) sebagai penulis. Kredit juga untuk kontributor Nukkit dan PowerNukkitX. Lisensi upstream adalah [GNU Lesser General Public License v3](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/LICENSE). Lihat juga [lisensi repo](../LICENSE).

| Acuan | Aturan yang diadaptasi |
|---|---|
| [EntityCow.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityCow.java) | Ukuran, HP, gandum, ember susu, daging dan kulit |
| [EntitySheep.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntitySheep.java) | Ukuran, HP, warna alami, gandum, pencukuran, makan rumput dan drop |
| [EntityPig.java](https://github.com/PowerNukkitX/PowerNukkitX/blob/9ac06e126a6d6d3788d0ec25e3d76aa34abf4876/src/main/java/org/powernukkitx/entity/passive/EntityPig.java) | Ukuran, HP, wortel, kentang, bit dan daging |

## Perbedaan implementasi

- Ketiga jenis memakai simulasi Rust bersama di server 20 TPS. Gerak, gravitasi, tabrakan, prioritas kabur, mengikuti makanan dan jalan acak disederhanakan untuk world flat. Hewan bisa berhenti di depan tembok.
- Domba memakai peluang pink 0,164% dengan pengundian dari nol. Di revisi acuan, angka acak mulai dari 1 sehingga cabang pink tidak tercapai. Domba yang dicukur bisa menumbuhkan wol lagi setelah makan rumput selama 40 tick. Rumput tidak diubah menjadi tanah.
- Survival dan Adventure menukar satu ember kosong dengan susu jika ada tempat. Creative mempertahankan ember kosong. Memotong wol memakai satu durability gunting di mode dengan persediaan terbatas.
- Serangan mematikan dengan Fire Aspect menghasilkan daging matang. Pembakaran berkelanjutan dan Looting pada hewan belum diimplementasikan.
- Registrasi, perintah, validasi, transaksi inventory, pelacakan chunk dan paket protokol 2259 memakai kode Rust Axolotl-RS. Server tidak memuat Java atau JAR PowerNukkitX.
