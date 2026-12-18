use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("termfi_cli_{label}_{pid}_{seq}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn portable_startup_keeps_interrupted_offline_scan_and_history() {
    use std::os::windows::ffi::OsStrExt;

    let tmp = TempDir::new("scan_recovery");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
    let launch = || Command::new(&exe).arg("--portable").output().unwrap();
    assert!(launch().status.success());
    let db = tmp.path.join("data/library.sqlite3");
    let offline: Vec<u8> = tmp
        .path
        .join("unplugged")
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO roots VALUES(1,?,zeroblob(24),'USB','online')",
            [offline],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO scans VALUES(1,9,'running',1,0,1);
            INSERT INTO tracks(id,title,title_key) VALUES(7,'Song','song');
            INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
            VALUES(7,1,x'6100',x'',1,1,8,'present');
            INSERT INTO history VALUES(13,x'0102',7,1,123,'end');",
        )
        .unwrap();
    }
    let out = launch();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    let intact: bool = conn
        .query_row(
            "SELECT EXISTS(
        SELECT 1 FROM roots r JOIN scans s ON r.id=s.root_id JOIN locations l ON r.id=l.root_id
        JOIN history h ON l.track_id=h.track_id WHERE r.state='offline' AND s.state='partial'
        AND s.generation=9 AND l.state='present' AND h.id=13 AND h.heard_ms=123)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(intact);
}

#[test]
fn cli_help_and_unknown_flag_behavior() {
    let bin = env!("CARGO_BIN_EXE_termfi");

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(help.status.success(), "help should exit 0");
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--portable"), "stdout={stdout}");

    let bad = Command::new(bin)
        .arg("--not-a-flag")
        .output()
        .expect("run unknown flag");
    assert!(!bad.status.success(), "unknown flag should exit non-zero");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("--not-a-flag"), "stderr={stderr}");
}

fn wav_bytes(data: &[u8], channels: u16, bits: u16, float: bool) -> Vec<u8> {
    let align = channels * (bits / 8);
    let length = u32::try_from(data.len()).unwrap();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + length).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0");
    wav.extend(if float { 3u16 } else { 1u16 }.to_le_bytes());
    wav.extend(channels.to_le_bytes());
    wav.extend(48_000u32.to_le_bytes());
    wav.extend((48_000 * u32::from(align)).to_le_bytes());
    wav.extend(align.to_le_bytes());
    wav.extend(bits.to_le_bytes());
    wav.extend(b"data");
    wav.extend(length.to_le_bytes());
    wav.extend(data);
    wav
}

#[test]
fn missing_pinned_output_never_falls_back() {
    let tmp = TempDir::new("missing_output");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
    let run = Command::new(exe)
        .args([
            "--portable",
            "--play-shared",
            "absent.wav",
            "--output",
            "wasapi:missing",
        ])
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("Pinned WASAPI output unavailable"));
    assert!(!tmp.path.join("data/shared-output.txt").exists());
}

#[path = "fixtures/tagged.rs"]
mod tagged;

#[test]
#[ignore = "silent ReplayGain FLAC on TERMFI_TEST_OUTPUT"]
fn native_replay_gain_cli() {
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let tmp = TempDir::new("replay_gain");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
    fs::create_dir(tmp.path.join("data")).unwrap();
    let path = tmp.path.join("silent.flac");
    let bytes = tagged::flac(&[
        "REPLAYGAIN_TRACK_GAIN=+6.0 dB",
        "REPLAYGAIN_TRACK_PEAK=0.8",
        "REPLAYGAIN_ALBUM_GAIN=-7.0 dB",
        "REPLAYGAIN_ALBUM_PEAK=0.95",
    ]);
    fs::write(&path, &bytes).unwrap();
    for (mode, expected) in [
        ("off", "Off +0.00"),
        ("track", "Track +1.94"),
        ("album", "Album -6.00"),
    ] {
        fs::write(
            tmp.path.join("data/config.toml"),
            format!("[dsp]\nreplay_gain='{mode}'\npreamp_db=1.0\n"),
        )
        .unwrap();
        let result = Command::new(&exe)
            .args(["--portable", "--output", &id, "--play-shared"])
            .arg(&path)
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&result.stdout);
        println!("{status}");
        assert!(result.status.success(), "{:?}", result.stderr);
        assert!(status.contains(&format!("ReplayGain {expected} dB")));
        assert!(status.contains(", 0 underruns"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
#[ignore = "plays a quiet 440 Hz tone through a named WASAPI endpoint"]
fn native_shared_speakers() {
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let tmp = TempDir::new("shared");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
    let path = tmp.path.join("tone.wav");
    let pcm: Vec<_> = (0..44100)
        .flat_map(|i| {
            ((2000. * (std::f32::consts::TAU * 440. * i as f32 / 44100.).sin()) as i16)
                .to_le_bytes()
        })
        .collect();
    let mut wav = wav_bytes(&pcm, 1, 16, false);
    wav[24..28].copy_from_slice(&44100u32.to_le_bytes());
    wav[28..32].copy_from_slice(&88200u32.to_le_bytes());
    fs::write(&path, &wav).unwrap();
    for selection in [Some(id.as_str()), None, Some("default")] {
        let mut cmd = Command::new(&exe);
        cmd.args(["--portable", "--volume", "10", "--play-shared"])
            .arg(&path);
        if let Some(value) = selection {
            cmd.args(["--output", value]);
        }
        let start = std::time::Instant::now();
        let run = cmd.output().unwrap();
        let elapsed = start.elapsed();
        let status = String::from_utf8_lossy(&run.stdout);
        println!("{elapsed:?} {status}");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(status.contains("Shared | 44100 Hz") && status.contains(", 0 underruns"));
        assert!(status.contains("estimated source frame 44100"));
        assert!(elapsed.as_millis() >= 950);
        if selection != Some("default") {
            assert!(status.contains(&id));
        }
    }
    assert_eq!(fs::read(path).unwrap(), wav);
}

#[test]
fn cli_decode_seek_retains_stereo_channels_and_integer_precision() {
    let tmp = TempDir::new("decode_precision");
    let media = tmp.path.join("เสียง 24.bin");
    let pcm: Vec<_> = (0..4267_i32)
        .flat_map(|i| [-8_388_608 + i, 8_388_607 - i])
        .flat_map(|sample| sample.to_le_bytes().into_iter().take(3))
        .collect();
    fs::write(&media, wav_bytes(&pcm, 2, 24, false)).unwrap();
    for start in [0, 1025, 4097] {
        let output = Command::new(env!("CARGO_BIN_EXE_termfi"))
            .current_dir(&tmp.path)
            .arg("--decode-check")
            .arg(&media)
            .args(["--seek-frame", &start.to_string()])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("48000 Hz, 2 channels") && stdout.contains("valid bits Some(24)"),
            "{stdout}"
        );
        assert!(
            stdout.contains(&format!("start frame {start}, {} frames", 4267 - start)),
            "{stdout}"
        );
        let suffix = &pcm[start * 6..];
        assert!(
            stdout.contains(&format!("PCM CRC32 {:08x}", crc32fast::hash(suffix))),
            "{stdout}"
        );
    }
    assert!(!tmp.path.join("data").exists());
    let bad = Command::new(env!("CARGO_BIN_EXE_termfi"))
        .arg("--decode-check")
        .arg(&media)
        .args(["--seek-frame", "4268"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("beyond the end"));
}

#[test]
fn cli_decode_float_preserves_bits_and_reports_truncated_media() {
    let tmp = TempDir::new("decode_truncated");
    let file = tmp.path.join("float.bin");
    let pcm: Vec<_> = [0x8000_0000u32, 0x0000_0001, 0xbf80_0000, 0x3f00_0000]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let mut wave = wav_bytes(&pcm, 1, 32, true);
    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_termfi"))
            .arg("--decode-check")
            .arg(&file)
            .output()
            .unwrap()
    };
    fs::write(&file, &wave).unwrap();
    let output = invoke();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("F32, valid bits None"), "{stdout}");
    assert!(
        stdout.contains(&format!("PCM CRC32 {:08x}", crc32fast::hash(&pcm))),
        "{stdout}"
    );
    wave.truncate(wave.len() - 3);
    fs::write(&file, wave).unwrap();
    let output = invoke();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("decode error"));
    assert!(output.stdout.is_empty());
}

