# Mengukur mob di Bedrock Dedicated Server 1.26.70.3

Gunakan world uji kosong dan simpan log console. Pack ini memunculkan mob sementara di dekat koordinat 0, 240, 0. Script menghapus setiap mob buatannya setelah pengukuran. Bedrock Dedicated Server dan world uji tidak termasuk dalam repo.

1. Salin direktori ini ke `behavior_packs/mob_probe` di BDS. Aktifkan pack di `worlds/<nama>/world_behavior_packs.json` dengan entri berikut.

   ```json
   [{"pack_id":"f680f056-bc19-43eb-a967-294e46421056","version":[1,0,0]}]
   ```

2. Aktifkan cheats, gunakan difficulty Normal dan mulai BDS. Jalankan perintah berikut di console. Tunggu sampai area dimuat sebelum menjalankan perintah terakhir.

   ```text
   time set midnight
   gamerule domobspawning false
   tickingarea add circle 0 240 0 2 mobcheck true
   scriptevent axolotl:measure_mobs verify
   ```

3. Setiap baris dengan penanda `MOBREF` memuat satu objek JSON. Simpan hasil satu kali pengukuran dalam file terpisah. Bandingkan dari direktori `rust`.

   ```sh
   sed -n 's/^.*MOBREF //p' /tmp/bedrock.log | tr -d '\r' | LC_ALL=C sort > /tmp/measured.jsonl
   diff -u tests/bedrock_mobs_1_26_70_3.jsonl /tmp/measured.jsonl
   cargo test bedrock_12670
   ```

Hasilnya 19 baris unik. Script membaca HP, atribut gerak dan dua kali setengah ukuran kotak tabrakan empat tick setelah spawn. Ukuran dibulatkan sampai tiga desimal. Perbandingan ini tidak mengukur lintasan, reaksi pemain, animasi atau waktu serangan.
