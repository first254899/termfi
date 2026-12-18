use super::*;
use crate::db::Catalog;
use crate::library::{Effect, reconcile, watch::Monitor};
use std::sync::atomic::AtomicUsize;

// One black grayscale pixel, independently hashed with Python hashlib.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const HASH: &str = "eaa4a94ea300e0d2c775968cbe42f0b5b51ceafdeb73d64e9efddf6d4e880865";

fn id3(pictures: &[(u8, &[u8])]) -> Vec<u8> {
    let mut frames = b"TIT2\0\0\0\x06\0\0\0Orbit".to_vec();
    for &(kind, data) in pictures {
        frames.extend(b"APIC");
        frames.extend(((data.len() + 13) as u32).to_be_bytes());
        frames.extend(b"\0\0\0image/png\0");
        frames.extend([kind, 0]);
        frames.extend(data);
    }
    let mut bytes = b"ID3\x03\0\0".to_vec();
    bytes.extend([21, 14, 7, 0].map(|n| ((frames.len() >> n) & 127) as u8));
    bytes.extend(frames);
    bytes.extend(&include_bytes!("../../../tests/fixtures/mp3-bare.bin")[20..]);
    bytes
}

#[test]
fn artwork_formats_share_one_file() {
    use lofty::picture::{Picture, PictureType};
    use lofty::tag::{Tag, TagExt, TagType};
    let f = Fixture::new();
    let scanner = f.scanner();
    for (name, ty) in [
        ("mp3", TagType::Id3v2),
        ("adts", TagType::Id3v2),
        ("wav", TagType::Id3v2),
        ("flac", TagType::VorbisComments),
        ("vorbis", TagType::VorbisComments),
        ("opus", TagType::VorbisComments),
        ("aac", TagType::Mp4Ilst),
        ("alac", TagType::Mp4Ilst),
    ] {
        let mut tag = Tag::new(ty);
        let mut picture = Picture::from_reader(&mut &PNG[..]).unwrap();
        picture.set_pic_type(PictureType::CoverFront);
        tag.push_picture(picture);
        let mut bytes =
            io::Cursor::new(fs::read(format!("tests/fixtures/{name}-bare.bin")).unwrap());
        tag.save_to(&mut bytes, Default::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let path = f.root.path.join(format!("{name}.mp3"));
        fs::write(&path, bytes.get_ref()).unwrap();
        assert!(scanner.run(&f.root).unwrap().0);
        assert_eq!(
            f.count("SELECT count(*) FROM tracks WHERE art_key IS NULL"),
            0,
            "{name}"
        );
        assert_eq!(fs::read(path).unwrap(), bytes.into_inner());
    }
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 8);
    assert_eq!(fs::read_dir(&scanner.art_dir).unwrap().count(), 1);
    assert_eq!(fs::read(scanner.art_dir.join(HASH)).unwrap(), PNG);
}