#[test]
fn cli_decode_qualifies_the_supported_codec_fixture_matrix() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    for (codec, storage, frames, crc) in [
        ("wav", "S16", 6615, "fd2879cc"),
        ("flac", "S32", 6615, "90f38b88"),
        ("alac", "S32", 6615, "90f38b88"),
        ("mp3", "F32", 6615, "90f38b88"),
        ("aac", "F32", 8192, "e51104fb"),
        ("adts", "F32", 8192, "e51104fb"),
        ("vorbis", "F32", 6615, "eb9af517"),
    ] {
        for variant in ["bare", "tagged"] {
            let path = format!("tests/fixtures/{codec}-{variant}.bin");
            let output = Command::new(bin)
                .args(["--decode-check", &path])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{path}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains(&format!("), {storage}, ")),
                "{path}: {stdout}"
            );
            assert!(
                stdout.contains(&format!("start frame 0, {frames} frames, PCM CRC32 {crc}")),
                "{path}: {stdout}"
            );
        }
    }
    for variant in ["bare", "tagged"] {
        let output = Command::new(bin)
            .args([
                "--decode-check",
                &format!("tests/fixtures/opus-{variant}.bin"),
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Opus is index-only"));
    }
}

#[test]
fn cli_decode_preserves_lossless_low_bits_and_selects_only_one_track() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    let pcm: Vec<_> = (0..480)
        .flat_map(|i| {
            let left = [-8_388_608_i32, -1, 1, 8_388_607][i % 4];
            let right = if i % 2 == 0 { 257_i32 } else { -259_i32 };
            [(left << 8).to_le_bytes(), (right << 8).to_le_bytes()]
        })
        .flatten()
        .collect();
    for fixture in ["flac", "alac"] {
        let path = format!("tests/fixtures/{fixture}-stereo-24.bin");
        let output = Command::new(bin)
            .args(["--decode-check", &path, "--seek-frame", "125"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{path}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("S32, valid bits Some(24), start frame 125, 355 frames"),
            "{stdout}"
        );
        assert!(
            stdout.contains(&format!(
                "PCM CRC32 {:08x}",
                crc32fast::hash(&pcm[125 * 8..])
            )),
            "{stdout}"
        );
    }
    let multi = "tests/fixtures/aac-multistream.bin";
    let run = |id| {
        Command::new(bin)
            .args(["--decode-check", multi, "--track-id", id])
            .output()
            .unwrap()
    };
    for (id, description) in [
        ("1", "track 1, 44100 Hz, 1 channels"),
        ("2", "track 2, 48000 Hz, 2 channels"),
    ] {
        let output = run(id);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(description), "{stdout}");
    }
    let missing = run("99");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Unknown track ID"));
}

#[test]
fn cli_portable_creates_data_layout_and_rejects_readonly_lock() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    let tmp = TempDir::new("portable_เพลงไทย");
    let copied_exe = tmp.path.join("termfi.exe");
    fs::copy(bin, &copied_exe).expect("copy binary to temp portable dir");

    let out = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("run portable exe");
    assert!(
        out.status.success(),
        "portable run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let data_dir = tmp.path.join("data");
    assert!(data_dir.join("art").is_dir());
    assert!(data_dir.join("backups").is_dir());
    assert!(data_dir.join("logs").is_dir());
    assert!(data_dir.join("termfi.lock").is_file());
    assert!(data_dir.join("library.sqlite3").is_file());

    // Failure case via normal entry point: read-only lock file denies write in portable mode.
    let lock_path = data_dir.join("termfi.lock");
    let mut perms = fs::metadata(&lock_path)
        .expect("lock metadata")
        .permissions();
    perms.set_readonly(true);
    fs::set_permissions(&lock_path, perms).expect("set lock readonly");

    let denied = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("run portable exe with readonly lock");
    assert!(!denied.status.success(), "readonly portable run must fail");
    let stderr = String::from_utf8_lossy(&denied.stderr);
    assert!(
        stderr.contains("portable data directory") && stderr.contains("not writable"),
        "expected actionable portable error, got: {stderr}"
    );

    // Restore permissions so TempDir cleanup succeeds (Windows FILE_ATTRIBUTE_READONLY).
    let mut perms = fs::metadata(&lock_path)
        .expect("lock metadata")
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&lock_path, perms).expect("clear lock readonly");
}

