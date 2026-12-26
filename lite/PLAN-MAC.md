# Rencana: TwinDesk Lite untuk Mac

Status: **sudah dikerjakan, kecuali animasi perpindahan** (26 Desember 2026). Tahap 1 sampai 5 selesai: Lite dibangun dan diuji di Mac ini (`cargo test`, `tests/two.mjs`, `tests/official.cjs`, `tests/page.cjs` lolos), dan `./build-mac.sh` menghasilkan `out/TwinDesk Lite.app`. Yang masih kurang ada di "Belum selesai" di bawah; daftar uji manual masih perlu dua komputer sungguhan.

## Tujuan

Satu aplikasi kecil, `TwinDesk Lite.app`, dengan fitur dan halaman setelan yang sama seperti di Windows: mouse dan keyboard, clipboard teks, kirim file. Bisa berpasangan dengan Lite di Windows dan TwinDesk versi lengkap.

Tidak termasuk: clipboard gambar, HP, audio, layar kedua, App Store, notarisasi Apple.

Sampai selesai, Mac memakai TwinDesk versi lengkap, yang sudah bisa tersambung dengan Lite di Windows.

## Belum selesai

- **Animasi perpindahan** (tahap 4). Gambarnya (`Art` di `flash.rs`) dipakai bersama dan tetap diuji; jendelanya baru ada di Windows, jadi di Mac perpindahan berlangsung tanpa animasi. Butuh `NSWindow` di thread utama, yang berarti tokio pindah thread — satu-satunya alasan `main.rs` harus berubah.
- **Tombol volume, kecerahan, dan media dari komputer lain**: macOS hanya menurut pada `NX_SYSDEFINED` (lihat `Inject.swift`), yang tidak bisa dibuat dengan CGEvent saja. Tombolnya di Mac sendiri tetap jalan seperti biasa.
- **Caps Lock** dari komputer lain mengubah penanda huruf besar, tidak lampunya (itu perlu klien HID di IOKit).

## Yang berubah di kode

| Berkas | Pekerjaan |
|---|---|
| `kvm.rs` | Tetap. Tidak tahu sistem operasi; bagian Mac mengisi trait `Os` yang sama. |
| `files.rs`, `web.rs` | Hampir tetap; hanya panggilan `win::` yang diganti. |
| `net.rs` | Enam tempat menulis `"os": "win"`: ganti dengan konstanta sesuai sistem. `swap` (Ctrl dan Cmd bertukar) menjadi "salah satu Mac, yang lain bukan". |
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
**Hasil:** tidak jadi trait `platform`; `main.rs` memilih `win.rs` atau `mac.rs` dengan nama modul yang sama (`mod win`), jadi `files.rs`, `web.rs`, dan `net.rs` tidak berubah sama sekali.

### 2. Lite jalan di Mac tanpa mouse
Jaringan, penyandingan, file, dan halaman setelan. Kunci dan token disimpan di berkas dengan izin `0600`, seperti TwinDesk versi lengkap; Keychain dihindari karena bisa bertanya lagi setiap pembaruan yang tidak ditandatangani.

**Selesai bila:** `tests/two.mjs` lolos di Mac (skripnya perlu menerima nama program tanpa `.exe`), dan file terkirim dua arah antara Mac dan PC.
**Hasil:** lolos. Dua hal yang perlu diperbaiki di luar dugaan: socket penemuan butuh `SO_REUSEPORT` (bukan hanya `SO_REUSEADDR`) supaya dua Lite bisa jalan bersama di satu Mac, dan `tests/official.cjs` perlu OpenSSL 3 tanpa berkas konfigurasi (LibreSSL bawaan Mac tidak bisa membuat sertifikat versi 1).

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
**Hasil:** semuanya ada di `mac.rs` (tap, suntikan, tabel tombol, ISO, clipboard dengan tipe rahasia). Belum diuji dengan PC sungguhan.

### 4. Aplikasi, izin, dan animasi
- `build-mac.sh` membuat `TwinDesk Lite.app`: tanpa ikon Dock (`LSUIElement`), dengan `NSLocalNetworkUsageDescription`.
- Halaman setelan menunjukkan izin yang belum diberikan dan tombol untuk membuka pengaturannya: **Accessibility**, dan **Input Monitoring** bila diperlukan.
- Membuka aplikasi lagi membuka halaman setelan.
- Jalan otomatis lewat LaunchAgent, mati secara bawaan.
- Animasi perpindahan: `NSWindow` tembus klik, tidak ikut terekam layar.

**Selesai bila:** Mac yang belum pernah memakai Lite bisa memasang, memberi izin, dan tersambung hanya dengan mengikuti layar.
**Hasil:** `build-mac.sh`, LaunchAgent, dan halaman izin sudah ada; animasinya belum (lihat "Belum selesai").

### 5. Build otomatis
Workflow GitHub Actions khusus Lite, dijalankan manual supaya hemat kuota: uji di macOS dan Windows, lalu hasilkan `.app` dalam zip dan `TwinDeskLite-Setup.exe`.

**Selesai bila:** kedua berkas dari Actions bisa dijalankan di komputer sungguhan.
**Hasil:** `.github/workflows/build-lite.yml`, dijalankan manual. Aplikasi dari Actions ditandatangani sertifikat sekali pakai milik runner, jadi izinnya harus diberikan lagi; rilis dibangun di Mac dengan sertifikat yang tetap.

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

## Yang sudah diputuskan

1. **Chip Mac:** `./build-mac.sh` membangun untuk chip Mac yang dipakai; `./build-mac.sh universal` menggabungkan Apple Silicon dan Intel. Actions memakai yang universal.
2. **Versi macOS:** 13 Ventura ke atas, sama dengan TwinDesk versi lengkap.
3. **Tanda tangan:** sertifikat buatan sendiri (`~/.twindesk-signing`, dipakai bersama build Mac yang lengkap), supaya izin macOS tetap berlaku sesudah pembaruan. `MAC_IDENTITY` dipakai kalau suatu saat ada Developer ID.