#[test]
fn artwork_atomic_failure_repair_and_idle_cleanup() {
    let mut f = Fixture::new();
    let path = f.root.path.join("เพลง.mp3");
    let bytes = id3(&[(3, PNG)]);
    fs::write(&path, &bytes).unwrap();
    let dir = f.temp.0.join("art");
    let target = dir.join(HASH);
    fs::create_dir_all(&target).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks WHERE art_key IS NULL AND title='Orbit' AND play_issue IS NULL"),1);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_dir(&target).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().1.contains("1 same"));
    assert_eq!(fs::read(&target).unwrap(), PNG);
    let orphan = dir.join("f".repeat(64));
    fs::write(&orphan, PNG).unwrap();
    fs::write(dir.join(".termfi.tmp.2.4"), b"interrupted").unwrap();
    fs::write(dir.join("unrelated"), b"keep").unwrap();
    fs::write(&target, &PNG[..21]).unwrap();
    crate::library::run(
        &mut f.writer,
        &f.temp.0.join("library.sqlite3"),
        false,
        String::new(),
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), PNG);
    assert!(!orphan.exists());
    assert!(!dir.join(".termfi.tmp.2.4").exists());
    assert_eq!(fs::read(dir.join("unrelated")).unwrap(), b"keep");
    art::prune(&f.db, &dir, 0).unwrap();
    assert!(!target.exists());
    assert_eq!(f.count("SELECT count(art_key) FROM tracks"), 1);
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(fs::read(target).unwrap(), PNG);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn artwork_compressed_apic_is_skipped_without_losing_text() {
    // zlib-compressed APIC containing the same 1x1 PNG as above.
    let compressed = [
        0, 0, 0, 80, 120, 156, 99, 200, 204, 77, 76, 79, 213, 47, 200, 75, 103, 96, 102, 232, 12,
        240, 115, 231, 229, 146, 226, 98, 96, 96, 224, 245, 244, 112, 9, 98, 96, 96, 96, 4, 97, 14,
        6, 6, 6, 6, 171, 186, 217, 161, 12, 12, 12, 92, 158, 46, 142, 33, 21, 115, 146, 19, 24, 24,
        24, 152, 24, 24, 61, 214, 47, 41, 4, 201, 122, 186, 250, 185, 172, 115, 74, 104, 2, 0, 104,
        83, 16, 14,
    ];
    let mut bytes = id3(&[(3, &compressed[13..])]);
    let frame = 10 + 16;
    bytes[frame + 9] = 0x80;
    bytes[frame + 10..frame + 10 + compressed.len()].copy_from_slice(&compressed);
    let f = Fixture::new();
    fs::write(f.root.path.join("compressed.mp3"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks WHERE title='Orbit' AND art_key IS NULL AND play_issue IS NULL"),1);
}

#[test]
fn artwork_idle_eviction_uses_access_order() {
    let f = Fixture::new();
    let dir = f.temp.0.join("art");
    fs::create_dir(&dir).unwrap();
    for (digit, age) in [("a", 60), ("b", 120)] {
        let name = digit.repeat(64);
        let path = dir.join(&name);
        fs::write(&path, PNG).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_accessed(std::time::SystemTime::now() - Duration::from_secs(age)),
            )
            .unwrap();
        write(&f.writer, move |tx| {
            tx.execute(
                "INSERT INTO tracks(title,title_key,art_key) VALUES('test','test',?)",
                [name],
            )?;
            Ok(())
        })
        .unwrap();
    }
    art::prune(&f.db, &dir, PNG.len() as i64).unwrap();
    assert!(dir.join("a".repeat(64)).exists());
    assert!(!dir.join("b".repeat(64)).exists());
    assert_eq!(f.count("SELECT count(art_key) FROM tracks"), 2);
}

#[test]
fn artwork_front_priority_fallback_and_size_boundary() {
    let f = Fixture::new();
    let path = f.root.path.join("apic.mp3");
    let scanner = f.scanner();
    let pad = |total: usize| {
        let mut padded = PNG[..33].to_vec();
        let size = total - PNG.len() - 12;
        padded.extend((size as u32).to_be_bytes());
        padded.extend(b"paDd");
        padded.resize(size + 41, 0);
        padded.extend(crc32fast::hash(&padded[37..]).to_be_bytes());
        padded.extend(&PNG[33..]);
        padded
    };
    let padded = pad(crate::audio::probe::LIMIT);
    let oversized = pad(crate::audio::probe::LIMIT + 1);
    let mut corrupt = PNG.to_vec();
    corrupt[43] ^= 1;
    for (pics, expected) in [
        (vec![(4, padded.as_slice()), (3, PNG)], Some(PNG)),
        (vec![(4, PNG), (3, &corrupt)], Some(PNG)),
        (vec![(3, padded.as_slice())], Some(padded.as_slice())),
        (vec![(3, &PNG[..49])], None),
        (vec![(3, &corrupt)], None),
        (vec![(3, &oversized)], None),
        (vec![(3, b"\xff\xd8\xff\xe0\xff\xff\xff\xd9")], None),
        (vec![], None),
    ] {
        fs::write(&path, id3(&pics)).unwrap();
        assert!(scanner.run(&f.root).unwrap().0);
        let name: Option<String> =
            f.db.query_row(
                "SELECT art_key FROM tracks WHERE title='Orbit' AND play_issue IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| panic!("{:?}", super::super::tags::read(&path)));
        assert!(
            name.map(|n| fs::read(scanner.art_dir.join(n)).unwrap())
                .as_deref()
                == expected
        );
    }
}

#[test]
fn startup_enriches_unchanged_discovery_rows_and_retries_locked_files() {
    let mut f = Fixture::new();
    let path = f.root.path.join("legacy.flac");
    let bytes = include_bytes!("../../../tests/fixtures/flac-tagged.bin");
    fs::write(&path, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let id = f.count("SELECT id FROM tracks");
    write(&f.writer, move |tx| {
        tx.execute_batch(
            "DELETE FROM search_docs;
             DELETE FROM track_artists;
             UPDATE tracks SET title='legacy',title_key='legacy',album_id=NULL,codec=NULL;",
        )?;
        tx.execute("INSERT INTO favorites VALUES(?,1)", [id])?;
        Ok(())
    })
    .unwrap();
    let locked = f.root.path.join("locked.flac");
    fs::write(&locked, bytes).unwrap();
    let handle = File::options()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .unwrap();
    crate::library::run(
        &mut f.writer,
        &f.temp.0.join("library.sqlite3"),
        false,
        String::new(),
    )
    .unwrap();
    assert_eq!(
        f.count("SELECT id FROM tracks JOIN favorites ON track_id=id WHERE title='Orbit'"),
        id
    );
    assert_eq!(
        f.count("SELECT count(*) FROM tracks WHERE play_issue='Cannot read file'"),
        1
    );
    drop(handle);
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(
        f.count("SELECT count(*) FROM tokens WHERE tokens MATCH 'orbit'"),
        2
    );
}

#[test]
fn media_oracle() {
    let f = Fixture::new();
    for (name, container, codec, depth) in [
        ("mp3", "MP3", "MP3", None),
        ("wav", "WAV", "PCM", Some(16)),
        ("flac", "FLAC", "FLAC", Some(16)),
        ("adts", "ADTS", "AAC", None),
        ("aac", "MP4", "AAC", None),
        ("alac", "MP4", "ALAC", Some(16)),
        ("vorbis", "Ogg", "Vorbis", None),
        ("opus", "Ogg", "Opus", None),
    ] {
        for suffix in ["bare", "tagged"] {
            let stem = format!("{name}-{suffix}");
            let file = PathBuf::from(format!("{stem}.mp3"));
            let bytes = fs::read(format!("tests/fixtures/{stem}.bin")).unwrap();
            let path = f.root.path.join(&file);
            fs::write(&path, &bytes).unwrap();
            assert!(f.scanner().run(&f.root).unwrap().0);
            assert_eq!(fs::read(&path).unwrap(), bytes);
            let tagged = suffix == "tagged";
            let title = if tagged { "Orbit" } else { &stem };
            let body = if tagged {
                format!("orbit\nnova\nsky\n{stem}")
            } else {
                format!("{stem}\n{stem}")
            };
            let rate = if name == "opus" { 48000 } else { 44100 };
            let matches:bool=f.db.query_row("SELECT EXISTS(SELECT 1 FROM tracks t JOIN locations l ON l.track_id=t.id
                JOIN search_docs d ON d.track_id=t.id LEFT JOIN albums a ON a.id=t.album_id
                LEFT JOIN track_artists ta ON ta.track_id=t.id LEFT JOIN artists ar ON ar.id=ta.artist_id
                WHERE rel=? AND t.title=? AND container=? AND codec=? AND valid_bits IS ? AND channels=1
                AND rate_hz=? AND (play_issue IS NOT NULL)=? AND d.body=? AND a.title IS ? AND ar.name IS ?)",
                params![blob(&file),title,container,codec,depth,rate,name=="opus",body,tagged.then_some("Sky"),tagged.then_some("Nova")],|r|r.get(0)).unwrap();
            assert!(matches, "{stem} {:?}", super::super::tags::read(&path));
        }
    }
}

#[test]
fn retag_updates_both_indexes_and_failure_keeps_good_fields() {
    let f = Fixture::new();
    let path = f.root.path.join("Stem.flac");
    let fields = [
        "TITLE= First  Song ",
        "ARTIST=Élan",
        "ARTIST=E\u{301}LAN",
        "ARTIST=Two",
        "ALBUMARTIST=Group",
        "ALBUM=Record",
        "GENRE=Jazz",
        "GENRE=JAZZ",
        "DATE=2021",
        "TRACKNUMBER= 3 ",
        "DISCNUMBER=2",
        "REPLAYGAIN_TRACK_GAIN=-2.5 dB",
        "REPLAYGAIN_TRACK_PEAK=1.03",
        "REPLAYGAIN_ALBUM_GAIN=NaN",
        "REPLAYGAIN_ALBUM_PEAK=-1",
    ];
    fs::write(&path, flac(&fields)).unwrap();
    let scan = || assert!(f.scanner().run(&f.root).unwrap().0);
    scan();
    assert_eq!(
        f.count(
            "SELECT count(*) FROM tracks WHERE title='First  Song' AND title_key='first song'
        AND track_gain_db=-2.5 AND track_peak=1.03 AND album_gain_db IS NULL AND album_peak IS NULL
        AND year=2021 AND track_no=3 AND disc_no=2"
        ),
        1
    );
    assert_eq!(
        f.count(
            "SELECT count(*) FROM search_docs WHERE body='first song
élan
two
group
record
jazz
stem'"
        ),
        1
    );
    assert_eq!(f.count("SELECT count(*) FROM track_artists JOIN artists ON id=artist_id WHERE pos=1 AND name='Two'"),1);
    assert_eq!(f.count("SELECT count(*) FROM albums JOIN artists ON artists.id=album_artist_id WHERE name='Group'"),1);
    assert_eq!(f.count("SELECT count(*) FROM track_genres"), 1);
    let id = f.count("SELECT id FROM tracks");
    fs::write(&path, b"ID3\x04\0\0\x7f\x7f\x7f\x7f").unwrap();
    scan();
    assert_eq!(
        f.count(
            "SELECT count(*) FROM tracks WHERE title_key='first song' AND play_issue IS NOT NULL"
        ),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM tokens WHERE tokens MATCH 'first'"),
        1
    );
    fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/flac-tagged.bin"),
    )
    .unwrap();
    scan();
    assert_eq!(
        f.count("SELECT id FROM tracks WHERE play_issue IS NULL AND track_gain_db IS NULL"),
        id
    );
    assert_eq!(f.count("SELECT count(*) FROM track_genres"), 0);
    for index in ["tokens", "substrings"] {
        assert_eq!(
            f.count(&format!(
                "SELECT count(*) FROM {index} WHERE {index} MATCH 'first'"
            )),
            0
        );
        assert_eq!(
            f.count(&format!(
                "SELECT rowid FROM {index} WHERE {index} MATCH 'orbit'"
            )),
            id
        );
    }
}

fn flac(fields: &[&str]) -> Vec<u8> {
    let bare = include_bytes!("../../../tests/fixtures/flac-bare.bin");
    let mut bytes = bare[..56].to_vec();
    bytes.extend((fields.len() as u32).to_le_bytes());
    for field in fields {
        bytes.extend((field.len() as u32).to_le_bytes());
        bytes.extend(field.as_bytes());
    }
    let length = (bytes.len() - 46) as u32;
    bytes[43..46].copy_from_slice(&length.to_be_bytes()[1..]);
    bytes.extend(&bare[60..]);
    bytes
}

#[test]
fn shared_release_keeps_display_and_search_in_sync() {
    let f = Fixture::new();
    for album in ["First", "Second"] {
        fs::write(
            f.root.path.join(format!("{album}.flac")),
            flac(&[
                "MUSICBRAINZ_ALBUMID=12345678-1234-4321-9876-123456789abc",
                &format!("ALBUM={album}"),
                &format!("ALBUMARTIST={album} Band"),
            ]),
        )
        .unwrap();
        assert!(f.scanner().run(&f.root).unwrap().0);
    }
    assert_eq!(f.count("SELECT count(*) FROM albums"), 1);
    assert_eq!(
        f.count(
            "SELECT count(*) FROM search_docs WHERE instr(body,'first band'||char(10)||'first')>0"
        ),
        2
    );
}

struct Fixture {
    writer: CatalogWriter,
    db: Connection,
    root: Root,
    temp: Temp,
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "termfi_walk_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let temp = Temp(path);
        let music = temp.0.join("เพลง");
        fs::create_dir(&music).unwrap();
        let path = temp.0.join("library.sqlite3");
        let writer = CatalogWriter::start(&path, &temp.0.join("backups")).unwrap();
        let db = Catalog::open_reader(&path).unwrap();
        let root = add(&writer, &db, music).unwrap();
        Self {
            writer,
            db,
            root,
            temp,
        }
    }

    fn scanner(&self) -> Scanner<'_> {
        Scanner {
            art_dir: self.temp.0.join("art"),
            writer: &self.writer,
            db: &self.db,
            cancel: Arc::default(),
            progress: &|_| {},
        }
    }

    fn count(&self, sql: &str) -> i64 {
        self.db.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

fn silent_wav(seconds: u32) -> Vec<u8> {
    let len = 44100u32 * 2 * seconds;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + len).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(44100u32.to_le_bytes());
    wav.extend(88200u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(len.to_le_bytes());
    wav.resize(44 + len as usize, 0);
    wav
}

#[test]
fn session_recovers_malformed_preferences_without_overwriting_them() {
    use crate::app::{events::AppState, playback::Client};
    let f = Fixture::new();
    let config = f.temp.0.join("config.toml");
    let db = f.temp.0.join("library.sqlite3");
    fs::write(f.root.path.join("blocked.wav"), silent_wav(2)).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = f.count("SELECT id FROM tracks");
    let invalid = "version=1\nvolume=500\n[output]\nstrict=true";
    fs::write(&config, invalid).unwrap();
    fs::write(f.temp.0.join("config.toml.bak"), "version=1\nvolume=25").unwrap();
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        let client = Client::start(scope, &db, &mut app, &f.writer);
        assert_eq!(app.volume, 25);
        assert!(app.status_notice.as_ref().unwrap().contains("disabled"));
        app.status_notice = None;
        client.poll(&mut app, &mut vec![Effect::LoadTrack(track)]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !app
            .status_notice
            .as_deref()
            .is_some_and(|s| s.contains("Playback disabled"))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "{:?}",
                app.status_notice
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            client.poll(&mut app, &mut vec![]);
        }
        assert_eq!(app.transport, crate::app::events::TransportStatus::Paused);
        app.volume = 40;
        client.poll(&mut app, &mut vec![Effect::SetVolume(40)]);
    });
    assert_eq!(fs::read_to_string(config).unwrap(), invalid);
}