#[test]
fn cli_portable_creates_reopens_catalog_and_rejects_newer_schema() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    let tmp = TempDir::new("portable_catalog_เพลงไทย");
    let copied_exe = tmp.path.join("termfi.exe");
    fs::copy(bin, &copied_exe).expect("copy binary to temp portable dir");

    // 1. Fresh portable startup creates and migrates `data/library.sqlite3`.
    let first = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("first portable run");
    assert!(
        first.status.success(),
        "first portable run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        stdout.contains("catalog v1") && stdout.contains("wal"),
        "expected catalog status in stdout, got: {stdout}"
    );

    let db_path = tmp.path.join("data").join("library.sqlite3");
    assert!(db_path.is_file(), "catalog file should exist");

    // Seed user data + Thai FTS doc through SQLite to verify persistence across reopen.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open created catalog");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable fk");
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("user_version");
        assert_eq!(user_version, 1);

        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('เพลงกลางคืน', 'เพลงกลางคืน')",
            [],
        )
        .expect("insert track");
        let track_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO favorites(track_id, added_ms) VALUES(?1, 1700000000000)",
            [track_id],
        )
        .expect("insert favorite");
        conn.execute(
            "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน กรุงเทพ')",
            [track_id],
        )
        .expect("insert search_doc");
    }

    // 2. Reopen through the portable executable succeeds and preserves user data + FTS.
    let reopen = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("second portable run");
    assert!(
        reopen.status.success(),
        "reopen portable run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&reopen.stdout),
        String::from_utf8_lossy(&reopen.stderr)
    );

    {
        let conn = rusqlite::Connection::open(&db_path).expect("inspect reopened catalog");
        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
                [],
                |r| r.get(0),
            )
            .expect("thai trigram query after reopen");
        assert_eq!(hits, 1);

        // Simulate a newer schema version (v2).
        conn.execute_batch(
            "BEGIN IMMEDIATE;\n\
             INSERT INTO migrations VALUES(2, unixepoch());\n\
             PRAGMA user_version = 2;\n\
             COMMIT;",
        )
        .expect("upgrade to simulated v2");
    }

    // 3. Portable executable safely rejects the newer catalog and preserves user rows.
    let newer = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("newer catalog portable run");
    assert!(
        !newer.status.success(),
        "newer catalog must be rejected by portable executable"
    );
    let stderr = String::from_utf8_lossy(&newer.stderr);
    assert!(
        stderr.contains("schema version 2") && stderr.contains("not modified"),
        "expected actionable newer-schema error, got: {stderr}"
    );

    let conn = rusqlite::Connection::open(&db_path).expect("re-inspect v2 catalog");
    let fav_count: i64 = conn
        .query_row("SELECT count(*) FROM favorites", [], |r| r.get(0))
        .expect("favorites preserved");
    assert_eq!(fav_count, 1);
}

#[test]
fn cli_portable_rejects_sqlitex_unrecognized_db_byte_for_byte() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    let tmp = TempDir::new("portable_sqlitex");
    let copied_exe = tmp.path.join("termfi.exe");
    fs::copy(bin, &copied_exe).expect("copy binary to temp portable dir");

    let data_dir = tmp.path.join("data");
    fs::create_dir_all(&data_dir).expect("create portable data dir");
    let db_path = data_dir.join("library.sqlite3");

    {
        let conn = rusqlite::Connection::open(&db_path).expect("create sqliteXnotes db");
        conn.execute_batch(
            "CREATE TABLE sqliteXnotes(note TEXT);\n\
             INSERT INTO sqliteXnotes VALUES('preserve-me');",
        )
        .expect("seed sqliteXnotes");
    }

    let bytes_before = fs::read(&db_path).expect("read original bytes");
    let out = Command::new(&copied_exe)
        .arg("--portable")
        .output()
        .expect("run portable exe against sqliteXnotes db");
    assert!(
        !out.status.success(),
        "portable run must reject sqliteXnotes unrecognized DB: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("migrations ledger") && stderr.contains("Refusing to overwrite"),
        "expected unrecognized-catalog error, got: {stderr}"
    );

    // Must not enable WAL or modify a single byte of library.sqlite3.
    assert!(!data_dir.join("library.sqlite3-wal").exists());
    assert!(!data_dir.join("library.sqlite3-shm").exists());
    assert_eq!(
        bytes_before,
        fs::read(&db_path).expect("read bytes after rejected open"),
        "library.sqlite3 must be preserved byte-for-byte"
    );

    let conn = rusqlite::Connection::open(&db_path).expect("reopen sqliteXnotes db");
    let note: String = conn
        .query_row("SELECT note FROM sqliteXnotes", [], |r| r.get(0))
        .expect("read sentinel note");
    assert_eq!(note, "preserve-me");
}

#[test]
fn cli_portable_rejects_v1_catalog_missing_core_table_or_fts_trigger() {
    let bin = env!("CARGO_BIN_EXE_termfi");

    // Case 1: Valid v1 portable catalog with `roots` dropped.
    let tmp_roots = TempDir::new("portable_drop_roots");
    let exe_roots = tmp_roots.path.join("termfi.exe");
    fs::copy(bin, &exe_roots).expect("copy binary");

    let init = Command::new(&exe_roots)
        .arg("--portable")
        .output()
        .expect("init portable catalog");
    assert!(init.status.success(), "initial portable run must succeed");

    let db_roots = tmp_roots.path.join("data").join("library.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db_roots).expect("open v1 catalog");
        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('Untouched Track', 'untouched track')",
            [],
        )
        .expect("insert sentinel track");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;\n\
             DROP TABLE roots;\n\
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .expect("drop roots");
    }

    let bytes_roots_before = fs::read(&db_roots).expect("read bytes before");
    let out_roots = Command::new(&exe_roots)
        .arg("--portable")
        .output()
        .expect("reopen catalog missing roots");
    assert!(
        !out_roots.status.success(),
        "portable run must reject v1 catalog missing roots"
    );
    let stderr_roots = String::from_utf8_lossy(&out_roots.stderr);
    assert!(
        stderr_roots.contains("missing required table 'roots'")
            && stderr_roots.contains("not modified"),
        "expected missing roots error, got: {stderr_roots}"
    );
    assert_eq!(
        bytes_roots_before,
        fs::read(&db_roots).expect("read bytes after")
    );
    {
        let conn = rusqlite::Connection::open(&db_roots).expect("reopen to verify sentinel");
        let title: String = conn
            .query_row("SELECT title FROM tracks", [], |r| r.get(0))
            .expect("sentinel track preserved");
        assert_eq!(title, "Untouched Track");
    }

    // Case 2: Valid v1 portable catalog with FTS sync trigger `search_update` dropped.
    let tmp_fts = TempDir::new("portable_drop_trigger");
    let exe_fts = tmp_fts.path.join("termfi.exe");
    fs::copy(bin, &exe_fts).expect("copy binary");

    let init_fts = Command::new(&exe_fts)
        .arg("--portable")
        .output()
        .expect("init portable catalog for trigger test");
    assert!(init_fts.status.success(), "initial run must succeed");

    let db_fts = tmp_fts.path.join("data").join("library.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db_fts).expect("open v1 catalog");
        conn.execute_batch(
            "DROP TRIGGER search_update;\n\
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .expect("drop search_update trigger");
    }

    let bytes_fts_before = fs::read(&db_fts).expect("read bytes before");
    let out_fts = Command::new(&exe_fts)
        .arg("--portable")
        .output()
        .expect("reopen catalog missing search_update trigger");
    assert!(
        !out_fts.status.success(),
        "portable run must reject v1 catalog missing search_update trigger"
    );
    let stderr_fts = String::from_utf8_lossy(&out_fts.stderr);
    assert!(
        stderr_fts.contains("missing required trigger 'search_update'")
            && stderr_fts.contains("not modified"),
        "expected missing trigger error, got: {stderr_fts}"
    );
    assert_eq!(
        bytes_fts_before,
        fs::read(&db_fts).expect("read bytes after")
    );
}

