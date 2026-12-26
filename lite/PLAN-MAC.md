# Rencana: TwinDesk Lite untuk Mac

Status: **belum dikerjakan** (ditulis 26 Desember 2026). Lite baru berjalan di Windows; `cargo build` di Mac gagal karena `win.rs`, `flash.rs`, dan `setup.rs` memakai API Windows.

## Tujuan

Satu aplikasi kecil, `TwinDesk Lite.app`, dengan fitur dan halaman setelan yang sama seperti di Windows: mouse dan keyboard, clipboard teks, kirim file. Bisa berpasangan dengan Lite di Windows dan TwinDesk versi lengkap.

Tidak termasuk: clipboard gambar, HP, audio, layar kedua, App Store, notarisasi Apple.

Sampai selesai, Mac memakai TwinDesk versi lengkap, yang sudah bisa tersambung dengan Lite di Windows.

## Yang berubah di kode

| Berkas | Pekerjaan |
|---|---|
| `kvm.rs` | Tetap. Tidak tahu sistem operasi; bagian Mac mengisi trait `Os` yang sama. |
| `files.rs`, `web.rs` | Hampir tetap; hanya panggilan `win::` yang diganti. |
| `net.rs` | Tujuh tempat menulis `"os": "win"`: ganti dengan konstanta sesuai sistem. `swap` (Ctrl dan Cmd bertukar) menjadi "salah satu Mac, yang lain bukan". |
| `app.rs` | Folder data `~/Library/Application Support/TwinDeskLite`; nama komputer dari sistem. |
| `main.rs` | Di Mac, thread utama harus untuk AppKit; tokio pindah ke thread lain. |
| `win.rs` | Tetap untuk Windows. Fungsi yang dipakai modul lain disepakati sebagai satu antarmuka `platform`. |
| `mac.rs` | **Baru.** Input, clipboard, dan fungsi sistem. |
| `flash.rs` | Gambar animasinya (`Art`) dipakai bersama; jendelanya dibuat per sistem. |
| `setup.rs` | Tetap untuk Windows; Mac hanya butuh jalan otomatis dan berhenti. |
| `ui/index.html` | Kata "Windows" dan "Start Menu" disesuaikan; langkah memberi izin di Mac. |

Ketergantungan `windows-sys` sudah khusus Windows. Mac menambah crate `objc2` dan kerangka Core Graphics/AppKit.

## Tahap

### 1. Pisahkan bagian Windows
Buat antarmuka `platform` dan pindahkan pemakaian `win::` ke sana. Perilaku di Windows tidak boleh berubah.

**Selesai bila:** semua uji Windows di README tetap lolos, dan uji `kvm`, `net`, `files` bisa dikompilasi di Mac.

### 2. Lite jalan di Mac tanpa mouse
Jaringan, penyandingan, file, dan halaman setelan. Kunci dan token disimpan di berkas dengan izin `0600`, seperti TwinDesk versi lengkap; Keychain dihindari karena bisa bertanya lagi setiap pembaruan yang tidak ditandatangani.

**Selesai bila:** `tests/two.mjs` lolos di Mac (skripnya perlu menerima nama program tanpa `.exe`), dan file terkirim dua arah antara Mac dan PC.

### 3. Mouse, keyboard, clipboard
Acuan: `mac-helper/Sources/macshare-helper/`.

| Kebutuhan | Cara di macOS | Acuan |
|---|---|---|
| Menangkap input | `CGEvent.tapCreate`; pasang lagi bila `tapDisabledByTimeout` | `Capture.swift` |
| Pointer diam saat mengendalikan PC | `CGAssociateMouseAndMouseCursorPosition(0)` | `Capture.swift` |
| Menyembunyikan pointer | `CGDisplayHideCursor` dengan `SetsCursorInBackground` (API tidak resmi) | `Capture.swift` |
| Mengirim input | `CGEvent`, ditandai `eventSourceUserData = 0x4D53` supaya tidak tertangkap sendiri | `Inject.swift` |
| Kode tombol | tabel tombol Mac ke DOM `code` | `KeyCodes.swift` |
| Clipboard | pantau `changeCount`; lewati tipe rahasia `org.nspasteboard.ConcealedType` | `Pasteboard.swift` |
| Letak monitor | koordinat Core Graphics; skala dianggap 1 karena satuannya poin | `Screens.swift` |

