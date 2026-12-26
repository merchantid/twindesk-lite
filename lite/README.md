# TwinDesk Lite

Satu mouse dan keyboard, clipboard teks, dan kirim file untuk dua komputer di jaringan yang sama. Satu program Rust kecil; setelannya halaman HTML yang dibuka di browser default (`http://127.0.0.1:47890`). Berbicara dengan protokol TwinDesk, jadi bisa berpasangan dengan TwinDesk Lite lain maupun TwinDesk versi lengkap (Windows, Mac).

Belum ada: versi Mac ([rencananya](PLAN-MAC.md)), clipboard gambar, HP, audio, dan fitur TwinDesk lain.

## Pasang

Jalankan `TwinDeskLite-Setup.exe` di kedua komputer. Dipasang per pengguna di `%LOCALAPPDATA%\Programs\TwinDeskLite`; izin administrator hanya untuk aturan firewall (jaringan lokal saja). Hapus lewat Setelan Windows > Aplikasi.

Perintah: `TwinDeskLite.exe [run [--hidden] | stop | install [--quiet] | uninstall [--quiet]]`. Data dan log ada di `%LOCALAPPDATA%\TwinDeskLite`.

## Bangun

    cargo build --release
    copy target\release\twindesk-lite.exe out\TwinDeskLite-Setup.exe

Program yang namanya berakhiran `Setup.exe` memasang dirinya sendiri.

## Uji

`ws` dari npm perlu ada di `NODE_PATH` untuk tiga yang terakhir.

    cargo test
    node tests/two.mjs target/release/twindesk-lite.exe        dua Lite: berpasangan, sesi, file
    node tests/official.cjs target/release/twindesk-lite.exe   dengan kode TwinDesk lengkap di repo ini
    node tests/page.cjs target/release/twindesk-lite.exe out/shots   halaman setelan di Chrome
    node tests/live.cjs target/release/twindesk-lite.exe       mouse sungguhan, sekitar 2 detik, hanya saat PC tidak dipakai

## Kode

`kvm.rs` perpindahan mouse/keyboard (tanpa Windows, diuji sendiri), `win.rs` semua yang Windows, `net.rs` penemuan, pasangan, sesi, `files.rs` file, `web.rs` + `ui/index.html` setelan, `setup.rs` pasang/hapus.

Lisensi GPL-3.0, turunan dari TwinDesk oleh inukaasith. Kalau dibagikan ke orang lain, sertakan kode sumbernya.