#[test]
fn future_preferences_disable_playback_even_without_backup() {
    use crate::app::{events::AppState, playback::Client};
    let f = Fixture::new();
    fs::write(f.temp.0.join("config.toml"), "version=999").unwrap();
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        let _client = Client::start(
            scope,
            &f.temp.0.join("library.sqlite3"),
            &mut app,
            &f.writer,
        );
        assert!(
            app.status_notice
                .as_ref()
                .unwrap()
                .contains("Playback disabled")
        );
        assert!(app.settings.iter().all(|row| row.key != "ReplayGain"));
    });
}

#[test]
#[ignore = "silent session restore on TERMFI_TEST_OUTPUT"]
fn native_session_restore() {
    use crate::app::{
        events::{AppState, TransportStatus},
        playback, queue,
    };
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let f = Fixture::new();
    fs::write(f.root.path.join("session.wav"), silent_wav(45)).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = f.count("SELECT id FROM tracks");
    let db = f.temp.0.join("library.sqlite3");
    let cursor = || f.count("SELECT position_ms FROM session");
    for restore in [false, true] {
        let saved = cursor();
        std::thread::scope(|scope| {
            let mut app = AppState::new_mock(String::new(), false);
            app.live_browse = true;
            let audio = playback::Client::start(scope, &db, &mut app, &f.writer);
            let mut client = queue::Client::start(scope, &f.writer, &mut app);
            let mut wait = |state: &mut AppState,
                            mut effects: Vec<Effect>,
                            status: TransportStatus,
                            seconds: u32| {
                let deadline = Instant::now() + Duration::from_secs(20);
                loop {
                    client.poll(state, &mut effects);
                    audio.poll(state, &mut effects);
                    effects.clear();
                    if state.queue_state.pending.is_none()
                        && state.transport == status
                        && state.position_sec >= seconds
                        && state.device_id == id
                        && (seconds != 5 || cursor() >= 4900)
                    {
                        println!(
                            "{status:?} at {} s, saved {} ms, {} {}",
                            state.position_sec,
                            cursor(),
                            state.active_device,
                            state.signal
                        );
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "{:?} {:?} {}",
                        state.status_notice,
                        state.transport,
                        cursor()
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            use TransportStatus::*;
            if !restore {
                app.volume = 35;
                app.settings[0].value = "amber".into();
                wait(
                    &mut app,
                    vec![
                        Effect::SetVolume(35),
                        Effect::SelectDevice { name: id.clone() },
                    ],
                    Idle,
                    0,
                );
                app.request_queue(queue::Edit::Start(track));
                wait(&mut app, vec![], Playing, 5);
                wait(&mut app, vec![Effect::TogglePlayback], Paused, 5);
                wait(&mut app, vec![Effect::SeekDeltaSec(5)], Paused, 10);
            } else {
                assert_eq!(app.volume, 35);
                assert_eq!(app.settings[0].value, "amber");
                wait(&mut app, vec![], Paused, 10);
                assert_eq!(app.position_sec as i64, saved / 1000);
                assert_eq!(
                    app.playing_id,
                    Some(f.count("SELECT entry_id FROM session"))
                );
                assert_eq!(f.count("SELECT count(*) FROM history"), 1);
                wait(
                    &mut app,
                    vec![Effect::TogglePlayback],
                    Playing,
                    (saved / 1000 + 1) as u32,
                );
            }
        });
        if restore {
            assert!(cursor() > saved);
        } else {
            assert!(cursor() >= 10000);
        }
    }
}

#[test]
#[ignore = "silent shared join on TERMFI_TEST_OUTPUT"]
fn native_gapless_join() {
    use crate::app::{
        events::{AppState, TransportStatus},
        playback, queue,
    };
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let f = Fixture::new();
    fs::write(f.root.path.join("join.wav"), silent_wav(2)).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    f.writer
        .execute_sync(crate::db::writer::WritePriority::Interactive, |tx| {
            tx.execute_batch(
                "INSERT INTO queue_entries SELECT 1,id,0 FROM tracks;
            INSERT INTO queue_entries SELECT 2,id,1 FROM tracks;
            UPDATE session SET entry_id=1;",
            )
        })
        .unwrap();
    let db = f.temp.0.join("library.sqlite3");
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        let audio = playback::Client::start(scope, &db, &mut app, &f.writer);
        let mut client = queue::Client::start(scope, &f.writer, &mut app);
        let mut effects = vec![Effect::SelectDevice { name: id.clone() }];
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut started = false;
        let mut joined = false;
        loop {
            client.poll(&mut app, &mut effects);
            audio.poll(&mut app, &mut effects);
            effects.clear();
            if app.queue_state.pending.is_none() && app.device_id == id {
                if !started && app.transport == TransportStatus::Paused {
                    started = true;
                    effects.push(Effect::TogglePlayback);
                } else if !joined
                    && app.playing_id == Some(2)
                    && app.transport == TransportStatus::Playing
                {
                    println!("{} {}", app.active_device, app.signal);
                    assert!(app.signal.contains("gapless"));
                    assert_eq!(f.count("SELECT entry_id FROM session"), 2);
                    joined = true;
                } else if joined
                    && app.transport == TransportStatus::Idle
                    && app.playing_id.is_none()
                {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "{:?} {:?} {:?}",
                app.playing_id,
                app.transport,
                app.status_notice
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    assert_eq!(
        f.count(
            "SELECT count(*) FROM history WHERE reason='ended' AND heard_ms BETWEEN 1999 AND 2001"
        ),
        2
    );
}

#[test]
#[ignore = "silent queue test on TERMFI_TEST_OUTPUT"]
fn native_queue_transport() {
    use crate::app::{
        events::{Action, AppState, Event, FocusPane, Route, RouteFrame, TransportStatus, reduce},
        playback, queue,
    };
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let f = Fixture::new();
    let path = f.root.path.join("queue.wav");
    let wav = silent_wav(30);
    fs::write(&path, &wav).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = f.count("SELECT id FROM tracks");
    let db = f.temp.0.join("library.sqlite3");
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.route_stack = vec![RouteFrame::top_level(Route::Queue)];
        app.focus = FocusPane::Content;
        let audio = playback::Client::start(scope, &db, &mut app, &f.writer);
        let mut client = queue::Client::start(scope, &f.writer, &mut app);
        let mut effects = vec![Effect::SelectDevice { name: id.clone() }];
        let mut wait = |state: &mut AppState,
                        command: Option<Action>,
                        expected: TransportStatus,
                        seconds: u32| {
            if let Some(action) = command {
                reduce(state, Event::Input(action), &mut effects);
            }
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                client.poll(state, &mut effects);
                audio.poll(state, &mut effects);
                effects.clear();
                if state.queue_state.pending.is_none()
                    && state.device_id == id
                    && state.transport == expected
                    && state.position_sec >= seconds
                {
                    println!(
                        "{expected:?} {:?} {}s {} {}",
                        state.playing_id, state.position_sec, state.active_device, state.signal
                    );
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{:?} {:?}",
                    state.transport,
                    state.status_notice
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        use TransportStatus::*;
        wait(&mut app, None, Idle, 0);
        app.request_queue(queue::Edit::Start(track));
        wait(&mut app, None, Playing, 1);
        let first = app.playing_id.unwrap();
        wait(&mut app, Some(Action::Enqueue), Playing, 1);
        let second = app.queue[1].id;
        assert_ne!(first, second);
        wait(&mut app, Some(Action::MoveQueueDown), Playing, 1);
        assert_eq!(app.playing_id, Some(first));
        assert_eq!(app.queue[1].id, first);
        wait(&mut app, Some(Action::MoveQueueUp), Playing, 1);
        wait(&mut app, Some(Action::DeleteItem), Paused, 0);
        assert_eq!(app.playing_id, Some(second));
        assert_eq!(f.count("SELECT entry_id FROM session"), second);
        wait(&mut app, Some(Action::TogglePlayPause), Playing, 1);
        app.route_stack = vec![RouteFrame::top_level(Route::Playing)];
        wait(&mut app, Some(Action::SeekForward), Playing, 6);
        wait(&mut app, Some(Action::NextTrack), Idle, 0);
    });
    assert_eq!(
        f.count("SELECT count(*) FROM history WHERE heard_ms BETWEEN 1000 AND 4999"),
        2
    );
    assert_eq!(
        f.count("SELECT count(*) FROM history WHERE reason='next'"),
        1
    );
    assert_eq!(f.count("SELECT skips FROM stats"), 1);
    assert_eq!(f.count("SELECT plays FROM stats"), 0);
    // An offline selection must not autoplay a different track on restart.
    f.writer.execute_sync(crate::db::writer::WritePriority::Interactive, |tx| {
        tx.execute_batch("UPDATE locations SET state='missing';
            INSERT INTO queue_entries(track_id,pos) SELECT track_id,pos+1 FROM queue_entries;
            UPDATE session SET entry_id=(SELECT min(id) FROM queue_entries), repeat_mode='all',revision=revision+1;")
    }).unwrap();
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        let audio = playback::Client::start(scope, &db, &mut app, &f.writer);
        let mut client = queue::Client::start(scope, &f.writer, &mut app);
        let mut effects = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut resumed = false;
        let mut attempted = 0;
        loop {
            client.poll(&mut app, &mut effects);
            attempted += effects
                .iter()
                .filter(|e| matches!(e, Effect::LoadTrack(_)))
                .count();
            audio.poll(&mut app, &mut effects);
            effects.clear();
            if !resumed
                && app
                    .status_notice
                    .as_deref()
                    .is_some_and(|m| m.contains("Paused track unavailable"))
            {
                assert_eq!(app.transport, TransportStatus::Paused);
                assert_eq!(attempted, 0);
                reduce(
                    &mut app,
                    Event::Input(Action::TogglePlayPause),
                    &mut effects,
                );
                resumed = true;
            } else if resumed && app.playing_id.is_none() && app.queue_state.pending.is_none() {
                assert_eq!(attempted, 1);
                assert_eq!(app.transport, TransportStatus::Idle);
                break;
            }
            assert!(Instant::now() < deadline, "{:?}", app.status_notice);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    assert_eq!(fs::read(path).unwrap(), wav);
}

#[test]
#[ignore = "native silent transport, set TERMFI_TEST_OUTPUT and optionally TERMFI_TEST_UNPLUG"]
fn native_transport_recovery() {
    use crate::app::{
        events::{AppState, TransportStatus},
        playback::Client,
    };
    let id = std::env::var("TERMFI_TEST_OUTPUT").unwrap();
    let f = Fixture::new();
    let path = f.root.path.join("transport.wav");
    let unplug = std::env::var("TERMFI_TEST_UNPLUG").unwrap_or_default();
    assert!(matches!(
        unplug.as_str(),
        "" | "paused" | "playing" | "both"
    ));
    let wav = silent_wav(210);
    fs::write(&path, &wav).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = f.count("SELECT id FROM tracks");
    let db = f.temp.0.join("library.sqlite3");
    std::thread::scope(|scope| {
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        let client = Client::start(scope, &db, &mut app, &f.writer);
        let mut step = |mut effects: Vec<Effect>, status: TransportStatus, min: u32| {
            let until = Instant::now()
                + Duration::from_secs(
                    if status == TransportStatus::DeviceLost || effects.is_empty() {
                        180
                    } else {
                        15
                    },
                );
            loop {
                client.poll(&mut app, &mut effects);
                effects.clear();
                if app.transport == status && app.position_sec >= min && app.device_id == id {
                    println!(
                        "{status:?} {}s {} {}",
                        app.position_sec, app.active_device, app.signal
                    );
                    return app.position_sec;
                }
                assert!(
                    Instant::now() < until,
                    "wanted {status:?} at {min}, got {:?} at {} {:?}",
                    app.transport,
                    app.position_sec,
                    app.status_notice
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        use TransportStatus::*;
        step(
            vec![
                Effect::SelectDevice { name: id.clone() },
                Effect::LoadTrack(track),
            ],
            Playing,
            1,
        );
        let at = step(vec![Effect::TogglePlayback], Paused, 1);
        let sought = step(
            vec![
                Effect::SeekDeltaSec(5),
                Effect::SeekDeltaSec(5),
                Effect::SeekDeltaSec(-5),
            ],
            Paused,
            at + 5,
        );
        assert_eq!(sought, at + 5);
        if matches!(unplug.as_str(), "paused" | "both") {
            println!("UNPLUG NOW (paused)");
            assert_eq!(step(vec![], DeviceLost, 0), sought);
            println!("RECONNECT NOW (paused)");
            assert_eq!(step(vec![], Paused, 0), sought);
        }
        step(vec![Effect::TogglePlayback], Playing, sought + 1);
        if matches!(unplug.as_str(), "playing" | "both") {
            println!("UNPLUG NOW (playing)");
            let lost = step(vec![], DeviceLost, 0);
            println!("RECONNECT NOW (playing)");
            step(vec![], Playing, lost + 1);
        }
        step(vec![Effect::Stop], Idle, 0);
    });
    assert_eq!(fs::read(path).unwrap(), wav);
}

#[test]
fn detach_rejects_reused_path_and_reattaches_original_with_history() {
    let f = Fixture::new();
    fs::write(
        f.root.path.join("a.wav"),
        include_bytes!("../../../tests/fixtures/wav-bare.bin"),
    )
    .unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);
    reconcile(&f.scanner(), Effect::Detach(f.root.id), None).unwrap();
    assert!(roots(&f.db).unwrap().is_empty());
    let old = f.temp.0.join("old");
    fs::rename(&f.root.path, &old).unwrap();
    fs::create_dir(&f.root.path).unwrap();
    assert!(add(&f.writer, &f.db, f.root.path.clone()).is_err());
    assert_refs(&f, track);
    fs::rename(&f.root.path, f.temp.0.join("other")).unwrap();
    fs::rename(old, &f.root.path).unwrap();
    let readded = add(&f.writer, &f.db, f.root.path.clone()).unwrap();
    assert_eq!(readded.id, f.root.id);
    assert!(f.scanner().run(&readded).unwrap().0);
    assert_eq!(track_at(&f, &readded, "a.wav"), track);
    assert_refs(&f, track);
}

#[test]
fn rebuild_bypasses_stat_repairs_search_and_preserves_references() {
    let f = Fixture::new();
    let path = f.root.path.join("song.mp3");
    fs::write(&path, id3(&[])).unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "song.mp3");
    add_user_refs(&f, track);
    write(&f.writer, move |tx| {
        tx.execute(
            "UPDATE tracks SET title='stale', title_key='stale' WHERE id=?",
            [track],
        )?;
        tx.execute(
            "UPDATE search_docs SET body='stale' WHERE track_id=?",
            [track],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(f.scanner().run(&f.root).unwrap().1.contains("1 same"));
    assert_eq!(
        f.count("SELECT count(*) FROM tracks WHERE title='stale'"),
        1
    );
    assert!(
        reconcile(&f.scanner(), Effect::Rebuild, None)
            .unwrap()
            .contains("Rebuilt")
    );
    assert_eq!(
        f.count("SELECT count(*) FROM tracks WHERE title='Orbit'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM tokens WHERE tokens MATCH 'orbit'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM substrings WHERE substrings MATCH 'rbi'"),
        1
    );
    assert_eq!(track_at(&f, &f.root, "song.mp3"), track);
    assert_refs(&f, track);
}

#[test]
fn cancelled_rebuild_does_not_sweep_missing_rows() {
    let f = Fixture::new();
    let file = f.root.path.join("a.wav");
    fs::write(&file, b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);
    fs::rename(file, f.temp.0.join("outside.wav")).unwrap();
    let scanner = f.scanner();
    let cancel = scanner.cancel.clone();
    let scanner = Scanner {
        progress: &|_| cancel.store(true, Ordering::Release),
        ..scanner
    };
    assert_eq!(
        reconcile(&scanner, Effect::Rebuild, None).unwrap(),
        "Scan cancelled"
    );
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE state='cancelled'"),
        1
    );
    assert_refs(&f, track);
}

#[test]
fn overlapping_portable_data_falls_back_and_detach_reconciles_survivors() {
    let f = Fixture::new();
    let data = f.root.path.join("portable");
    fs::create_dir(&data).unwrap();
    let mut monitor = Monitor::new();
    assert!(!monitor.sync(std::slice::from_ref(&f.root), &data));
    let sibling = f.temp.0.join("other");
    fs::create_dir(&sibling).unwrap();
    let other = add(&f.writer, &f.db, sibling).unwrap();
    assert!(monitor.sync(&roots(&f.db).unwrap(), &f.temp.0));
    fs::write(f.root.path.join("a.wav"), b"fixture").unwrap();
    reconcile(&f.scanner(), Effect::Detach(other.id), Some(&mut monitor)).unwrap();
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
}

#[test]
fn watch_excludes_art_and_its_subdirectories_with_periodic_fallback() {
    let f = Fixture::new();
    let art = f.temp.0.join("art");
    let nested = art.join("nested");
    fs::create_dir_all(&nested).unwrap();
    for path in [art, nested] {
        let root = add(&f.writer, &f.db, path).unwrap();
        let mut monitor = Monitor::new();
        let status = reconcile(&f.scanner(), Effect::StartScan(None), Some(&mut monitor)).unwrap();
        assert!(
            status.contains("Watch unavailable, periodic scan active"),
            "{status}"
        );
        let now = Instant::now();
        assert!(!monitor.due(now));
        assert!(monitor.due(now + Duration::from_secs(15 * 60)));
        detach(&f.writer, root.id).unwrap();
    }
}

#[test]
fn native_watcher_reconciles_new_file_in_owned_temp_root() {
    let f = Fixture::new();
    let mut monitor = Monitor::new();
    assert!(monitor.sync(std::slice::from_ref(&f.root), &f.temp.0));
    fs::write(
        f.root.path.join("new.wav"),
        include_bytes!("../../../tests/fixtures/wav-bare.bin"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !monitor.due(Instant::now()) {
        assert!(Instant::now() < deadline, "no native notification");
        std::thread::yield_now();
    }
    reconcile(&f.scanner(), Effect::StartScan(None), Some(&mut monitor)).unwrap();
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
}

#[test]
fn nested_unicode_batches_stat_changes_and_overlap() {
    let f = Fixture::new();
    let child = f.root.path.join("ไทย");
    fs::create_dir(&child).unwrap();
    assert!(add(&f.writer, &f.db, child.clone()).is_err());
    assert!(add(&f.writer, &f.db, f.temp.0.clone()).is_err());
    assert!(add(&f.writer, &f.db, f.root.path.join(".")).is_err());
    for i in 0..35 {
        fs::write(child.join(format!("{i}.FLac")), b"fixture").unwrap();
    }
    fs::write(child.join("ignored.txt"), b"fixture").unwrap();
    let scanner = f.scanner();
    assert!(scanner.run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT processed FROM scans"), 35);
    let rel = Path::new(r"ไทย\1.FLac");
    let stored: Vec<u8> =
        f.db.query_row(
            "SELECT rel FROM locations WHERE rel=? AND parent=?",
            (blob(rel), blob(Path::new("ไทย"))),
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(decode(&stored).unwrap(), rel);
    let odd = PathBuf::from(OsString::from_wide(&[0xd800, 65]));
    assert_eq!(decode(&blob(&odd)).unwrap(), odd);
    assert!(decode(&[1]).is_err());
    assert!(scanner.run(&f.root).unwrap().1.contains("35 same"));
    write(&f.writer, |tx| {
        tx.execute("UPDATE locations SET size=0,digest=x'aa' WHERE id=1", [])?;
        Ok(())
    })
    .unwrap();
    assert!(scanner.run(&f.root).unwrap().1.contains("34 same"));
    assert_eq!(
        f.count(
            "SELECT count(*) FROM locations WHERE size=7 AND length(digest)=32
             AND digest<>x'aa' AND seen_gen=3"
        ),
        35
    );
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 35);
    assert_eq!(fs::read(f.root.path.join(rel)).unwrap(), b"fixture");
}

#[test]
fn denied_subtree_cancel_before_sweep_and_late_batch_preserve_history() {
    let f = Fixture::new();
    let locked = f.root.path.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("a.mp3"), b"fixture").unwrap();
    fs::write(f.root.path.join("b.wav"), b"fixture").unwrap();
    let scanner = f.scanner();
    assert!(scanner.run(&f.root).unwrap().0);
    write(&f.writer, |tx| {
        tx.execute_batch(
            "INSERT INTO history SELECT id,randomblob(16),id,1,1,'end' FROM tracks;
            INSERT INTO playlists VALUES(1,'Keep',0);
            INSERT INTO playlist_tracks SELECT id,1,id,id FROM tracks;",
        )
    })
    .unwrap();
    scanner
        .walk(&f.root, |e| {
            if e.path() == locked {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                e.metadata().map_err(Into::into)
            }
        })
        .unwrap();
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE state='partial' AND errors=1 AND processed=1"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        2
    );
    fs::rename(&locked, f.temp.0.join("outside")).unwrap();
    let cancel = scanner.cancel.clone();
    let cancelling = Scanner {
        progress: &|message| {
            if message.contains("1 found") {
                cancel.store(true, Ordering::Release);
            }
        },
        ..scanner
    };
    cancelling.run(&f.root).unwrap();
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE generation=3 AND state='cancelled'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        2
    );
    let late = Pass {
        root: f.root.id,
        generation: 3,
        rebuild: false,
    };
    assert!(write(&f.writer, move |tx| late.batch(tx, vec![])).is_err());
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        1
    );
    assert_eq!(f.count("SELECT count(*) FROM history JOIN playlist_tracks USING(track_id) JOIN locations USING(track_id)"),2);
    assert_eq!(f.count("SELECT count(*) FROM pragma_foreign_key_check"), 0);
}

#[test]
fn changed_root_before_scan_suppresses_sweep() {
    let f = Fixture::new();
    fs::write(f.root.path.join("x.ogg"), b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    fs::rename(&f.root.path, f.temp.0.join("old")).unwrap();
    fs::create_dir(&f.root.path).unwrap();
    assert!(f.scanner().run(&f.root).is_err());
    assert_eq!(
        f.count("SELECT count(*) FROM roots WHERE state='offline'"),
        1
    );
    assert_eq!(f.count("SELECT generation FROM scans"), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
}

#[test]
fn junction_cycle_is_skipped_and_rejected_as_a_root() {
    let f = Fixture::new();
    let link = f.root.path.join("cycle");
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ItemType Junction -Path $env:TF_LINK -Target $env:TF_TARGET -ErrorAction Stop"])
        .env("TF_LINK", &link)
        .env("TF_TARGET", &f.root.path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(directory(&link).is_err());
    fs::write(f.root.path.join("one.wav"), b"fixture").unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT processed FROM scans"), 1);
    write(&f.writer, |tx| {
        tx.execute(
            "UPDATE locations SET rel=?",
            [blob(Path::new(r"Cycle\old.wav"))],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(!f.scanner().run(&f.root).unwrap().0);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        0
    );
}

#[test]
fn interrupted_scan_reconciles_online_and_preserves_offline_generation() {
    let mut f = Fixture::new();
    let sibling = f.temp.0.join("other");
    fs::create_dir(&sibling).unwrap();
    let other = add(&f.writer, &f.db, sibling.clone()).unwrap();
    fs::write(sibling.join("one.wav"), b"fixture").unwrap();
    f.scanner().run(&other).unwrap();
    fs::rename(sibling, f.temp.0.join("away")).unwrap();
    f.scanner().run(&f.root).unwrap();
    write(&f.writer, |tx| {
        tx.execute("UPDATE scans SET state='running'", [])?;
        Ok(())
    })
    .unwrap();
    crate::library::run(
        &mut f.writer,
        &f.temp.0.join("library.sqlite3"),
        false,
        String::new(),
    )
    .unwrap();
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE state='partial' AND generation=1"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE state='complete' AND generation=2"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
}

#[test]
fn disconnect_after_committed_batch_suppresses_sweep() {
    let f = Fixture::new();
    fs::write(f.root.path.join("one.wav"), b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    fs::rename(f.root.path.join("one.wav"), f.temp.0.join("outside")).unwrap();
    fs::write(f.root.path.join("two.wav"), b"fixture").unwrap();
    let scanner = Scanner {
        progress: &|message| {
            if message.contains("1 found") && f.root.path.exists() {
                fs::rename(&f.root.path, f.temp.0.join("away")).unwrap();
            }
        },
        ..f.scanner()
    };
    assert!(!scanner.run(&f.root).unwrap().0);
    // The original remains present. An offline destination cannot publish staged identities.
    assert_eq!(track_at(&f, &f.root, "one.wav"), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM scans WHERE state='partial'"),
        1
    );
}

fn track_at(f: &Fixture, root: &Root, rel: &str) -> i64 {
    f.db.query_row(
        "SELECT track_id FROM locations WHERE root_id=? AND rel=? AND state<>'retired'",
        params![root.id, blob(Path::new(rel))],
        |row| row.get(0),
    )
    .unwrap()
}

fn add_user_refs(f: &Fixture, track: i64) {
    write(&f.writer, move |tx| {
        tx.execute("INSERT INTO playlists VALUES(1,'Keep',0)", [])?;
        tx.execute("INSERT INTO playlist_tracks VALUES(7,1,?,0)", [track])?;
        tx.execute(
            "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
             VALUES(randomblob(16),?,10,5,'completed')",
            [track],
        )?;
        tx.execute(
            "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
             VALUES(randomblob(16),?,20,2,'skipped')",
            [track],
        )?;
        tx.execute("INSERT INTO favorites VALUES(?,100)", [track])?;
        tx.execute(
            "INSERT INTO queue_entries(id,track_id,pos) VALUES(9,?,0)",
            [track],
        )?;
        tx.execute("INSERT INTO stats VALUES(?,9,9,999)", [track])?;
        Ok(())
    })
    .unwrap();
}

fn assert_refs(f: &Fixture, track: i64) {
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM playlist_tracks WHERE id=7 AND track_id={track}"
        )),
        1
    );
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM queue_entries WHERE id=9 AND track_id={track}"
        )),
        1
    );
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM favorites WHERE track_id={track}"
        )),
        1
    );
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM history WHERE track_id={track}"
        )),
        2
    );
}

#[test]
fn rename_and_case_only_rename_preserve_track_identity_and_references() {
    let f = Fixture::new();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(f.root.path.join("a.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);

    fs::rename(f.root.path.join("a.wav"), f.root.path.join("b.wav")).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &f.root, "b.wav"), track);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_refs(&f, track);

    fs::rename(f.root.path.join("b.wav"), f.root.path.join("tmp.wav")).unwrap();
    fs::rename(f.root.path.join("tmp.wav"), f.root.path.join("B.WAV")).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &f.root, "B.WAV"), track);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_refs(&f, track);
    assert_eq!(fs::read(f.root.path.join("B.WAV")).unwrap(), bytes);
}

#[test]
fn case_only_directory_rename_preserves_track_identity() {
    let f = Fixture::new();
    let original = f.root.path.join("Folder");
    fs::create_dir(&original).unwrap();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(original.join("Song.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = track_at(
        &f,
        &f.root,
        &Path::new("Folder").join("Song.wav").to_string_lossy(),
    );
    let renamed = f.root.path.join("folder");
    let temporary = f.root.path.join("tmp-folder");
    fs::rename(&original, &temporary).unwrap();
    fs::rename(&temporary, &renamed).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    let moved_rel: PathBuf = Path::new("folder").join("Song.wav");
    assert_eq!(
        f.db.query_row(
            "SELECT track_id FROM locations WHERE root_id=? AND rel=?",
            params![f.root.id, blob(&moved_rel)],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        track
    );
}

#[test]
fn cross_root_move_preserves_identity_when_old_root_is_scanned_first() {
    let f = Fixture::new();
    let other_path = f.temp.0.join("other");
    fs::create_dir(&other_path).unwrap();
    let other = add(&f.writer, &f.db, other_path.clone()).unwrap();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(f.root.path.join("a.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);

    fs::rename(f.root.path.join("a.wav"), other_path.join("moved.wav")).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        1
    );
    assert!(f.scanner().run(&other).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &other, "moved.wav"), track);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_refs(&f, track);
}

#[test]
fn cross_root_move_rebinds_when_new_root_is_scanned_before_old_root() {
    let f = Fixture::new();
    let other_path = f.temp.0.join("other");
    fs::create_dir(&other_path).unwrap();
    let other = add(&f.writer, &f.db, other_path.clone()).unwrap();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(f.root.path.join("a.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);

    fs::rename(f.root.path.join("a.wav"), other_path.join("moved.wav")).unwrap();
    assert!(f.scanner().run(&other).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &other, "moved.wav"), track);
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM locations WHERE root_id={} AND state='missing'",
            f.root.id
        )),
        0
    );
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        0
    );
    assert_refs(&f, track);
}

#[test]
fn cross_volume_move_uses_cached_digest_and_true_copy_stays_independent() {
    let f = Fixture::new();
    let other_path = f.temp.0.join("other");
    fs::create_dir(&other_path).unwrap();
    let other = add(&f.writer, &f.db, other_path.clone()).unwrap();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    let original = f.root.path.join("a.wav");
    fs::write(&original, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let track = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, track);

    // Copy plus delete gives the destination a new FileIdInfo identity.
    fs::copy(&original, other_path.join("new.wav")).unwrap();
    fs::remove_file(&original).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        1
    );
    assert!(f.scanner().run(&other).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &other, "new.wav"), track);
    assert_refs(&f, track);

    // A byte-identical copy while the original exists is a separate track.
    fs::copy(other_path.join("new.wav"), other_path.join("copy.wav")).unwrap();
    assert!(f.scanner().run(&other).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 2);
    assert_eq!(track_at(&f, &other, "new.wav"), track);
    let copy_track = track_at(&f, &other, "copy.wav");
    assert_ne!(copy_track, track);
    assert_refs(&f, track);
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM history WHERE track_id={copy_track}"
        )),
        0
    );
}