Pointer dan tombol harus selalu kembali normal bila Lite berhenti, sambungan putus, atau layar terkunci. Kolom kata sandi (*secure input*) menyembunyikan ketikan dari aplikasi lain, jadi di situ keyboard Mac bisa tidak terkirim.

**Selesai bila:** daftar uji manual di bawah lolos.

### 4. Aplikasi, izin, dan animasi
- `build-mac.sh` membuat `TwinDesk Lite.app`: tanpa ikon Dock (`LSUIElement`), dengan `NSLocalNetworkUsageDescription`.
- Halaman setelan menunjukkan izin yang belum diberikan dan tombol untuk membuka pengaturannya: **Accessibility**, dan **Input Monitoring** bila diperlukan.
- Membuka aplikasi lagi membuka halaman setelan.
- Jalan otomatis lewat LaunchAgent, mati secara bawaan.
- Animasi perpindahan: `NSWindow` tembus klik, tidak ikut terekam layar.

**Selesai bila:** Mac yang belum pernah memakai Lite bisa memasang, memberi izin, dan tersambung hanya dengan mengikuti layar.

### 5. Build otomatis
Workflow GitHub Actions khusus Lite, dijalankan manual supaya hemat kuota: uji di macOS dan Windows, lalu hasilkan `.app` dalam zip dan `TwinDeskLite-Setup.exe`.

**Selesai bila:** kedua berkas dari Actions bisa dijalankan di komputer sungguhan.

## Flow build di Mac

Berlaku setelah tahap 4.

```bash
# sekali saja
xcode-select --install
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# ambil dan build (repo privat: login GitHub dulu)
git clone https://github.com/merchantid/twindesk-lite.git
cd twindesk-lite/lite
./build-mac.sh          # menghasilkan out/TwinDesk Lite.app
```

Lalu pindahkan aplikasinya ke **Applications**, matikan TwinDesk versi lengkap, buka Lite, beri izin, dan samakan kode dengan komputer lain.

Ambil seluruh repo, bukan `lite/` saja: ikonnya ada di `shared/`.

Jangan salin dari PC: `target/`, `out/` (hasil build Windows), dan `%LOCALAPPDATA%\TwinDeskLite` (identitas serta kunci PC itu).

## Uji manual di Mac

Actions tidak bisa menguji ini; perlu Mac dan PC sungguhan.

- [ ] Mouse pindah PC ke Mac dan sebaliknya, di keempat sisi
- [ ] Klik, seret, klik kanan, gulir; arah gulir terasa benar
- [ ] Mengetik, Ctrl/Cmd tertukar dengan benar, tidak ada tombol yang tersangkut
- [ ] Ketuk Alt/Option kanan dua kali mengembalikan mouse
- [ ] Putus Wi-Fi, matikan Lite, dan kunci layar saat mouse sedang pindah: pointer kembali
- [ ] Teks disalin dua arah; kata sandi dari pengelola sandi tidak ikut
- [ ] File dan folder dua arah
- [ ] Dua monitor dan layar Retina
- [ ] Setelah aplikasi diperbarui, izin masih berlaku

## Risiko

| Risiko | Penanganan |
|---|---|
| Izin macOS terikat tanda tangan; dengan tanda tangan ad-hoc, izin harus diberikan lagi setiap pembaruan | Sertifikat buatan sendiri yang tetap, seperti `mac/scripts/signing-identity.sh` |
| Aplikasi hasil unduhan diblokir Gatekeeper | Untuk pemakaian internal, izinkan manual sekali di **Privacy & Security**. Build langsung di Mac tidak terkena. Solusi penuh: Apple Developer ID dan notarisasi (berbayar) |
| Pointer tersembunyi memakai API tidak resmi yang bisa berubah | Bila gagal, pointer tetap terlihat diam; perpindahan tetap jalan |

## Yang perlu diputuskan

1. **Chip Mac:** Apple Silicon saja, atau Intel juga (satu aplikasi untuk keduanya, ukurannya sekitar dua kali)?
2. **Versi macOS** terendah yang didukung?
3. **Apple Developer ID:** ada, atau cukup sertifikat buatan sendiri?
