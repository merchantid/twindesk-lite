# TwinDesk Lite

Satu mouse dan keyboard, clipboard teks, dan kirim file untuk dua komputer di jaringan yang sama. Satu program Rust kecil; setelannya halaman HTML yang dibuka di browser default (`http://127.0.0.1:47890`). Berbicara dengan protokol TwinDesk, jadi bisa berpasangan dengan TwinDesk Lite lain maupun TwinDesk versi lengkap (Windows, Mac).

Jalan di Windows dan di Mac (macOS 13 ke atas). Belum ada: animasi perpindahan di Mac, clipboard gambar, HP, audio, dan fitur TwinDesk lain.

## Pasang

**Windows.** Jalankan `TwinDeskLite-Setup.exe` di kedua komputer. Dipasang per pengguna di `%LOCALAPPDATA%\Programs\TwinDeskLite`; izin administrator hanya untuk aturan firewall (jaringan lokal saja). Hapus lewat Setelan Windows > Aplikasi.

Perintah: `TwinDeskLite.exe [run [--hidden] | stop | install [--quiet] | uninstall [--quiet]]`. Data dan log ada di `%LOCALAPPDATA%\TwinDeskLite`.

**Mac.** Pindahkan `TwinDesk Lite.app` ke folder **Applications**, lalu buka. Tidak ada ikon di Dock: halaman setelan terbuka di browser, dan membuka aplikasinya lagi hanya membuka halaman itu. Sekali saja, beri izin di **System Settings › Privacy & Security**: **Accessibility** dan **Input Monitoring** (halaman setelan menunjukkan mana yang kurang berikut tombol untuk membukanya), lalu matikan dan buka lagi TwinDesk Lite. Data dan log ada di `~/Library/Application Support/TwinDeskLite`; setelannya berkas yang hanya bisa dibaca pemiliknya (0600).

## Bangun

Windows:

    cargo build --release
    copy target\release\twindesk-lite.exe out\TwinDeskLite-Setup.exe

Program yang namanya berakhiran `Setup.exe` memasang dirinya sendiri.

Mac (butuh `xcode-select --install` dan rustup):

    ./build-mac.sh                  # out/TwinDesk Lite.app untuk chip Mac ini
    ./build-mac.sh universal        # Apple Silicon dan Intel dalam satu aplikasi

`build-mac.sh` menandatangani aplikasinya dengan sertifikat buatan sendiri di `~/.twindesk-signing` (dibuat sekali, simpan cadangannya): macOS mengingat izin per tanda tangan, jadi dengan sertifikat yang sama izinnya tetap berlaku sesudah pembaruan. `MAC_IDENTITY="Developer ID Application: …"` dipakai kalau ada.

Ambil seluruh repo, bukan `lite/` saja: ikonnya ada di `shared/`.

## Pembaruan

Lite melihat rilis `lite-v…` terbaru di GitHub 15 detik sesudah mulai, lalu tiap 6 jam. Versi baru diunduh sendiri dan dicocokkan dengan `SHA256SUMS` rilis itu; pemasangannya menunggu klik **Pasang pembaruan** di halaman setelan, karena memasang berarti Lite berhenti sebentar. **Periksa pembaruan** di halaman yang sama menanyakannya sekarang juga, tanpa menunggu giliran enam jam berikutnya, dan **Jalankan ulang** mematikan Lite lalu membukanya lagi sendiri. Di Mac seluruh `TwinDesk Lite.app` ditukar (ditolak kalau tanda tangannya bukan sertifikat yang sama, supaya izin macOS tidak hangus); di Windows exe-nya yang ditukar. `TDLITE_NO_UPDATE=1` mematikannya, `TDLITE_UPDATE_REPO=pemilik/nama` mengarahkannya ke repo lain.

Menerbitkan rilis lewat GitHub Actions (gratis tanpa batas menit untuk repo publik, runner macOS sekalian):

    git tag lite-v0.1.0 && git push origin lite-v0.1.0

Workflow **Build Lite** menguji keduanya, membangun app universal Mac + `TwinDeskLite-<versi>-Setup.exe`, menulis `SHA256SUMS`, lalu menerbitkan rilisnya. Tag harus sama dengan `version` di `Cargo.toml`, kalau tidak workflow-nya berhenti.

App Mac-nya wajib ditandatangani sertifikat yang sama dengan yang sudah terpasang di komputer orang — kalau tidak, izin macOS diminta ulang dan Lite menolak pembaruannya sendiri. Jadi rilis dari Actions perlu secret `MAC_SIGNING_KEYCHAIN`: isi `~/.twindesk-signing/signing.keychain-db` dalam base64 (`base64 < ~/.twindesk-signing/signing.keychain-db | gh secret set MAC_SIGNING_KEYCHAIN`). Berkas keychain-nya, bukan `.p12`, karena kuncinya diimpor hanya untuk `/usr/bin/codesign` — mengekspornya memunculkan dialog macOS. Tanpa secret itu, workflow tetap membangun untuk dicoba tapi menolak menerbitkan.

Kalau sertifikatnya tidak mau ditaruh di GitHub, `./release.sh` melakukan hal yang sama dari Mac ini (exe Windows-nya diambil dari artifact workflow, taruh di `out/release/` dulu).

## Uji

`ws` dari npm perlu ada di `NODE_PATH` untuk tiga yang terakhir; `official.cjs` di Mac perlu OpenSSL 3 (`brew install openssl`), karena `/usr/bin/openssl` adalah LibreSSL.

    cargo test
    node tests/two.mjs target/debug/twindesk-lite        dua Lite: berpasangan, sesi, file
    node tests/official.cjs target/debug/twindesk-lite   dengan kode TwinDesk lengkap di repo ini
    node tests/page.cjs target/debug/twindesk-lite out/shots   halaman setelan di Chrome
    node tests/live.cjs target/debug/twindesk-lite       mouse sungguhan, sekitar 2 detik, hanya saat PC tidak dipakai

Di Windows tambahkan `.exe` pada nama programnya. Daftar uji manual untuk Mac (mouse, keyboard, clipboard, dua monitor) ada di `PLAN-MAC.md`.

## Kode

`kvm.rs` perpindahan mouse/keyboard (tanpa sistem operasi, diuji sendiri), `win.rs` semua yang Windows, `mac.rs` semua yang Mac — keduanya memakai nama yang sama, dan `main.rs` memilih salah satunya, jadi modul lain tidak tahu sedang di mana. `net.rs` penemuan, pasangan, sesi, `files.rs` file, `web.rs` + `ui/index.html` setelan (halamannya berkas sendiri, dibaca saat diminta: `TDLITE_UI=<folder>` untuk mengedit tanpa rebuild, salinan di dalam binary hanya jaring pengaman), `update.rs` pembaruan, `setup.rs` pasang/hapus (Windows) dan jalan otomatis (keduanya), `flash.rs` animasi perpindahan (gambarnya dipakai bersama; jendelanya `NSPanel` di Mac, yang karena itu memegang thread utama).

Lisensi GPL-3.0, turunan dari TwinDesk oleh inukaasith. Kalau dibagikan ke orang lain, sertakan kode sumbernya.