#[test]
fn cli_portable_corrupt_catalog_preserves_sidecars_and_unclean_fts_recovers() {
    let bin = env!("CARGO_BIN_EXE_termfi");

    // 1. Corrupt catalog + sidecars through normal portable entry point:
    //    must exit non-zero, preserve DB + sidecars together, and never auto-create an empty DB.
    let tmp_corrupt = TempDir::new("portable_corrupt");
    let exe_corrupt = tmp_corrupt.path.join("termfi.exe");
    fs::copy(bin, &exe_corrupt).expect("copy binary");

    let data_dir = tmp_corrupt.path.join("data");
    fs::create_dir_all(&data_dir).expect("create data dir");
    let db_path = data_dir.join("library.sqlite3");
    let wal_path = data_dir.join("library.sqlite3-wal");
    let shm_path = data_dir.join("library.sqlite3-shm");
    fs::write(&db_path, b"CORRUPT-CATALOG-PAYLOAD").expect("write corrupt db");
    fs::write(&wal_path, b"CORRUPT-WAL-PAYLOAD").expect("write corrupt wal");
    fs::write(&shm_path, b"CORRUPT-SHM-PAYLOAD").expect("write corrupt shm");

    let out_corrupt = Command::new(&exe_corrupt)
        .arg("--portable")
        .output()
        .expect("run portable exe on corrupt catalog");
    assert!(
        !out_corrupt.status.success(),
        "corrupt catalog must fail startup"
    );
    let stderr_corrupt = String::from_utf8_lossy(&out_corrupt.stderr);
    assert!(
        stderr_corrupt.contains("is corrupt") && stderr_corrupt.contains("preserved together"),
        "expected actionable corruption error, got: {stderr_corrupt}"
    );
    // Original damaged catalog must remain untouched (no empty DB auto-created).
    assert_eq!(fs::read(&db_path).unwrap(), b"CORRUPT-CATALOG-PAYLOAD");

    // Verify backups/damaged-* contains all 3 preserved files together.
    let damaged_dirs: Vec<PathBuf> = fs::read_dir(data_dir.join("backups"))
        .expect("read backups dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("damaged-"))
        })
        .collect();
    assert_eq!(damaged_dirs.len(), 1, "expected one preserved damaged dir");
    assert_eq!(
        fs::read(damaged_dirs[0].join("library.sqlite3")).unwrap(),
        b"CORRUPT-CATALOG-PAYLOAD"
    );
    assert_eq!(
        fs::read(damaged_dirs[0].join("library.sqlite3-wal")).unwrap(),
        b"CORRUPT-WAL-PAYLOAD"
    );
    assert_eq!(
        fs::read(damaged_dirs[0].join("library.sqlite3-shm")).unwrap(),
        b"CORRUPT-SHM-PAYLOAD"
    );

    // 2. Unclean exit with FTS-only corruption through normal portable entry point:
    //    must rebuild FTS indexes automatically while preserving user history.
    let tmp_fts = TempDir::new("portable_fts_recover");
    let exe_fts = tmp_fts.path.join("termfi.exe");
    fs::copy(bin, &exe_fts).expect("copy binary");

    let init = Command::new(&exe_fts)
        .arg("--portable")
        .output()
        .expect("init portable catalog");
    assert!(init.status.success(), "initial portable run must succeed");

    let fts_data_dir = tmp_fts.path.join("data");
    let fts_db = fts_data_dir.join("library.sqlite3");
    {
        let conn = rusqlite::Connection::open(&fts_db).expect("open catalog");
        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('เพลงกลางคืน', 'เพลงกลางคืน')",
            [],
        )
        .expect("insert track");
        let track_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'00112233445566778899AABBCCDDEEFF', ?1, 1700000005000, 42000, 'completed')",
            [track_id],
        )
        .expect("insert history");
        conn.execute(
            "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน กรุงเทพ')",
            [track_id],
        )
        .expect("insert search_doc");
        conn.execute_batch("DELETE FROM tokens_docsize; DELETE FROM substrings_docsize;")
            .expect("corrupt FTS5 shadow tables");
    }
    fs::write(fts_data_dir.join(".catalog.dirty"), "unclean").expect("write dirty marker");

    let recover = Command::new(&exe_fts)
        .arg("--portable")
        .output()
        .expect("run portable exe to recover FTS");
    assert!(
        recover.status.success(),
        "FTS-only recovery should succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&recover.stdout),
        String::from_utf8_lossy(&recover.stderr)
    );
    let stdout_recover = String::from_utf8_lossy(&recover.stdout);
    assert!(
        stdout_recover.contains("recovery=RebuiltFts"),
        "expected RebuiltFts in stdout, got: {stdout_recover}"
    );
    assert!(!fts_data_dir.join(".catalog.dirty").exists());

    let conn = rusqlite::Connection::open(&fts_db).expect("inspect recovered catalog");
    let thai_hits: i64 = conn
        .query_row(
            "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
            [],
            |r| r.get(0),
        )
        .expect("thai trigram after portable recovery");
    let heard: i64 = conn
        .query_row("SELECT heard_ms FROM history", [], |r| r.get(0))
        .expect("history preserved");
    assert_eq!(thai_hits, 1);
    assert_eq!(heard, 42_000);
}

