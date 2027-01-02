# Template desa opsional

Letakkan registry PNX milikmu di `rust/assets/structures.nbt` sebelum menjalankan
`cargo build --release --locked`. Cargo menyertakannya langsung dalam binary.
Server tidak perlu file tambahan untuk membuat world baru. Hapus file dari
folder ini sebelum membangun kembali untuk membuat binary tanpa template.

Git mengabaikan file tersebut. Binary yang menyertakannya juga berisi data
aslinya, jadi bagikan hanya jika lisensinya mengizinkan.
