mod app;
mod audio;
mod db;
#[path = "windows/devices.rs"]
mod devices;
mod library;
mod ui;

use std::ffi::OsStr;
use std::fmt;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use app::config::{DataDirError, DataDirMode, DataDirOwner};
use db::CatalogError;
use db::migrate::{
    confirm_replace_damaged_catalog, reconcile_interrupted_restore, stage_restore_from_backup,
};
use db::writer::CatalogWriter;

#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupCommand {
    Outputs,
    ProbeExclusive(PathBuf, String),
    Play(PathBuf, DataDirMode, Option<String>, Option<u8>),
    Run(DataDirMode),
    Relink(DataDirMode),
    Decode {
        path: PathBuf,
        seek_frame: Option<u64>,
        track_id: Option<u32>,
    },
    Restore {
        mode: DataDirMode,
        backup_path: PathBuf,
        confirm_replace: bool,
    },
    Help,
}

#[derive(Debug)]
struct StartupSession {
    // Field drop order matters: shut down writer & close SQLite before releasing `termfi.lock`.
    writer: CatalogWriter,
    owner: DataDirOwner,
}

#[derive(Debug)]
enum StartupError {
    UnknownArgument(String),
    MissingArgumentValue(&'static str),
    DataDir(DataDirError),
    Catalog(CatalogError),
    Terminal(io::Error),
    Decode(io::Error),
    Output(io::Error),
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownArgument(arg) => write!(
                f,
                "unrecognized argument '{arg}'. Usage: termfi [--portable] [--restore <backup> [--confirm-replace]] [--help]"
            ),
            Self::MissingArgumentValue(flag) => {
                write!(f, "missing argument after '{flag}'. See termfi --help")
            }
            Self::DataDir(err) => write!(f, "{err}"),
            Self::Catalog(err) => write!(f, "{err}"),
            Self::Terminal(err) => write!(f, "terminal shell error: {err}"),
            Self::Decode(err) => write!(f, "decode error: {err}"),
            Self::Output(err) => write!(f, "audio output error: {err}"),
        }
    }
}

fn parse_args<I, S>(args: I) -> Result<StartupCommand, StartupError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut mode = DataDirMode::Default;
    let mut restore_backup: Option<PathBuf> = None;
    let mut confirm_replace = false;
    let mut relink = false;
    let mut decode_path = None;
    let mut play = None;
    let mut output = None;
    let mut volume = None;
    let mut list = false;
    let mut probe = None;
    let mut seek_frame = None;
    let mut track_id = None;
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.as_ref().to_str().unwrap_or("") {
            "--portable" => mode = DataDirMode::Portable,
            "--relink" => relink = true,
            "--list-outputs" => list = true,
            "--probe-exclusive" => {
                let path = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--probe-exclusive"))?;
                probe = Some(PathBuf::from(path.as_ref()));
            }
            "--play-shared" => {
                let path = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--play-shared"))?;
                play = Some(PathBuf::from(path.as_ref()));
            }
            "--output" => {
                let id = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--output"))?;
                output = Some(
                    id.as_ref()
                        .to_str()
                        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
                        .ok_or_else(|| StartupError::UnknownArgument("invalid output ID".into()))?
                        .to_owned(),
                );
            }
            "--volume" => {
                let value = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--volume"))?;
                volume = Some(
                    value
                        .as_ref()
                        .to_str()
                        .and_then(|s| s.parse::<u8>().ok())
                        .filter(|v| *v <= 100)
                        .ok_or_else(|| {
                            StartupError::UnknownArgument("--volume needs 0 to 100".into())
                        })?,
                );
            }
            "--decode-check" => {
                let path = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--decode-check"))?;
                decode_path = Some(PathBuf::from(path.as_ref()));
            }
            "--seek-frame" => {
                let frame = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--seek-frame"))?;
                seek_frame = Some(
                    frame
                        .as_ref()
                        .to_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| {
                            StartupError::UnknownArgument(
                                "--seek-frame needs a nonnegative integer".into(),
                            )
                        })?,
                );
            }
            "--track-id" => {
                let id = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--track-id"))?;
                track_id = Some(
                    id.as_ref()
                        .to_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| {
                            StartupError::UnknownArgument(
                                "--track-id needs a nonnegative integer".into(),
                            )
                        })?,
                );
            }
            "--restore" => {
                let path_arg = iter
                    .next()
                    .ok_or(StartupError::MissingArgumentValue("--restore"))?;
                restore_backup = Some(PathBuf::from(path_arg.as_ref()));
            }
            "--confirm-replace" => confirm_replace = true,
            "--help" | "-h" => return Ok(StartupCommand::Help),
            other => return Err(StartupError::UnknownArgument(other.to_string())),
        }
    }

    if list || probe.is_some() || play.is_some() || volume.is_some() || output.is_some() {
        if decode_path.is_none()
            && restore_backup.is_none()
            && !confirm_replace
            && !relink
            && seek_frame.is_none()
            && track_id.is_none()
        {
            if let Some(path) = probe {
                if list || play.is_some() || volume.is_some() || mode != DataDirMode::Default {
                    return Err(StartupError::UnknownArgument(
                        "incompatible exclusive probe options".into(),
                    ));
                }
                return Ok(StartupCommand::ProbeExclusive(
                    path,
                    output.unwrap_or_else(|| "default".into()),
                ));
            }
            if !list && let Some(path) = play {
                return Ok(StartupCommand::Play(path, mode, output, volume));
            }
            if list && play.is_none() && output.is_none() && volume.is_none() {
                return Ok(StartupCommand::Outputs);
            }
        }
        return Err(StartupError::UnknownArgument(
            "incompatible shared playback options".into(),
        ));
    }
    if let Some(path) = decode_path {
        if mode != DataDirMode::Default || restore_backup.is_some() || confirm_replace || relink {
            return Err(StartupError::UnknownArgument(
                "--decode-check with catalog options".into(),
            ));
        }
        return Ok(StartupCommand::Decode {
            path,
            seek_frame,
            track_id,
        });
    }
    if seek_frame.is_some() || track_id.is_some() {
        return Err(StartupError::UnknownArgument(
            "--seek-frame and --track-id require --decode-check".into(),
        ));
    }
    if relink {
        if restore_backup.is_some() || confirm_replace {
            return Err(StartupError::UnknownArgument(
                "--relink with restore options".into(),
            ));
        }
        return Ok(StartupCommand::Relink(mode));
    }
    if let Some(backup_path) = restore_backup {
        Ok(StartupCommand::Restore {
            mode,
            backup_path,
            confirm_replace,
        })
    } else if confirm_replace {
        Err(StartupError::UnknownArgument(
            "--confirm-replace (only valid with --restore <backup>)".to_string(),
        ))
    } else {
        Ok(StartupCommand::Run(mode))
    }
}