#[test]
fn cli_portable_restore_handles_cancel_sharing_violation_retry_and_history() {
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    let bin = env!("CARGO_BIN_EXE_termfi");
    let tmp = TempDir::new("portable_restore_flow");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(bin, &exe).expect("copy binary");

    // 1. Initialize portable catalog and seed user history, then snapshot a verified backup.
    let init = Command::new(&exe)
        .arg("--portable")
        .output()
        .expect("init portable catalog");
    assert!(init.status.success(), "initial run must succeed");

    let data_dir = tmp.path.join("data");
    let db_path = data_dir.join("library.sqlite3");
    let backup_path = data_dir.join("backups").join("verified-fixture.sqlite3");

    {
        let src = rusqlite::Connection::open(&db_path).expect("open catalog to seed");
        src.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable fk");
        src.execute(
            "INSERT INTO tracks(title, title_key) VALUES('Restored History Song', 'restored history song')",
            [],
        )
        .expect("insert track");
        let track_id = src.last_insert_rowid();
        src.execute(
            "INSERT INTO favorites(track_id, added_ms) VALUES(?1, 1700000010000)",
            [track_id],
        )
        .expect("insert favorite");
        src.execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'F0E1D2C3B4A5968778695A4B3C2D1E0F', ?1, 1700000010000, 77000, 'completed')",
            [track_id],
        )
        .expect("insert history");
        src.execute(
            "INSERT INTO search_docs(track_id, body) VALUES(?1, 'เพลงกลางคืน Restored History Song')",
            [track_id],
        )
        .expect("insert search_doc");

        let mut dst = rusqlite::Connection::open(&backup_path).expect("create verified backup");
        let backup = rusqlite::backup::Backup::new(&src, &mut dst).expect("init backup");
        backup
            .run_to_completion(100, std::time::Duration::from_millis(0), None)
            .expect("complete backup");
    }

    // 2. Diverge the live catalog and keep a live WAL/SHM set with a pinned reader.
    let pinned = rusqlite::Connection::open(&db_path).expect("open live catalog");
    pinned
        .execute(
            "INSERT INTO tracks(title, title_key) VALUES('Original Live Track', 'original live track')",
            [],
        )
        .expect("insert live-only track");
    pinned
        .execute_batch("BEGIN DEFERRED;")
        .expect("pin WAL snapshot");
    let live_count: i64 = pinned
        .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
        .expect("read live count");
    assert_eq!(live_count, 2);

    // 3. Cancellation test: reply "no" on stdin -> exits non-zero, stages backup, leaves live DB intact.
    let mut cancel_child = Command::new(&exe)
        .args(["--portable", "--restore"])
        .arg(&backup_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn restore cancel");
    cancel_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"no\n")
        .expect("write cancel response");
    let cancel_out = cancel_child.wait_with_output().expect("wait cancel");
    assert!(
        !cancel_out.status.success(),
        "cancelled restore must exit non-zero"
    );
    let cancel_stderr = String::from_utf8_lossy(&cancel_out.stderr);
    assert!(
        cancel_stderr.contains("explicit confirmation is required"),
        "expected confirmation error, got: {cancel_stderr}"
    );
    let count_after_cancel: i64 = pinned
        .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
        .expect("original catalog still readable after cancel");
    assert_eq!(count_after_cancel, 2);

    // Release pinned SQLite reader, then hold a real Windows sharing-violation handle on library.sqlite3
    // (FILE_SHARE_READ | FILE_SHARE_WRITE without FILE_SHARE_DELETE, blocking MoveFileExW!).
    pinned.execute_batch("COMMIT;").expect("end pinned read");
    drop(pinned);

    // Ensure WAL/SHM sidecars exist alongside the live DB while we hold the sharing-violation handle.
    let wal_holder_conn = rusqlite::Connection::open(&db_path).expect("reopen to create WAL/SHM");
    wal_holder_conn
        .execute(
            "INSERT INTO tracks(title, title_key) VALUES('Live WAL Track', 'live wal track')",
            [],
        )
        .expect("write WAL track");
    // Open raw Win32 handle without FILE_SHARE_DELETE on library.sqlite3.
    let sharing_blocker = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&db_path)
        .expect("open sharing-violation blocker handle");
    drop(wal_holder_conn);

    // 4. Real Windows sharing violation during confirmed replacement:
    //    must fail cleanly and preserve a usable original DB/WAL/SHM set.
    let blocked_out = Command::new(&exe)
        .args(["--portable", "--restore"])
        .arg(&backup_path)
        .arg("--confirm-replace")
        .output()
        .expect("run restore under sharing violation");
    assert!(
        !blocked_out.status.success(),
        "restore under Windows sharing violation must fail"
    );
    let blocked_stderr = String::from_utf8_lossy(&blocked_out.stderr);
    assert!(
        blocked_stderr.contains("original database and sidecars"),
        "expected preservation message on sharing violation, got: {blocked_stderr}"
    );

    // Release the blocker and verify the original DB/WAL/SHM set is still completely intact & usable!
    drop(sharing_blocker);
    {
        let check_orig = rusqlite::Connection::open(&db_path).expect("original DB still usable");
        let orig_count: i64 = check_orig
            .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
            .expect("count original tracks after failed replacement");
        assert_eq!(orig_count, 3);
    }

    // 5. Verify restore respects the single-instance data-directory lock.
    let lock_path = data_dir.join("termfi.lock");
    let lock_blocker = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&lock_path)
        .expect("acquire exclusive lock handle");
    let locked_out = Command::new(&exe)
        .args(["--portable", "--restore"])
        .arg(&backup_path)
        .arg("--confirm-replace")
        .output()
        .expect("run restore while lock held");
    assert!(
        !locked_out.status.success(),
        "restore must respect data-directory lock"
    );
    assert!(
        String::from_utf8_lossy(&locked_out.stderr).contains("already owns data directory"),
        "expected AlreadyRunning error"
    );
    drop(lock_blocker);

    // 6. Successful retry with explicit confirmation ("yes" via stdin) restores history.
    let mut confirm_child = Command::new(&exe)
        .args(["--portable", "--restore"])
        .arg(&backup_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn confirmed restore");
    confirm_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"yes\n")
        .expect("write yes confirmation");
    let confirm_out = confirm_child.wait_with_output().expect("wait confirm");
    assert!(
        confirm_out.status.success(),
        "confirmed restore retry must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&confirm_out.stdout),
        String::from_utf8_lossy(&confirm_out.stderr)
    );

    // 7. Normal portable startup succeeds and restored history + Thai FTS are intact.
    let reopen = Command::new(&exe)
        .arg("--portable")
        .output()
        .expect("reopen after restore");
    assert!(reopen.status.success(), "reopen after restore must succeed");

    let restored = rusqlite::Connection::open(&db_path).expect("open restored catalog");
    let restored_tracks: i64 = restored
        .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))
        .expect("count restored tracks");
    let (title, heard_ms): (String, i64) = restored
        .query_row(
            "SELECT t.title, h.heard_ms FROM tracks t JOIN history h ON h.track_id = t.id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read restored history");
    let thai_hits: i64 = restored
        .query_row(
            "SELECT count(*) FROM substrings WHERE substrings MATCH '\"กลาง\"'",
            [],
            |r| r.get(0),
        )
        .expect("thai trigram on restored catalog");
    assert_eq!(restored_tracks, 1);
    assert_eq!(title, "Restored History Song");
    assert_eq!(heard_ms, 77_000);
    assert_eq!(thai_hits, 1);
}