#[test]
fn hard_link_stays_independent_and_same_path_replacement_retires_old_binding() {
    let f = Fixture::new();
    let base = f.root.path.join("base.wav");
    let link = f.root.path.join("link.wav");
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(&base, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let original = track_at(&f, &f.root, "base.wav");
    add_user_refs(&f, original);

    fs::hard_link(&base, &link).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 2);
    assert_eq!(track_at(&f, &f.root, "base.wav"), original);
    let hard_link_track = track_at(&f, &f.root, "link.wav");
    assert_ne!(hard_link_track, original);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        2
    );

    // Replacing only the original path retires the old binding; the hard link keeps its track.
    fs::remove_file(&base).unwrap();
    let replacement = include_bytes!("../../../tests/fixtures/flac-tagged.bin");
    fs::write(&base, replacement).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 3);
    let replacement_track = track_at(&f, &f.root, "base.wav");
    assert_ne!(replacement_track, original);
    assert_ne!(replacement_track, hard_link_track);
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM locations WHERE track_id={original} AND state='retired'"
        )),
        1
    );
    assert_eq!(track_at(&f, &f.root, "link.wav"), hard_link_track);
    assert_refs(&f, original);
}

#[test]
fn ambiguous_digest_groups_keep_independent_tracks_and_expose_relink_candidates() {
    let f = Fixture::new();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    fs::write(f.root.path.join("a.wav"), bytes).unwrap();
    fs::write(f.root.path.join("b.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let a = track_at(&f, &f.root, "a.wav");
    let b = track_at(&f, &f.root, "b.wav");
    assert_ne!(a, b);
    add_user_refs(&f, a);

    fs::remove_file(f.root.path.join("a.wav")).unwrap();
    fs::remove_file(f.root.path.join("b.wav")).unwrap();
    fs::write(f.root.path.join("c.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 3);
    let c = track_at(&f, &f.root, "c.wav");
    assert_ne!(c, a);
    assert_ne!(c, b);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        2
    );
    assert_refs(&f, a);
    let candidates = write(&f.writer, crate::db::writer::pending_relinks).unwrap();
    let pairs: Vec<_> = candidates
        .iter()
        .map(|candidate| (candidate.historical_track, candidate.provisional_track))
        .collect();
    assert!(pairs.contains(&(a, c)));
    assert!(pairs.contains(&(b, c)));
}

#[test]
fn edited_move_takes_priority_over_copy_in_earlier_root() {
    let f = Fixture::new();
    let other = f.temp.0.join("other");
    fs::create_dir(&other).unwrap();
    let dest = add(&f.writer, &f.db, other.clone()).unwrap();
    let old = f.root.path.join("old.wav");
    fs::write(&old, b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, track);
    fs::copy(&old, f.root.path.join("copy.wav")).unwrap();
    let renamed = other.join("edited.wav");
    fs::rename(old, &renamed).unwrap();
    fs::write(renamed, b"edited fixture").unwrap();
    reconcile(&f.scanner(), Effect::StartScan(None), None).unwrap();
    assert_eq!(track_at(&f, &dest, "edited.wav"), track);
    assert_ne!(track_at(&f, &f.root, "copy.wav"), track);
    assert_refs(&f, track);
}

#[test]
fn duplicate_destinations_across_roots_are_ambiguous() {
    let f = Fixture::new();
    let other = f.temp.0.join("other");
    fs::create_dir(&other).unwrap();
    add(&f.writer, &f.db, other.clone()).unwrap();
    let old = f.root.path.join("old.wav");
    fs::write(&old, b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, track);
    fs::copy(&old, other.join("new.wav")).unwrap();
    fs::copy(&old, f.root.path.join("ใหม่.wav")).unwrap();
    fs::rename(old, f.temp.0.join("outside")).unwrap();
    reconcile(&f.scanner(), Effect::StartScan(None), None).unwrap();
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 3);
    assert_refs(&f, track);
}

#[test]
fn changed_destination_cannot_take_history_after_staging() {
    let f = Fixture::new();
    let old = f.root.path.join("old.wav");
    fs::write(&old, b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, track);
    let new = f.root.path.join("new.wav");
    fs::rename(old, &new).unwrap();
    let scanner = Scanner {
        progress: &|message| {
            if message.contains("1 found") && new.exists() {
                fs::rename(&new, f.temp.0.join("outside")).unwrap();
            }
        },
        ..f.scanner()
    };
    assert!(!scanner.run(&f.root).unwrap().0);
    assert_eq!(track_at(&f, &f.root, "old.wav"), track);
    assert_refs(&f, track);
}

#[test]
fn cancelled_rename_can_retry_without_splitting_identity() {
    let f = Fixture::new();
    let old = f.root.path.join("old.wav");
    fs::write(&old, b"fixture").unwrap();
    f.scanner().run(&f.root).unwrap();
    let track = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, track);
    fs::rename(old, f.root.path.join("ใหม่.wav")).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let scanner = Scanner {
        cancel: cancel.clone(),
        progress: &|message| {
            if message.contains("1 found") {
                cancel.store(true, Ordering::Release);
            }
        },
        ..f.scanner()
    };
    assert!(!scanner.run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(track_at(&f, &f.root, "ใหม่.wav"), track);
    assert_refs(&f, track);
}

#[test]
fn multiple_new_identical_files_do_not_rebind_one_missing_old_track() {
    let f = Fixture::new();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    let old_path = f.root.path.join("old.wav");
    fs::write(&old_path, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let old = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, old);

    fs::remove_file(&old_path).unwrap();
    fs::write(f.root.path.join("one.wav"), bytes).unwrap();
    fs::write(f.root.path.join("two.wav"), bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 3);
    let one = track_at(&f, &f.root, "one.wav");
    let two = track_at(&f, &f.root, "two.wav");
    assert_ne!(one, old);
    assert_ne!(two, old);
    assert_ne!(one, two);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='missing'"),
        1
    );
    assert_refs(&f, old);
}

#[test]
fn recycled_file_id_with_different_birth_is_not_rebound() {
    let f = Fixture::new();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    let old_path = f.root.path.join("old.wav");
    fs::write(&old_path, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let old = track_at(&f, &f.root, "old.wav");
    add_user_refs(&f, old);
    fs::remove_file(&old_path).unwrap();

    let new_path = f.root.path.join("new.wav");
    fs::write(
        &new_path,
        include_bytes!("../../../tests/fixtures/flac-tagged.bin"),
    )
    .unwrap();
    let (key, meta) = inspect(&new_path).unwrap();
    let new_birth = meta.creation_time() as i64;
    write(&f.writer, move |tx| {
        tx.execute(
            "UPDATE locations SET state='missing', volume=?, file_id=?, birth_ticks=?, digest=NULL
             WHERE track_id=?",
            rusqlite::params![&key[..8], &key[8..], new_birth + 1, old],
        )?;
        Ok(())
    })
    .unwrap();

    assert!(f.scanner().run(&f.root).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 2);
    let provisional = track_at(&f, &f.root, "new.wav");
    assert_ne!(provisional, old);
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM locations WHERE track_id={old} AND state='missing'"
        )),
        1
    );
    assert_refs(&f, old);
}