fn prompt_restore_confirmation(
    damaged_db: &std::path::Path,
    staged_path: &std::path::Path,
) -> bool {
    let mut stderr = io::stderr();
    let _ = write!(
        stderr,
        "Verified backup staged at '{}'.\nType 'yes' to replace '{}' (anything else cancels): ",
        staged_path.display(),
        damaged_db.display()
    );
    let _ = stderr.flush();

    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => false,
        Ok(_) => line.trim().eq_ignore_ascii_case("yes"),
    }
}

fn run<I, S>(args: I) -> Result<Option<StartupSession>, StartupError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    match parse_args(args)? {
        StartupCommand::Help => {
            println!("TermFi — offline terminal music player for Windows 11 x64");
            println!(
                "Usage: termfi [--portable] [--relink | --restore <backup> [--confirm-replace]] [--help]"
            );
            println!(
                "       termfi --decode-check <media> [--track-id <id>] [--seek-frame <frame>]"
            );
            println!(
                "       termfi --list-outputs | --play-shared <media> [--portable] [--output default|ID] [--volume 0..100]\n       termfi --probe-exclusive <media> [--output default|ID]"
            );
            Ok(None)
        }
        StartupCommand::ProbeExclusive(path, id) => {
            let result =
                audio::exclusive::probe(id.clone(), Some(path)).map_err(StartupError::Output)?;
            println!("Exclusive probe on {id}: {result}. No playback.");
            Ok(None)
        }
        StartupCommand::Outputs => {
            devices::list().map_err(StartupError::Output)?;
            Ok(None)
        }
        StartupCommand::Play(path, mode, output, volume) => {
            app::playback::play(path, mode, output, volume).map_err(StartupError::Output)?;
            Ok(None)
        }
        StartupCommand::Decode {
            path,
            seek_frame,
            track_id,
        } => {
            println!(
                "{}",
                audio::decode_check(path, seek_frame, track_id).map_err(StartupError::Decode)?
            );
            Ok(None)
        }
        StartupCommand::Restore {
            mode,
            backup_path,
            confirm_replace,
        } => {
            // Acquire exclusive data-directory lock before staging or replacing any catalog files.
            let owner = DataDirOwner::acquire(mode).map_err(StartupError::DataDir)?;
            let paths = owner.paths();
            let _ = reconcile_interrupted_restore(&paths.db_path).map_err(StartupError::Catalog)?;
            let staged =
                stage_restore_from_backup(&backup_path, &paths.db_path, &paths.backups_dir)
                    .map_err(StartupError::Catalog)?;

            let confirmed = if confirm_replace {
                true
            } else {
                prompt_restore_confirmation(&staged.damaged_db, &staged.staged_path)
            };

            confirm_replace_damaged_catalog(&staged, confirmed).map_err(StartupError::Catalog)?;

            // Verify the restored catalog opens cleanly under the owning writer thread.
            let writer = CatalogWriter::start(&paths.db_path, &paths.backups_dir)
                .map_err(StartupError::Catalog)?;
            println!(
                "TermFi catalog restored from '{}' to '{}' (preserved prior set in '{}')",
                backup_path.display(),
                paths.db_path.display(),
                staged.preserved_damaged.directory.display()
            );
            writer.shutdown();
            Ok(None)
        }
        StartupCommand::Relink(mode) => {
            let owner = DataDirOwner::acquire(mode).map_err(StartupError::DataDir)?;
            let paths = owner.paths();
            let writer = CatalogWriter::start(&paths.db_path, &paths.backups_dir)
                .map_err(StartupError::Catalog)?;
            library::relink(&writer, &paths.db_path)
                .map_err(|e| StartupError::Terminal(io::Error::other(e.to_string())))?;
            Ok(None)
        }
        StartupCommand::Run(mode) => {
            let owner = DataDirOwner::acquire(mode).map_err(StartupError::DataDir)?;
            let mut writer =
                CatalogWriter::start(&owner.paths().db_path, &owner.paths().backups_dir)
                    .map_err(StartupError::Catalog)?;
            library::run(
                &mut writer,
                &owner.paths().db_path,
                ui::is_interactive_terminal(),
                owner.paths().root.display().to_string(),
            )
            .map_err(StartupError::Terminal)?;
            Ok(Some(StartupSession { writer, owner }))
        }
    }
}

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1)) {
        Ok(Some(session)) => {
            if !ui::is_interactive_terminal() {
                let paths = session.owner.paths();
                let info = session.writer.startup_info();
                println!(
                    "TermFi data directory ready ({:?}): {} (catalog v{}, {}, SQLite {}, recovery={:?})",
                    paths.mode,
                    paths.root.display(),
                    info.schema_version,
                    info.journal_mode,
                    info.sqlite_version,
                    info.recovery,
                );
            }
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("TermFi startup error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_portable_and_help_flags() {
        assert_eq!(
            parse_args(std::iter::empty::<&str>()).expect("empty args"),
            StartupCommand::Run(DataDirMode::Default)
        );
        assert_eq!(
            parse_args(["--portable"]).expect("portable flag"),
            StartupCommand::Run(DataDirMode::Portable)
        );
        assert_eq!(
            parse_args(["--portable", "--restore", "backup.sqlite3"]).expect("restore flag"),
            StartupCommand::Restore {
                mode: DataDirMode::Portable,
                backup_path: PathBuf::from("backup.sqlite3"),
                confirm_replace: false,
            }
        );
        assert_eq!(
            parse_args([
                "--portable",
                "--restore",
                "backup.sqlite3",
                "--confirm-replace"
            ])
            .expect("restore confirm flag"),
            StartupCommand::Restore {
                mode: DataDirMode::Portable,
                backup_path: PathBuf::from("backup.sqlite3"),
                confirm_replace: true,
            }
        );
        assert_eq!(
            parse_args(["--help"]).expect("help flag"),
            StartupCommand::Help
        );
        assert_eq!(
            parse_args(["-h"]).expect("short help flag"),
            StartupCommand::Help
        );
    }

    #[test]
    fn rejects_unknown_cli_arguments() {
        let err = parse_args(["--unknown"]).expect_err("unknown flag must fail");
        assert!(matches!(err, StartupError::UnknownArgument(ref s) if s == "--unknown"));
        assert!(err.to_string().contains("--portable"));

        let missing = parse_args(["--restore"]).expect_err("missing restore path must fail");
        assert!(matches!(
            missing,
            StartupError::MissingArgumentValue("--restore")
        ));

        let stray_confirm = parse_args(["--confirm-replace"]).expect_err("stray confirm must fail");
        assert!(matches!(stray_confirm, StartupError::UnknownArgument(_)));
    }

    #[test]
    fn entry_point_help_succeeds() {
        let res = run(["--help"]).expect("help command");
        assert!(res.is_none());
    }
}