#[test]
fn cli_portable_fails_when_dirty_marker_is_directory_and_recovers_after_removal() {
    let bin = env!("CARGO_BIN_EXE_termfi");
    let tmp = TempDir::new("portable_dirty_dir");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(bin, &exe).expect("copy binary");

    let data_dir = tmp.path.join("data");
    let dirty_dir = data_dir.join(".catalog.dirty");
    fs::create_dir_all(&dirty_dir).expect("create obstructing .catalog.dirty directory");

    // 1. Startup must fail with an actionable error when data/.catalog.dirty is a directory.
    let blocked = Command::new(&exe)
        .arg("--portable")
        .output()
        .expect("run portable exe with obstructing dirty directory");
    assert!(
        !blocked.status.success(),
        "startup must fail when .catalog.dirty cannot be written: stdout={}",
        String::from_utf8_lossy(&blocked.stdout)
    );
    let stderr = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        stderr.contains(".catalog.dirty") && stderr.contains("Remove any obstructing directory"),
        "expected actionable dirty-marker error, got: {stderr}"
    );
    assert!(
        dirty_dir.is_dir(),
        "obstructing directory must not be deleted"
    );

    // 2. Removing the obstructing directory allows normal portable startup to succeed.
    fs::remove_dir(&dirty_dir).expect("remove obstructing directory");

    let ok = Command::new(&exe)
        .arg("--portable")
        .output()
        .expect("run portable exe after removing obstruction");
    assert!(
        ok.status.success(),
        "startup must succeed after removing obstruction: stdout={} stderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        !dirty_dir.exists(),
        "dirty marker should be cleared on clean exit"
    );
}