#[test]
fn missing_fingerprint_offline_source_retains_tracks_until_confirmed_relink() {
    let f = Fixture::new();
    let other_path = f.temp.0.join("other");
    fs::create_dir(&other_path).unwrap();
    let other = add(&f.writer, &f.db, other_path.clone()).unwrap();
    let bytes = include_bytes!("../../../tests/fixtures/wav-bare.bin");
    let old_path = f.root.path.join("a.wav");
    fs::write(&old_path, bytes).unwrap();
    assert!(f.scanner().run(&f.root).unwrap().0);
    let historical = track_at(&f, &f.root, "a.wav");
    add_user_refs(&f, historical);
    write(&f.writer, move |tx| {
        tx.execute(
            "UPDATE locations SET digest=NULL WHERE track_id=?",
            [historical],
        )?;
        Ok(())
    })
    .unwrap();

    // The destination is a byte copy with new FileIdInfo identity and the old digest is absent.
    fs::copy(&old_path, other_path.join("new.wav")).unwrap();
    fs::remove_file(&old_path).unwrap();
    fs::rename(&f.root.path, f.temp.0.join("offline-root")).unwrap();
    assert!(f.scanner().run(&other).unwrap().0);
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 2);
    let provisional = track_at(&f, &other, "new.wav");
    assert_ne!(provisional, historical);
    assert_refs(&f, historical);

    write(&f.writer, move |tx| {
        tx.execute(
            "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
             VALUES(randomblob(16),?,10,5,'completed')",
            [provisional],
        )?;
        crate::db::writer::relink_tracks(tx, historical, provisional)
    })
    .unwrap();
    assert_eq!(f.count("SELECT count(*) FROM tracks"), 1);
    assert_eq!(track_at(&f, &other, "new.wav"), historical);
    assert_eq!(
        f.count("SELECT count(*) FROM locations WHERE state='present'"),
        1
    );
    assert_eq!(f.count("SELECT count(DISTINCT play_token) FROM history"), 3);
    assert_eq!(
        f.count(&format!(
            "SELECT plays FROM stats WHERE track_id={historical}"
        )),
        2
    );
    assert_eq!(
        f.count(&format!(
            "SELECT skips FROM stats WHERE track_id={historical}"
        )),
        1
    );
    assert_eq!(
        f.count(&format!(
            "SELECT last_play_ms FROM stats WHERE track_id={historical}"
        )),
        20
    );
    assert_eq!(f.count("SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(f.count("SELECT count(*) FROM search_docs"), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM tokens WHERE tokens MATCH 'new'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM substrings WHERE substrings MATCH 'new'"),
        1
    );
}