#[test]
fn cli_portable_recovers_interrupted_restore_after_db_move_and_after_sidecar_move() {
    let bin = env!("CARGO_BIN_EXE_termfi");

    // 1. Interruption immediately after moving library.sqlite3 to its temporary park path.
    let tmp_db_only = TempDir::new("portable_interrupt_after_db");
    let exe1 = tmp_db_only.path.join("termfi.exe");
    fs::copy(bin, &exe1).expect("copy binary");

    assert!(
        Command::new(&exe1)
            .arg("--portable")
            .output()
            .expect("init catalog 1")
            .status
            .success()
    );

    let data1 = tmp_db_only.path.join("data");
    let db1 = data1.join("library.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db1).expect("seed catalog 1");
        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('Interrupted Track 1', 'interrupted track 1')",
            [],
        )
        .expect("insert track 1");
        let track_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'102030405060708090A0B0C0D0E0F001', ?1, 1700000020000, 55000, 'completed')",
            [track_id],
        )
        .expect("insert history 1");
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    // Simulate crash right after moving library.sqlite3 -> .termfi-restore-park-db-...
    let parked_db1 = data1.join(".termfi-restore-park-db-9001-1");
    let staged1 = data1.join("library.sqlite3.restored-9001-0");
    fs::write(&staged1, b"staged-placeholder").expect("write staged placeholder");
    fs::rename(&db1, &parked_db1).expect("move db1 to park path");
    assert!(
        !db1.exists(),
        "library.sqlite3 should be absent before restart"
    );

    let restart1 = Command::new(&exe1)
        .arg("--portable")
        .output()
        .expect("restart after db move interruption");
    assert!(
        restart1.status.success(),
        "restart after unambiguous db move interruption should recover: stdout={} stderr={}",
        String::from_utf8_lossy(&restart1.stdout),
        String::from_utf8_lossy(&restart1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&restart1.stdout).contains("recovery=RolledBackInterruptedRestore"),
        "expected RolledBackInterruptedRestore, got: {}",
        String::from_utf8_lossy(&restart1.stdout)
    );
    assert!(!parked_db1.exists(), "parked db should be moved back");
    {
        let conn = rusqlite::Connection::open(&db1).expect("open recovered db1");
        let (count, heard_ms): (i64, i64) = conn
            .query_row(
                "SELECT count(*), coalesce(sum(heard_ms), 0) FROM history",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("read recovered history 1");
        // Opening an empty catalog (count == 0) MUST fail this test.
        assert_eq!(count, 1, "original listening history must survive");
        assert_eq!(heard_ms, 55_000);
    }

    // 2. Interruption immediately after moving both library.sqlite3 and library.sqlite3-wal,
    //    with a committed listening-history row residing ONLY in the live WAL sidecar.
    let tmp_src = TempDir::new("portable_interrupt_wal_src");
    let exe_src = tmp_src.path.join("termfi.exe");
    fs::copy(bin, &exe_src).expect("copy src binary");
    assert!(
        Command::new(&exe_src)
            .arg("--portable")
            .output()
            .expect("init src catalog")
            .status
            .success()
    );

    let src_data = tmp_src.path.join("data");
    let src_db = src_data.join("library.sqlite3");
    let src_wal = src_data.join("library.sqlite3-wal");

    // Seed baseline row, pin a reader so the second history row stays exclusively in -wal.
    let pinned = rusqlite::Connection::open(&src_db).expect("open pinned reader");
    pinned
        .execute(
            "INSERT INTO tracks(title, title_key) VALUES('Base Track', 'base track')",
            [],
        )
        .expect("insert base track");
    let base_id = pinned.last_insert_rowid();
    pinned
        .execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'202030405060708090A0B0C0D0E0F001', ?1, 1700000021000, 30000, 'completed')",
            [base_id],
        )
        .expect("insert base history");
    let _ = pinned.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

    pinned
        .execute_batch("BEGIN DEFERRED;")
        .expect("pin WAL snapshot");
    let _: i64 = pinned
        .query_row("SELECT count(*) FROM history", [], |r| r.get(0))
        .expect("hold snapshot");

    let writer_conn = rusqlite::Connection::open(&src_db).expect("open writer for WAL row");
    writer_conn
        .execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'202030405060708090A0B0C0D0E0F002', ?1, 1700000022000, 88000, 'completed')",
            [base_id],
        )
        .expect("insert WAL-only history");
    drop(writer_conn);
    assert!(
        src_wal.is_file(),
        "live WAL file must exist with uncommitted checkpoint"
    );

    // A restore must see the same committed snapshot even while a reader pins the WAL.
    let target = TempDir::new("restore_live_wal");
    let target_exe = target.path.join("termfi.exe");
    fs::copy(bin, &target_exe).unwrap();
    let result = Command::new(target_exe)
        .args(["--portable", "--restore"])
        .arg(&src_db)
        .arg("--confirm-replace")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let restored = rusqlite::Connection::open(target.path.join("data/library.sqlite3")).unwrap();
    assert_eq!(
        restored
            .query_row("SELECT count(*) FROM history", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );

    // Snapshot the live DB + WAL directly into a second portable directory's parked paths.
    let tmp_sidecar = TempDir::new("portable_interrupt_after_sidecar");
    let exe2 = tmp_sidecar.path.join("termfi.exe");
    fs::copy(bin, &exe2).expect("copy binary 2");
    let data2 = tmp_sidecar.path.join("data");
    fs::create_dir_all(&data2).expect("create data2");
    let parked_db2 = data2.join(".termfi-restore-park-db-9002-1");
    let parked_wal2 = data2.join(".termfi-restore-park-wal-9002-2");
    fs::copy(&src_db, &parked_db2).expect("copy live db to parked path");
    fs::copy(&src_wal, &parked_wal2).expect("copy live wal to parked path");

    pinned
        .execute_batch("COMMIT;")
        .expect("release pinned snapshot");
    drop(pinned);

    let db2 = data2.join("library.sqlite3");
    assert!(
        !db2.exists(),
        "library.sqlite3 must be absent before restart"
    );

    let restart2 = Command::new(&exe2)
        .arg("--portable")
        .output()
        .expect("restart after sidecar move interruption");
    assert!(
        restart2.status.success(),
        "restart after unambiguous DB+WAL move interruption should recover: stdout={} stderr={}",
        String::from_utf8_lossy(&restart2.stdout),
        String::from_utf8_lossy(&restart2.stderr)
    );
    assert!(!parked_db2.exists(), "parked db2 should be moved back");
    assert!(!parked_wal2.exists(), "parked wal2 should be moved back");

    {
        let conn = rusqlite::Connection::open(&db2).expect("open recovered db2");
        let (count, sum_heard): (i64, i64) = conn
            .query_row(
                "SELECT count(*), coalesce(sum(heard_ms), 0) FROM history",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("read recovered history 2");
        // Both base (30_000) and WAL-only (88_000) history rows MUST be intact.
        assert_eq!(
            count, 2,
            "both base and WAL-only listening history rows must survive"
        );
        assert_eq!(sum_heard, 118_000);
    }
}

#[test]
fn cli_portable_rejects_unpaired_sidecars() {
    for live in [false, true] {
        let tmp = TempDir::new("unpaired");
        let exe = tmp.path.join("termfi.exe");
        fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
        let run = || Command::new(&exe).arg("--portable").output().unwrap();
        let data = tmp.path.join("data");
        let db = data.join("library.sqlite3");
        let wal = if live {
            assert!(run().status.success());
            data.join(".termfi-restore-park-wal-123-2")
        } else {
            fs::create_dir_all(&data).unwrap();
            data.join("library.sqlite3-wal")
        };
        let before = fs::read(&db).ok();
        fs::write(&wal, b"unpaired WAL").unwrap();
        let result = run();
        assert!(!result.status.success(), "{result:?}");
        assert_eq!(fs::read(&db).ok(), before);
        assert_eq!(fs::read(wal).unwrap(), b"unpaired WAL");
    }
}

#[test]
fn cli_portable_rejects_uncertain_interrupted_restore_and_reports_failed_rollback_move() {
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    let bin = env!("CARGO_BIN_EXE_termfi");

    // Case A: Uncertain state (both live library.sqlite3 and parked db exist).
    let tmp_uncertain = TempDir::new("portable_interrupt_uncertain");
    let exe_a = tmp_uncertain.path.join("termfi.exe");
    fs::copy(bin, &exe_a).expect("copy binary");
    assert!(
        Command::new(&exe_a)
            .arg("--portable")
            .output()
            .expect("init uncertain")
            .status
            .success()
    );

    let data_a = tmp_uncertain.path.join("data");
    let db_a = data_a.join("library.sqlite3");
    let parked_a = data_a.join(".termfi-restore-park-db-9003-1");
    fs::write(&parked_a, b"PARKED-DB-SENTINEL").expect("write parked db sentinel");
    let db_a_before = fs::read(&db_a).expect("read live db before");

    let out_a = Command::new(&exe_a)
        .arg("--portable")
        .output()
        .expect("run on uncertain interrupted restore");
    assert!(
        !out_a.status.success(),
        "uncertain interrupted restore must exit non-zero"
    );
    let stderr_a = String::from_utf8_lossy(&out_a.stderr);
    assert!(
        stderr_a.contains("incomplete catalog restore")
            && stderr_a.contains(".termfi-restore-park-db-9003-1")
            && stderr_a.contains("library.sqlite3"),
        "expected recovery file paths in stderr, got: {stderr_a}"
    );
    assert_eq!(fs::read(&parked_a).unwrap(), b"PARKED-DB-SENTINEL");
    assert_eq!(fs::read(&db_a).unwrap(), db_a_before);

    // Case B: Rollback move fails due to Windows sharing violation on the parked DB file.
    let tmp_fail = TempDir::new("portable_interrupt_rb_fail");
    let exe_b = tmp_fail.path.join("termfi.exe");
    fs::copy(bin, &exe_b).expect("copy binary");
    assert!(
        Command::new(&exe_b)
            .arg("--portable")
            .output()
            .expect("init rb fail")
            .status
            .success()
    );

    let data_b = tmp_fail.path.join("data");
    let db_b = data_b.join("library.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db_b).expect("seed db_b");
        conn.execute(
            "INSERT INTO tracks(title, title_key) VALUES('Locked Park Track', 'locked park track')",
            [],
        )
        .expect("insert track");
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO history(play_token, track_id, started_ms, heard_ms, reason) \
             VALUES(X'302030405060708090A0B0C0D0E0F001', ?1, 1700000025000, 61000, 'completed')",
            [id],
        )
        .expect("insert history");
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    let parked_b = data_b.join(".termfi-restore-park-db-9004-1");
    fs::rename(&db_b, &parked_b).expect("park db_b");

    // Hold a real Windows handle without FILE_SHARE_DELETE on parked_b so rollback MoveFileExW fails.
    let blocker = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&parked_b)
        .expect("lock parked_b");

    let out_b = Command::new(&exe_b)
        .arg("--portable")
        .output()
        .expect("run when rollback move is blocked");
    assert!(
        !out_b.status.success(),
        "failed rollback move must exit non-zero"
    );
    let stderr_b = String::from_utf8_lossy(&out_b.stderr);
    assert!(
        stderr_b.contains("rollback move failed")
            && stderr_b.contains(".termfi-restore-park-db-9004-1"),
        "stderr must identify the file that failed to move, got: {stderr_b}"
    );
    assert!(parked_b.is_file(), "parked db must remain preserved");
    assert!(
        !db_b.exists(),
        "startup must NEVER create an empty library.sqlite3 when rollback fails"
    );

    // Once the handle is released, next restart recovers the original catalog with its history intact.
    drop(blocker);
    let ok_b = Command::new(&exe_b)
        .arg("--portable")
        .output()
        .expect("restart after releasing blocker");
    assert!(
        ok_b.status.success(),
        "restart after releasing blocker must succeed"
    );
    let conn = rusqlite::Connection::open(&db_b).expect("open recovered db_b");
    let heard: i64 = conn
        .query_row("SELECT heard_ms FROM history", [], |r| r.get(0))
        .expect("history intact after delayed rollback");
    assert_eq!(heard, 61_000);
}

#[test]
fn cli_portable_rename_preserves_track_identity_across_restart() {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandleEx,
    };

    let tmp = TempDir::new("identity_restart");
    let exe = tmp.path.join("termfi.exe");
    fs::copy(env!("CARGO_BIN_EXE_termfi"), &exe).unwrap();
    let launch = || Command::new(&exe).arg("--portable").output().unwrap();
    let init = launch();
    assert!(
        init.status.success(),
        "initial launch failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let db = tmp.path.join("data/library.sqlite3");
    let music = tmp.path.join("music");
    fs::create_dir_all(&music).unwrap();
    fs::write(music.join("a.wav"), include_bytes!("fixtures/wav-bare.bin")).unwrap();
    let path_blob: Vec<u8> = music
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect();
    let dir = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&music)
        .unwrap();
    let mut info = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(dir.as_raw_handle()),
            FileIdInfo,
            (&raw mut info).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
        .unwrap();
    }
    drop(dir);
    let mut key = [0u8; 24];
    key[..8].copy_from_slice(&info.VolumeSerialNumber.to_le_bytes());
    key[8..].copy_from_slice(&info.FileId.Identifier);
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO roots(path,volume,label,state) VALUES(?,?,?,'online')",
            rusqlite::params![path_blob, key.as_slice(), "Music"],
        )
        .unwrap();
    }

    let scanned = launch();
    assert!(
        scanned.status.success(),
        "initial scan failed: {}",
        String::from_utf8_lossy(&scanned.stderr)
    );
    let (track, old_rel): (i64, Vec<u8>) = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row(
            "SELECT track_id,rel FROM locations WHERE state='present'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        conn.execute("INSERT INTO playlists VALUES(1,'List',0)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO playlist_tracks(id,playlist_id,track_id,pos) VALUES(7,1,?,0)",
            [track],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
             VALUES(X'01',?,1,1,'completed')",
            [track],
        )
        .unwrap();
        conn.execute("INSERT INTO favorites VALUES(?,1)", [track])
            .unwrap();
    }

    fs::rename(music.join("a.wav"), music.join("b.wav")).unwrap();
    let rescanned = launch();
    assert!(
        rescanned.status.success(),
        "rescan failed: {}",
        String::from_utf8_lossy(&rescanned.stderr)
    );
    let new_rel: Vec<u8> = std::ffi::OsStr::new("b.wav")
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let tracks: i64 = conn
        .query_row("SELECT count(*) FROM tracks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tracks, 1);
    let moved_track: i64 = conn
        .query_row(
            "SELECT track_id FROM locations WHERE rel=? AND state='present'",
            [new_rel],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(moved_track, track);
    let old_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM locations WHERE rel=?)",
            [old_rel],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !old_exists,
        "old location binding must be updated, not duplicated"
    );
    let playlist_track: i64 = conn
        .query_row(
            "SELECT track_id FROM playlist_tracks WHERE id=7",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let history_track: i64 = conn
        .query_row("SELECT track_id FROM history", [], |row| row.get(0))
        .unwrap();
    let favorite_track: i64 = conn
        .query_row("SELECT track_id FROM favorites", [], |row| row.get(0))
        .unwrap();
    assert_eq!(playlist_track, track);
    assert_eq!(history_track, track);
    assert_eq!(favorite_track, track);
    drop(conn);

    let source = music.join("b.wav");
    for name in ["c.wav", "d.wav"] {
        fs::copy(&source, music.join(name)).unwrap();
    }
    fs::rename(&source, tmp.path.join("outside")).unwrap();
    assert!(launch().status.success());
    let conn = rusqlite::Connection::open(&db).unwrap();
    let count = || {
        conn.query_row("SELECT count(*) FROM tracks", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let new: i64 = conn
        .query_row(
            "SELECT min(track_id) FROM locations WHERE state='present'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let relink = |answer: &str| {
        let mut child = Command::new(&exe)
            .args(["--portable", "--relink"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{answer}").unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(relink("no").status.success());
    assert_eq!(count(), 3);
    let confirmed = relink(&format!("relink {track} {new}"));
    assert!(confirmed.status.success(), "{confirmed:?}");
    assert_eq!(count(), 2);
    assert_eq!(
        conn.query_row(
            "SELECT track_id FROM locations JOIN history USING(track_id)
        WHERE state='present'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        track
    );
}
