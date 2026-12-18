use super::collections::{Change, Collections, Key};
use super::queue::{Edit, Queue};
use unicode_segmentation::UnicodeSegmentation;

/// All 17 documented routes in `docs/UI_DESIGN.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    Library,
    Tracks,
    Artists,
    Albums,
    Genres,
    Folders,
    Search,
    Playing,
    Queue,
    Playlists,
    Favorites,
    Recent,
    Equalizer,
    Spectrum,
    Devices,
    Settings,
    Help,
}

impl Route {
    pub const ALL: [Route; 17] = [
        Route::Library,
        Route::Tracks,
        Route::Artists,
        Route::Albums,
        Route::Genres,
        Route::Folders,
        Route::Search,
        Route::Playing,
        Route::Queue,
        Route::Playlists,
        Route::Favorites,
        Route::Recent,
        Route::Equalizer,
        Route::Spectrum,
        Route::Devices,
        Route::Settings,
        Route::Help,
    ];

    pub const fn index(self) -> usize {
        match self {
            Route::Library => 0,
            Route::Tracks => 1,
            Route::Artists => 2,
            Route::Albums => 3,
            Route::Genres => 4,
            Route::Folders => 5,
            Route::Search => 6,
            Route::Playing => 7,
            Route::Queue => 8,
            Route::Playlists => 9,
            Route::Favorites => 10,
            Route::Recent => 11,
            Route::Equalizer => 12,
            Route::Spectrum => 13,
            Route::Devices => 14,
            Route::Settings => 15,
            Route::Help => 16,
        }
    }

    pub const fn rail_label(self) -> &'static str {
        match self {
            Route::Library => "Library",
            Route::Tracks => "Tracks",
            Route::Artists => "Artists",
            Route::Albums => "Albums",
            Route::Genres => "Genres",
            Route::Folders => "Folders",
            Route::Search => "Search",
            Route::Playing => "Playing",
            Route::Queue => "Queue",
            Route::Playlists => "Playlists",
            Route::Favorites => "Favorites",
            Route::Recent => "Recent",
            Route::Equalizer => "EQ",
            Route::Spectrum => "Spectrum",
            Route::Devices => "Devices",
            Route::Settings => "Settings",
            Route::Help => "Help",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Route::Library => "Music library",
            Route::Tracks => "All tracks",
            Route::Artists => "Artists",
            Route::Albums => "Albums",
            Route::Genres => "Genres",
            Route::Folders => "Folder browser",
            Route::Search => "Search",
            Route::Playing => "Now playing",
            Route::Queue => "Playback queue",
            Route::Playlists => "Playlists",
            Route::Favorites => "Favorites",
            Route::Recent => "Recently played",
            Route::Equalizer => "Equalizer",
            Route::Spectrum => "Spectrum analyzer",
            Route::Devices => "Audio devices",
            Route::Settings => "Settings",
            Route::Help => "Keyboard shortcut help",
        }
    }
}

/// Active focus region outside modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Nav,
    Content,
}

/// Drill-down context attached to a route stack frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteContext {
    TopLevel,
    ArtistAlbums { artist: String },
    AlbumTracks { album: String, artist: String },
    GenreTracks { genre: String },
    FolderPath { path: String, offline: bool },
    PlaylistEntries { playlist: String, id: Option<i64> },
}

impl RouteContext {
    /// Album drill-downs stay in disc/track order and playlist drill-downs stay in playlist order.
    pub const fn supports_track_sort(&self) -> bool {
        !matches!(
            self,
            RouteContext::AlbumTracks { .. } | RouteContext::PlaylistEntries { .. }
        )
    }
}

/// Distinct screen presentation states required by `docs/UI_DESIGN.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewState {
    Ready,
    Loading {
        message: String,
    },
    Empty {
        message: String,
        next_action: String,
    },
    Offline {
        reason: String,
    },
    Error {
        reason: String,
        retry_hint: String,
    },
}

/// One entry in the route navigation stack.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteFrame {
    catalog: Option<crate::db::browse::View>,
    seek: crate::db::browse::Seek,
    bookmark: Option<crate::db::browse::Cursor>,
    pub route: Route,
    pub context: RouteContext,
    pub selected: usize,
    pub scroll_offset: usize,
    pub view_state: ViewState,
}

impl RouteFrame {
    pub fn top_level(route: Route) -> Self {
        Self {
            catalog: None,
            seek: crate::db::browse::Seek::First,
            bookmark: None,
            route,
            context: RouteContext::TopLevel,
            selected: 0,
            scroll_offset: 0,
            view_state: ViewState::Ready,
        }
    }
}

/// Active modal kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalKind {
    AddTrack(i64),
    RenameList(Key),
    DeleteList(Key),
    AddRoot,
    Rebuild,
    Detach { root_id: i64 },
    NewPlaylist,
    RenamePlaylist { index: usize },
    DeleteConfirm { label: String },
    EditEqBand { band_index: usize },
    ContextAction { subject: String },
}

/// Modal dialog that traps focus and restores prior pane on close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalState {
    pub kind: ModalKind,
    pub title: String,
    pub prompt: String,
    pub input: String,
    pub prior_focus: FocusPane,
    pub default_cancel: bool,
}

/// Transport state shown in the status bar and Now Playing screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum TransportStatus {
    Idle,
    Playing,
    Paused,
    DeviceLost,
}

impl TransportStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Playing => "Play",
            Self::Paused => "Paused",
            Self::DeviceLost => "Device lost",
        }
    }
}

/// Search matching mode on the Search route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Fuzzy,
    Exact,
    Substring,
}

impl SearchMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fuzzy => "Fuzzy",
            Self::Exact => "Exact",
            Self::Substring => "Substring",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Fuzzy => Self::Exact,
            Self::Exact => Self::Substring,
            Self::Substring => Self::Fuzzy,
        }
    }
}

/// Sort order on the All Tracks route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSort {
    TitleAsc,
    AlbumOrder,
}

impl TrackSort {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TitleAsc => "Title ascending",
            Self::AlbumOrder => "Album order",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::TitleAsc => Self::AlbumOrder,
            Self::AlbumOrder => Self::TitleAsc,
        }
    }
}

/// User actions mapped from keyboard and optional mouse events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit,
    SwitchPane,
    MoveUp,
    MoveDown,
    JumpFirst,
    JumpLast,
    PageUp,
    PageDown,
    Enter,
    Open,
    Back,
    Cancel,
    TogglePlayPause,
    Enqueue,
    CycleRepeat,
    CycleShuffle,
    Stop,
    NextTrack,
    PrevTrack,
    VolumeUp,
    VolumeDown,
    SeekForward,
    SeekBackward,
    OpenSearch,
    OpenHelp,
    OpenContextMenu,
    CycleSort,
    Scan,
    Rebuild,
    Detach,
    CancelScan,
    CycleSearchMode,
    ToggleDeepSearch,
    MoveQueueUp,
    MoveQueueDown,
    DeleteItem,
    NewPlaylist,
    RenamePlaylist,
    ToggleFavorite,
    CyclePresets,
    ProbeExclusive,
    TextChar(char),
    Backspace,
    Paste(String),
    MouseClick { col: u16, row: u16 },
    MouseScrollUp,
    MouseScrollDown,
}

/// Events consumed by the synchronous `reduce` function.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Event {
    TrackEnded { failed: bool },
    Input(Action),
    Resize(u16, u16),
    Tick,
    ScanProgress(String),
    ScanFinished(Option<Vec<MockRoot>>, String),
    PageReady { request_id: u64 },
    Failed { request_id: u64, reason: String },
    Shutdown,
}

/// Side effects emitted by `reduce` for workers/audio/storage boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    LoadRoute { request_id: u64, route: Route },
    StartScan(Option<String>),
    Rebuild,
    Detach(i64),
    CancelScan,
    PlayTrack { title: String, artist: String },
    TogglePlayback,
    LoadTrack(i64),
    Advance(Option<i64>),
    LoadPaused(i64, u64),
    Stop,
    NextTrack,
    PrevTrack,
    SetVolume(u8),
    SeekDeltaSec(i64),
    SelectDevice { name: String },
    ProbeExclusive(String),
    SaveConfig,
}

/// Live keybinding descriptor rendered on the Help screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub keys: &'static str,
    pub description: &'static str,
    pub scope: &'static str,
}

/// Build the Help screen rows directly from the live action map.
pub fn live_key_bindings(route: Route, context: &RouteContext) -> Vec<KeyBinding> {
    let mut bindings = vec![
        KeyBinding {
            keys: "Tab / Shift+Tab",
            description: "Switch pane",
            scope: "Global",
        },
        KeyBinding {
            keys: "j / k / Up / Down",
            description: "Move selection",
            scope: "Global",
        },
        KeyBinding {
            keys: "g / G / Home / End",
            description: "Jump first / last",
            scope: "Global",
        },
        KeyBinding {
            keys: "PgUp / PgDn",
            description: "Scroll viewport",
            scope: "Global",
        },
        KeyBinding {
            keys: "Enter / l",
            description: "Open or play",
            scope: "Global",
        },
        KeyBinding {
            keys: "h / Backspace",
            description: "Back to previous route",
            scope: "Global",
        },
        KeyBinding {
            keys: "Esc",
            description: "Close modal / leave edit / back",
            scope: "Global",
        },
        KeyBinding {
            keys: "Space",
            description: "Toggle play / pause",
            scope: "Global",
        },
        KeyBinding {
            keys: "n / N",
            description: "Next / previous track",
            scope: "Global",
        },
        KeyBinding {
            keys: "+ / -",
            description: "Volume up / down",
            scope: "Global",
        },
        KeyBinding {
            keys: "/",
            description: "Open search",
            scope: "Global",
        },
        KeyBinding {
            keys: "?",
            description: "Open keyboard help",
            scope: "Global",
        },
        KeyBinding {
            keys: "a",
            description: "Context actions / add root",
            scope: "Global",
        },
        KeyBinding {
            keys: "q / Ctrl+C",
            description: "Quit TermFi",
            scope: "Global",
        },
    ];

    match route {
        Route::Library => {
            bindings.push(KeyBinding {
                keys: "a",
                description: "Add library root",
                scope: "Library",
            });
            bindings.push(KeyBinding {
                keys: "r",
                description: "Start library scan",
                scope: "Library",
            });
            bindings.push(KeyBinding {
                keys: "R",
                description: "Rebuild all roots (confirm)",
                scope: "Library",
            });
            bindings.push(KeyBinding {
                keys: "D",
                description: "Detach selected root (confirm)",
                scope: "Library",
            });
            bindings.push(KeyBinding {
                keys: "c",
                description: "Cancel scan",
                scope: "Library",
            });
        }
        Route::Tracks => {
            if context.supports_track_sort() {
                bindings.push(KeyBinding {
                    keys: "s",
                    description: "Cycle track sort",
                    scope: "Tracks",
                });
            }
            bindings.push(KeyBinding {
                keys: "f",
                description: "Toggle favorite",
                scope: "Tracks",
            });
        }
        Route::Search => {
            bindings.push(KeyBinding {
                keys: "F2",
                description: "Cycle search mode",
                scope: "Search",
            });
            bindings.push(KeyBinding {
                keys: "Tab",
                description: "Switch edit / results",
                scope: "Search",
            });
        }
        Route::Playing => {
            bindings.push(KeyBinding {
                keys: "Left / Right",
                description: "Seek -5s / +5s",
                scope: "Playing",
            });
        }
        Route::Queue => {
            bindings.push(KeyBinding {
                keys: "Shift+K / Shift+J",
                description: "Move queue entry",
                scope: "Queue",
            });
            bindings.push(KeyBinding {
                keys: "Del",
                description: "Remove queue entry",
                scope: "Queue",
            });
        }
        Route::Playlists => {
            bindings.push(KeyBinding {
                keys: "n",
                description: "New playlist",
                scope: "Playlists",
            });
            bindings.push(KeyBinding {
                keys: "e",
                description: "Rename playlist",
                scope: "Playlists",
            });
            bindings.push(KeyBinding {
                keys: "Del",
                description: "Delete playlist",
                scope: "Playlists",
            });
        }
        Route::Favorites => {
            bindings.push(KeyBinding {
                keys: "f",
                description: "Remove favorite",
                scope: "Favorites",
            });
        }
        Route::Equalizer => {
            bindings.push(KeyBinding {
                keys: "Enter",
                description: "Edit EQ band",
                scope: "EQ",
            });
            bindings.push(KeyBinding {
                keys: "p",
                description: "Cycle EQ preset",
                scope: "EQ",
            });
        }
        _ => {}
    }

    bindings
}

// --- Mock data records (Phase 1 only; replaced by SQLite in Phase 4+) ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockRoot {
    pub id: i64,
    pub path: String,
    pub tracks: u32,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockTrack {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub disc_no: u16,
    pub track_no: u16,
    pub duration_sec: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockArtist {
    pub name: String,
    pub albums: u32,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockAlbum {
    pub title: String,
    pub album_artist: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockGenre {
    pub name: String,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockFolderEntry {
    pub name: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockQueueItem {
    pub track_id: i64,
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockPlaylist {
    pub name: String,
    pub entries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockFavorite {
    pub title: String,
    pub added: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockRecent {
    pub id: i64,
    pub track: i64,
    pub started: String,
    pub title: String,
    pub heard: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockEqBand {
    pub index: u8,
    pub hz: u32,
    pub q_tenths: u16,
    pub gain_db: i8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockDevice {
    pub id: String,
    pub name: String,
    pub status: &'static str,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockSetting {
    pub key: &'static str,
    pub value: String,
}

/// Complete immutable-renderable application state for Phase 1.
#[derive(Debug, Clone)]
pub struct AppState {
    pub(crate) live_browse: bool,
    pub(crate) catalog_pages: Option<crate::db::browse::Pages>,
    pub(crate) catalog_request: Option<(u64, crate::db::browse::View, crate::db::browse::Seek)>,
    pub(crate) catalog_pending: Option<u64>,
    pub(crate) catalog_not_before: Option<std::time::Instant>,
    pub focus: FocusPane,
    pub route_stack: Vec<RouteFrame>,
    pub nav_selected: usize,
    pub saved_route_selection: [usize; 17],
    pub modal: Option<ModalState>,
    pub mouse_enabled: bool,

    // Playback / transport mock snapshot
    pub transport: TransportStatus,
    pub current_title: String,
    pub current_artist: String,
    pub current_album: String,
    pub position_sec: u32,
    pub duration_sec: u32,
    pub volume: u8,
    pub(crate) replay_gain: crate::audio::ReplayGain,
    pub(crate) preamp_db: f64,
    pub active_device: String,
    pub device_id: String,
    pub signal: String,
    pub playing_id: Option<i64>,
    pub restart_previous: bool,

    // Route-specific interactive state
    pub track_sort: TrackSort,
    pub search_query: String,
    pub search_editing: bool,
    pub search_mode: SearchMode,
    search_deep: bool,
    pub help_filter: String,
    pub help_editing: bool,
    pub eq_preset: String,
    pub(crate) themes: std::collections::BTreeMap<String, super::preferences::Palette>,
    pub eq_presets: std::collections::BTreeMap<String, Vec<MockEqBand>>,
    pub scan_active: bool,
    pub status_notice: Option<String>,
    pub next_request_id: u64,
    pub viewport_rows: usize,
    pub dirty: bool,
    pub should_quit: bool,

    // Mock datasets
    pub roots: Vec<MockRoot>,
    pub tracks: Vec<MockTrack>,
    pub artists: Vec<MockArtist>,
    pub albums: Vec<MockAlbum>,
    pub genres: Vec<MockGenre>,
    pub folders: Vec<MockFolderEntry>,
    pub queue: Vec<MockQueueItem>,
    pub(crate) queue_state: Queue,
    pub(crate) collections: Collections,
    pub playlists: Vec<MockPlaylist>,
    pub favorites: Vec<MockFavorite>,
    pub recent: Vec<MockRecent>,
    pub eq_bands: Vec<MockEqBand>,
    pub devices: Vec<MockDevice>,
    pub(crate) exclusive_probe: Option<(String, String)>,
    pub settings: Vec<MockSetting>,
}

impl AppState {
    pub fn new_mock(data_root_display: String, mouse_enabled: bool) -> Self {
        let mut tracks = vec![
            MockTrack {
                id: 1,
                title: "One Summer".to_string(),
                artist: "Mali".to_string(),
                album: "Evening Songs".to_string(),
                genre: "Jazz".to_string(),
                disc_no: 1,
                track_no: 2,
                duration_sec: 222,
            },
            MockTrack {
                id: 2,
                title: "Night Bus".to_string(),
                artist: "Lum".to_string(),
                album: "First Light".to_string(),
                genre: "Rock".to_string(),
                disc_no: 1,
                track_no: 1,
                duration_sec: 248,
            },
            MockTrack {
                id: 3,
                title: "เพลงกลางคืน".to_string(),
                artist: "มาลี".to_string(),
                album: "คืนฝนพรำ".to_string(),
                genre: "Jazz".to_string(),
                disc_no: 1,
                track_no: 1,
                duration_sec: 215,
            },
            MockTrack {
                id: 4,
                title: "Night Blue".to_string(),
                artist: "Mali".to_string(),
                album: "Evening Songs".to_string(),
                genre: "Jazz".to_string(),
                disc_no: 1,
                track_no: 1,
                duration_sec: 198,
            },
        ];

        // Populate a long list (120 rows total) so scrolling and PageUp/Down/g/G are genuinely exercised.
        for i in 5..=120u64 {
            tracks.push(MockTrack {
                id: i,
                title: format!("Archive Track {i:03}"),
                artist: if i % 2 == 0 {
                    "Mali".to_string()
                } else {
                    "Lum".to_string()
                },
                album: if i % 2 == 0 {
                    "Evening Songs".to_string()
                } else {
                    "First Light".to_string()
                },
                genre: if i % 3 == 0 {
                    "Rock".to_string()
                } else {
                    "Jazz".to_string()
                },
                disc_no: 1,
                track_no: i as u16,
                duration_sec: 180 + (i as u32 % 90),
            });
        }

        let eq_centers = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
        let eq_bands = eq_centers
            .iter()
            .enumerate()
            .map(|(idx, &hz)| MockEqBand {
                index: (idx + 1) as u8,
                hz,
                q_tenths: 10,
                gain_db: 0,
            })
            .collect();

        Self {
            focus: FocusPane::Nav,
            live_browse: false,
            catalog_pages: None,
            catalog_request: None,
            catalog_pending: None,
            catalog_not_before: None,
            route_stack: vec![RouteFrame::top_level(Route::Library)],
            nav_selected: 0,
            saved_route_selection: [0; 17],
            modal: None,
            mouse_enabled,

            transport: TransportStatus::Playing,
            device_id: String::new(),
            signal: String::new(),
            playing_id: None,
            restart_previous: false,
            current_title: "One Summer".to_string(),
            current_artist: "Mali".to_string(),
            current_album: "Evening Songs".to_string(),
            position_sec: 42,
            duration_sec: 222,
            volume: 80,
            replay_gain: crate::audio::ReplayGain::Off,
            preamp_db: 0.,
            active_device: "System default (Speakers)".to_string(),

            track_sort: TrackSort::TitleAsc,
            search_query: String::new(),
            search_editing: false,
            search_mode: SearchMode::Fuzzy,
            search_deep: false,
            help_filter: String::new(),
            help_editing: false,
            eq_preset: "Flat".to_string(),
            themes: Default::default(),
            eq_presets: Default::default(),
            scan_active: false,
            status_notice: None,
            next_request_id: 1,
            viewport_rows: 10,
            dirty: true,
            should_quit: false,

            roots: vec![
                MockRoot {
                    id: 1,
                    path: r"D:\Music".to_string(),
                    tracks: 8243,
                    online: true,
                },
                MockRoot {
                    id: 2,
                    path: r"E:\Archive".to_string(),
                    tracks: 91024,
                    online: false,
                },
            ],
            tracks,
            artists: vec![
                MockArtist {
                    name: "Mali".to_string(),
                    albums: 3,
                    tracks: 28,
                },
                MockArtist {
                    name: "Lum".to_string(),
                    albums: 1,
                    tracks: 10,
                },
                MockArtist {
                    name: "มาลี".to_string(),
                    albums: 2,
                    tracks: 14,
                },
            ],
            albums: vec![
                MockAlbum {
                    title: "Evening Songs".to_string(),
                    album_artist: "Mali".to_string(),
                },
                MockAlbum {
                    title: "First Light".to_string(),
                    album_artist: "Various Artists".to_string(),
                },
                MockAlbum {
                    title: "คืนฝนพรำ".to_string(),
                    album_artist: "มาลี".to_string(),
                },
            ],
            genres: vec![
                MockGenre {
                    name: "Jazz".to_string(),
                    tracks: 128,
                },
                MockGenre {
                    name: "Rock".to_string(),
                    tracks: 390,
                },
            ],
            folders: vec![
                MockFolderEntry {
                    name: "Bangkok".to_string(),
                    is_dir: true,
                },
                MockFolderEntry {
                    name: "01 Opening.flac".to_string(),
                    is_dir: false,
                },
                MockFolderEntry {
                    name: "02 เพลงกลางคืน.flac".to_string(),
                    is_dir: false,
                },
            ],
            queue_state: Queue::default(),
            collections: Collections::default(),
            queue: vec![
                MockQueueItem {
                    track_id: 1,
                    id: 1,
                    title: "One Summer".to_string(),
                    artist: "Mali".to_string(),
                    state: "Playing",
                },
                MockQueueItem {
                    track_id: 2,
                    id: 2,
                    title: "Night Bus".to_string(),
                    artist: "Lum".to_string(),
                    state: "Next",
                },
                MockQueueItem {
                    track_id: 3,
                    id: 3,
                    title: "เพลงกลางคืน".to_string(),
                    artist: "มาลี".to_string(),
                    state: "Queued",
                },
            ],
            playlists: vec![
                MockPlaylist {
                    name: "Morning".to_string(),
                    entries: vec!["One Summer".to_string(), "Night Blue".to_string()],
                },
                MockPlaylist {
                    name: "Albums for travel".to_string(),
                    entries: vec!["Night Bus".to_string(), "เพลงกลางคืน".to_string()],
                },
            ],
            favorites: vec![
                MockFavorite {
                    title: "Night Bus".to_string(),
                    added: "Dec 02".to_string(),
                },
                MockFavorite {
                    title: "One Summer".to_string(),
                    added: "Dec 01".to_string(),
                },
            ],
            recent: vec![
                MockRecent {
                    id: 1,
                    track: 0,
                    started: "10:32".to_string(),
                    title: "One Summer".to_string(),
                    heard: "3:42".to_string(),
                },
                MockRecent {
                    id: 2,
                    track: 0,
                    started: "10:28".to_string(),
                    title: "Night Bus".to_string(),
                    heard: "3:10".to_string(),
                },
            ],
            eq_bands,
            exclusive_probe: None,
            devices: vec![
                MockDevice {
                    id: String::new(),
                    name: "System default (Speakers)".to_string(),
                    status: "active",
                    available: true,
                },
                MockDevice {
                    id: String::new(),
                    name: "USB DAC".to_string(),
                    status: "connected",
                    available: true,
                },
                MockDevice {
                    id: String::new(),
                    name: "Studio DAC".to_string(),
                    status: "unavailable",
                    available: false,
                },
            ],
            settings: vec![
                MockSetting {
                    key: "Theme",
                    value: "Terminal".to_string(),
                },
                MockSetting {
                    key: "Mouse",
                    value: if mouse_enabled { "On" } else { "Off" }.to_string(),
                },
                MockSetting {
                    key: "ReplayGain",
                    value: "Track".to_string(),
                },
                MockSetting {
                    key: "Data folder",
                    value: data_root_display,
                },
            ],
        }
    }

    pub fn routes(&self) -> impl Iterator<Item = Route> + use<> {
        let live = self.live_browse;
        Route::ALL
            .into_iter()
            .filter(move |r| !live || !matches!(r, Route::Equalizer | Route::Spectrum))
    }

    pub fn nav_index(&self) -> usize {
        self.routes()
            .position(|r| r.index() == self.nav_selected)
            .unwrap_or(0)
    }

    pub fn current_frame(&self) -> &RouteFrame {
        self.route_stack
            .last()
            .expect("route_stack always has at least one frame")
    }

    pub fn current_frame_mut(&mut self) -> &mut RouteFrame {
        self.route_stack
            .last_mut()
            .expect("route_stack always has at least one frame")
    }

    pub fn current_route(&self) -> Route {
        self.current_frame().route
    }

    /// True when printable keys should go into a text field rather than global shortcuts.
    pub fn is_text_input_active(&self) -> bool {
        if self.modal.is_some() {
            return true;
        }
        match self.current_route() {
            Route::Search => self.search_editing && self.focus == FocusPane::Content,
            Route::Help => self.help_editing && self.focus == FocusPane::Content,
            _ => false,
        }
    }

    /// Filtered search tracks matching `self.search_query`.
    pub fn filtered_search_tracks(&self) -> Vec<&MockTrack> {
        let q = self.search_query.trim().to_lowercase();
        if q.is_empty() {
            return self.tracks.iter().take(20).collect();
        }
        self.tracks
            .iter()
            .filter(|t| {
                t.title.to_lowercase().contains(&q)
                    || t.artist.to_lowercase().contains(&q)
                    || t.album.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// Filtered key bindings for the Help route.
    pub fn filtered_help_bindings(&self) -> Vec<KeyBinding> {
        let context_frame = self
            .route_stack
            .iter()
            .rev()
            .find(|f| f.route != Route::Help);
        let (context_route, context_ctx) = match context_frame {
            Some(f) => (f.route, &f.context),
            None => (Route::Library, &RouteContext::TopLevel),
        };
        let q = self.help_filter.trim().to_lowercase();
        let mut bindings = live_key_bindings(context_route, context_ctx);
        if self.live_browse {
            bindings.retain(|b| b.keys != "a");
            if context_route == Route::Library {
                bindings.push(KeyBinding {
                    keys: "a",
                    description: "Add library root",
                    scope: "Library",
                });
            }
            if context_route == Route::Devices {
                bindings.push(KeyBinding {
                    keys: "P",
                    description: "Probe exclusive 48 kHz stereo 24-bit PCM",
                    scope: "Devices",
                });
            }
            if context_route == Route::Playlists {
                bindings.push(KeyBinding {
                    keys: "E",
                    description: "Enqueue playlist",
                    scope: "Playlists",
                });
            }
            if matches!(context_ctx, RouteContext::PlaylistEntries { .. }) {
                bindings.push(KeyBinding {
                    keys: "J / K / Del",
                    description: "Move down / up / remove",
                    scope: "Playlist",
                });
            }
            if matches!(
                context_route,
                Route::Tracks | Route::Folders | Route::Search | Route::Queue | Route::Favorites
            ) {
                bindings.push(KeyBinding {
                    keys: "a / f",
                    description: "Add to playlist / toggle favorite",
                    scope: "Tracks",
                });
            }
            if context_route == Route::Queue {
                bindings.push(KeyBinding {
                    keys: "s",
                    description: "Shuffle off / random / smart",
                    scope: "Queue",
                });
                bindings.push(KeyBinding {
                    keys: "r",
                    description: "Repeat off / all / one",
                    scope: "Queue",
                });
            }
            if matches!(
                context_route,
                Route::Tracks | Route::Folders | Route::Search | Route::Queue | Route::Favorites
            ) {
                bindings.push(KeyBinding {
                    keys: "e",
                    description: "Append track to queue",
                    scope: "Tracks",
                });
            }
            bindings.push(KeyBinding {
                keys: "x",
                description: "Stop playback",
                scope: "Global",
            });
        }
        bindings
            .into_iter()
            .filter(|b| {
                q.is_empty()
                    || b.keys.to_lowercase().contains(&q)
                    || b.description.to_lowercase().contains(&q)
                    || b.scope.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// Single authoritative ordered list of displayed track IDs for `Route::Tracks`
    /// across top-level, album, genre, and playlist drill-down contexts.
    pub fn displayed_track_ids(&self) -> Vec<u64> {
        let frame = self.current_frame();
        if frame.route != Route::Tracks {
            return Vec::new();
        }

        let mut list: Vec<&MockTrack> = match &frame.context {
            RouteContext::AlbumTracks { album, .. } => {
                let mut rows: Vec<&MockTrack> =
                    self.tracks.iter().filter(|t| t.album == *album).collect();
                rows.sort_by(|a, b| {
                    a.disc_no
                        .cmp(&b.disc_no)
                        .then_with(|| a.track_no.cmp(&b.track_no))
                        .then_with(|| a.id.cmp(&b.id))
                });
                return rows.into_iter().map(|t| t.id).collect();
            }
            RouteContext::PlaylistEntries { playlist, .. } => {
                let Some(pl) = self.playlists.iter().find(|p| p.name == *playlist) else {
                    return Vec::new();
                };
                return pl
                    .entries
                    .iter()
                    .filter_map(|title| {
                        self.tracks.iter().find(|t| t.title == *title).map(|t| t.id)
                    })
                    .collect();
            }
            RouteContext::GenreTracks { genre } => {
                self.tracks.iter().filter(|t| t.genre == *genre).collect()
            }
            _ => self.tracks.iter().collect(),
        };

        match self.track_sort {
            TrackSort::TitleAsc => {
                list.sort_by(|a, b| {
                    a.title
                        .to_lowercase()
                        .cmp(&b.title.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            TrackSort::AlbumOrder => {
                list.sort_by(|a, b| {
                    a.album
                        .to_lowercase()
                        .cmp(&b.album.to_lowercase())
                        .then_with(|| a.disc_no.cmp(&b.disc_no))
                        .then_with(|| a.track_no.cmp(&b.track_no))
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
        }

        list.into_iter().map(|t| t.id).collect()
    }

    pub fn track_by_id(&self, id: u64) -> Option<&MockTrack> {
        self.tracks.iter().find(|t| t.id == id)
    }

    /// Displayed tracks in exact presentation order for `Route::Tracks`.
    pub fn displayed_tracks(&self) -> Vec<&MockTrack> {
        self.displayed_track_ids()
            .into_iter()
            .filter_map(|id| self.track_by_id(id))
            .collect()
    }

    /// Currently selected track on `Route::Tracks` using the displayed track ID source.
    pub fn selected_displayed_track(&self) -> Option<&MockTrack> {
        let sel = self.current_frame().selected;
        let id = self.displayed_track_ids().get(sel).copied()?;
        self.track_by_id(id)
    }

    /// Number of selectable rows on the active route/context.
    pub(crate) fn catalog_view(&self) -> Option<crate::db::browse::View> {
        use crate::db::browse::{Filter, View};
        if !self.live_browse {
            return None;
        }
        let frame = self.current_frame();
        let album_order = self.track_sort == TrackSort::AlbumOrder;
        match &frame.catalog {
            Some(View::Tracks(filter @ Filter::Genre(_), _)) => {
                return Some(View::Tracks(filter.clone(), album_order));
            }
            Some(view) => return Some(view.clone()),
            None => {}
        }
        match (frame.route, &frame.context) {
            (Route::Artists, _) => Some(View::Artists),
            (Route::Albums, _) => Some(View::Albums(None)),
            (Route::Genres, _) => Some(View::Genres),
            (Route::Folders, _) => Some(View::Roots),
            (Route::Search, _) => {
                let query = crate::db::search::Query::new(
                    &self.search_query,
                    self.search_mode == SearchMode::Substring,
                );
                Some(View::Search(if self.search_mode == SearchMode::Fuzzy {
                    query.with_fuzzy(self.search_deep)
                } else {
                    query
                }))
            }
            (Route::Tracks, RouteContext::TopLevel) => Some(View::Tracks(Filter::All, album_order)),
            _ => None,
        }
    }

    fn load_catalog(&mut self) {
        self.catalog_pages = None;
        self.catalog_pending = None;
        self.catalog_request = None;
        self.catalog_not_before = None;
        if let Some(view) = self.catalog_view() {
            let id = self.alloc_request_id();
            let frame = self.current_frame_mut();
            let seek = frame.seek.clone();
            let message = if matches!(view, crate::db::browse::View::Search(_)) {
                "Searching catalog…"
            } else {
                "Reading catalog…"
            };
            frame.view_state = ViewState::Loading {
                message: message.into(),
            };
            self.catalog_pending = Some(id);
            self.catalog_request = Some((id, view, seek));
        }
    }

    pub(crate) fn finish_catalog(
        &mut self,
        id: u64,
        result: Result<crate::db::browse::Pages, String>,
    ) {
        if self.catalog_pending != Some(id) {
            return;
        }
        self.catalog_pending = None;
        match result {
            Ok(pages) => {
                let frame = self.current_frame_mut();
                if let Some(index) = pages
                    .current
                    .rows
                    .iter()
                    .position(|row| frame.bookmark.as_ref() == Some(&row.cursor))
                {
                    frame.selected = index;
                }
                frame.view_state = ViewState::Ready;
                self.catalog_pages = Some(pages);
                self.sync_empty_view_state();
                self.clamp_scroll();
            }
            Err(reason) => {
                self.current_frame_mut().view_state = ViewState::Error {
                    reason,
                    retry_hint: "Press r to retry".into(),
                }
            }
        }
        self.dirty = true;
    }

    fn catalog_jump(&mut self, seek: crate::db::browse::Seek, selected: usize) {
        let frame = self.current_frame_mut();
        frame.seek = seek;
        frame.bookmark = None;
        frame.selected = selected;
        frame.scroll_offset = 0;
        self.load_catalog();
        self.dirty = true;
    }

    fn remember_catalog_selection(&mut self) {
        let selected = self.current_frame().selected;
        if let Some(row) = self
            .catalog_pages
            .as_ref()
            .and_then(|p| p.current.rows.get(selected))
        {
            self.current_frame_mut().bookmark = Some(row.cursor.clone());
        }
    }

    pub(crate) fn refresh_catalog(&mut self) {
        if self.current_route() == Route::Search {
            self.refresh_search(false);
        } else if self.catalog_view().is_some() {
            self.remember_catalog_selection();
            self.load_catalog();
            self.dirty = true;
        }
    }

    pub(crate) fn refresh_search(&mut self, debounce: bool) {
        if self.live_browse && self.current_route() == Route::Search {
            if let Some((at, _)) = self.search_query.char_indices().nth(256) {
                self.search_query.truncate(at);
            }
            if debounce {
                self.search_deep = false;
            }
            self.catalog_jump(crate::db::browse::Seek::First, 0);
            if debounce {
                self.catalog_not_before =
                    Some(std::time::Instant::now() + std::time::Duration::from_millis(40));
            }
        }
    }

    fn cycle_search_mode(&mut self) {
        self.search_mode = self.search_mode.next();
        self.search_deep = false;
        self.refresh_search(false);
    }

    pub fn active_list_len(&self) -> usize {
        if self.live_browse {
            match self.current_route() {
                Route::Playlists => return self.collections.lists.len(),
                Route::Favorites => return self.collections.favorites.len(),
                _ if matches!(
                    self.current_frame().context,
                    RouteContext::PlaylistEntries { .. }
                ) =>
                {
                    return self.open_playlist().map_or(0, |p| p.entries.len());
                }
                _ => {}
            }
        }
        if self.catalog_view().is_some() {
            return self
                .catalog_pages
                .as_ref()
                .map_or(0, |p| p.current.rows.len());
        }
        let frame = self.current_frame();
        match (frame.route, &frame.context) {
            (Route::Library, _) => self.roots.len(),
            (Route::Tracks, _) => self.displayed_track_ids().len(),
            (Route::Artists, _) => self.artists.len(),
            (Route::Albums, RouteContext::ArtistAlbums { artist }) => self
                .albums
                .iter()
                .filter(|a| a.album_artist == *artist || a.album_artist == "Various Artists")
                .count(),
            (Route::Albums, _) => self.albums.len(),
            (Route::Genres, _) => self.genres.len(),
            (Route::Folders, _) => self.folders.len(),
            (Route::Search, _) => self.filtered_search_tracks().len(),
            (Route::Playing, _) => 1,
            (Route::Queue, _) => self.queue.len(),
            (Route::Playlists, _) => self.playlists.len(),
            (Route::Favorites, _) => self.favorites.len(),
            (Route::Recent, _) => self.recent.len(),
            (Route::Equalizer, _) => self.eq_bands.len(),
            (Route::Spectrum, _) => 1,
            (Route::Devices, _) => self.devices.len(),
            (Route::Settings, _) => self.settings.len(),
            (Route::Help, _) => self.filtered_help_bindings().len(),
        }
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }

    pub(crate) fn sync_empty_view_state(&mut self) {
        let len = self.active_list_len();
        let route = self.current_route();
        let frame = self.current_frame_mut();
        if matches!(
            frame.view_state,
            ViewState::Error { .. } | ViewState::Offline { .. } | ViewState::Loading { .. }
        ) {
            return;
        }
        if len == 0 {
            frame.selected = 0;
            frame.scroll_offset = 0;
            frame.view_state = ViewState::Empty {
                message: format!("No items in {}", route.title()),
                next_action: match route {
                    Route::Favorites => "Press f on any track to add a favorite".to_string(),
                    Route::Search => "Edit query or press F2 to change search mode".to_string(),
                    Route::Help => "Clear filter to see all keybindings".to_string(),
                    _ => "Press h/Backspace to return".to_string(),
                },
            };
        } else {
            frame.view_state = ViewState::Ready;
            if frame.selected >= len {
                frame.selected = len - 1;
            }
        }
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let visible = self.viewport_rows.max(1);
        let frame = self.current_frame_mut();
        if frame.selected < frame.scroll_offset {
            frame.scroll_offset = frame.selected;
        } else if frame.selected >= frame.scroll_offset.saturating_add(visible) {
            frame.scroll_offset = frame.selected.saturating_add(1).saturating_sub(visible);
        }
    }

    fn switch_top_level_route(&mut self, route: Route, effects: &mut Vec<Effect>) {
        let current = self.current_route();
        if self.route_stack.len() == 1 {
            self.saved_route_selection[current.index()] = self.current_frame().selected;
        }
        self.nav_selected = route.index();
        let mut frame = RouteFrame::top_level(route);
        frame.selected = self.saved_route_selection[route.index()];
        self.route_stack.clear();
        self.route_stack.push(frame);
        self.load_catalog();
        self.search_editing = route == Route::Search;
        self.help_editing = route == Route::Help;
        self.sync_empty_view_state();
        self.clamp_scroll();
        let req_id = self.alloc_request_id();
        effects.push(Effect::LoadRoute {
            request_id: req_id,
            route,
        });
        self.dirty = true;
    }

    fn push_route(&mut self, frame: RouteFrame, effects: &mut Vec<Effect>) {
        let route = frame.route;
        self.nav_selected = route.index();
        self.route_stack.push(frame);
        self.load_catalog();
        self.focus = FocusPane::Content;
        self.search_editing = route == Route::Search;
        self.help_editing = route == Route::Help;
        self.sync_empty_view_state();
        self.clamp_scroll();
        let req_id = self.alloc_request_id();
        effects.push(Effect::LoadRoute {
            request_id: req_id,
            route,
        });
        self.dirty = true;
    }

    fn pop_route(&mut self) -> bool {
        if self.route_stack.len() > 1 {
            self.route_stack.pop();
            self.load_catalog();
            let route = self.current_route();
            self.nav_selected = route.index();
            self.search_editing = false;
            self.help_editing = false;
            self.clamp_scroll();
            self.dirty = true;
            true
        } else {
            false
        }
    }
}

/// Synchronous reducer translating `Event` into state transitions and `Effect`s.
pub fn reduce(state: &mut AppState, event: Event, effects: &mut Vec<Effect>) {
    match event {
        Event::TrackEnded { failed } => state.queue_step(false, Some(failed)),
        Event::Shutdown => {
            state.should_quit = true;
        }
        Event::Resize(_, h) => {
            state.viewport_rows = (h as usize).saturating_sub(6).max(1);
            state.clamp_scroll();
            state.dirty = true;
        }
        Event::Tick => {
            if !state.live_browse
                && state.transport == TransportStatus::Playing
                && state.duration_sec > 0
            {
                state.position_sec = (state.position_sec + 1).min(state.duration_sec);
                state.dirty = true;
            }
        }
        Event::ScanProgress(message) => {
            state.status_notice = Some(message.clone());
            if state.current_route() == Route::Library {
                state.current_frame_mut().view_state = ViewState::Loading { message };
            }
            state.dirty = true;
        }
        Event::ScanFinished(roots, message) => {
            state.scan_active = false;
            state.status_notice = Some(message);
            if let Some(roots) = roots {
                state.roots = roots;
            }
            for frame in &mut state.route_stack {
                if frame.route == Route::Library {
                    frame.view_state = ViewState::Ready;
                    frame.selected = frame.selected.min(state.roots.len().saturating_sub(1));
                }
            }
            if state.live_browse && state.current_route() == Route::Search {
                state.refresh_search(false);
            } else if state.catalog_view().is_some() {
                state.remember_catalog_selection();
                state.load_catalog();
            }
            state.clamp_scroll();
            state.dirty = true;
        }
        Event::PageReady { .. } => {
            if matches!(state.current_frame().view_state, ViewState::Loading { .. }) {
                state.current_frame_mut().view_state = ViewState::Ready;
                state.sync_empty_view_state();
                state.dirty = true;
            }
        }
        Event::Failed { reason, .. } => {
            state.current_frame_mut().view_state = ViewState::Error {
                reason,
                retry_hint: "Press r to retry or Esc to dismiss".to_string(),
            };
            state.dirty = true;
        }
        Event::Input(action) => reduce_action(state, action, effects),
    }
}

fn reduce_action(state: &mut AppState, action: Action, effects: &mut Vec<Effect>) {
    // Quit always exits cleanly (Ctrl+C, or q outside text input).
    if matches!(action, Action::Quit) {
        state.should_quit = true;
        return;
    }

    // Modal traps all input until confirmed or cancelled.
    if state.modal.is_some() {
        reduce_modal_action(state, action, effects);
        return;
    }

    if action == Action::ToggleDeepSearch {
        if let Some(crate::db::browse::View::Search(query)) = state.catalog_view()
            && let Some(deep) = query.fuzzy_scope()
        {
            state.search_deep = !deep;
            state.refresh_search(false);
        }
        return;
    }

    // Text-input mode on Search / Help captures printable chars and Backspace; Esc exits edit mode first.
    if state.is_text_input_active() {
        match action {
            Action::TextChar(ch) => {
                match state.current_route() {
                    Route::Search => {
                        state.search_query.push(ch);
                        state.refresh_search(true);
                    }
                    Route::Help => state.help_filter.push(ch),
                    _ => {}
                }
                state.current_frame_mut().selected = 0;
                state.sync_empty_view_state();
                state.dirty = true;
                return;
            }
            Action::Paste(clean) => {
                match state.current_route() {
                    Route::Search if state.live_browse => {
                        state.search_query.extend(clean.chars().take(256));
                        state.refresh_search(true);
                    }
                    Route::Search => state.search_query.push_str(&clean),
                    Route::Help => state.help_filter.push_str(&clean),
                    _ => {}
                }
                state.current_frame_mut().selected = 0;
                state.sync_empty_view_state();
                state.dirty = true;
                return;
            }
            Action::Backspace => {
                let field = match state.current_route() {
                    Route::Search => &mut state.search_query,
                    Route::Help => &mut state.help_filter,
                    _ => return,
                };
                if let Some((idx, _)) = field.grapheme_indices(true).next_back() {
                    field.truncate(idx);
                    state.refresh_search(true);
                    state.current_frame_mut().selected = 0;
                    state.sync_empty_view_state();
                    state.dirty = true;
                }
                return;
            }
            Action::Cancel => {
                if state.current_route() == Route::Search && state.search_editing {
                    state.search_editing = false;
                    state.dirty = true;
                    return;
                }
                if state.current_route() == Route::Help && state.help_editing {
                    state.help_editing = false;
                    state.dirty = true;
                    return;
                }
            }
            Action::Enter => {
                if state.current_route() == Route::Search {
                    state.search_editing = false;
                    state.dirty = true;
                    return;
                }
                if state.current_route() == Route::Help {
                    state.help_editing = false;
                    state.dirty = true;
                    return;
                }
            }
            Action::SwitchPane => {
                if state.current_route() == Route::Search {
                    state.search_editing = false;
                    state.dirty = true;
                    return;
                }
                if state.current_route() == Route::Help {
                    state.help_editing = false;
                    state.dirty = true;
                    return;
                }
            }
            Action::CycleSearchMode if state.current_route() == Route::Search => {
                state.cycle_search_mode();
                state.dirty = true;
                return;
            }
            _ => {}
        }
    }

    match action {
        Action::SwitchPane => {
            state.focus = match state.focus {
                FocusPane::Nav => FocusPane::Content,
                FocusPane::Content => FocusPane::Nav,
            };
            state.dirty = true;
        }
        Action::MoveUp | Action::MouseScrollUp => move_selection(state, -1, effects),
        Action::MoveDown | Action::MouseScrollDown => move_selection(state, 1, effects),
        Action::JumpFirst => jump_selection(state, true, effects),
        Action::JumpLast => jump_selection(state, false, effects),
        Action::PageUp => {
            let step = -(state.viewport_rows.max(1) as isize);
            move_selection(state, step, effects);
        }
        Action::PageDown => {
            let step = state.viewport_rows.max(1) as isize;
            move_selection(state, step, effects);
        }
        Action::Enter | Action::Open => handle_enter(state, effects),
        Action::Back => {
            if !state.pop_route() && state.focus == FocusPane::Content {
                state.focus = FocusPane::Nav;
                state.dirty = true;
            }
        }
        Action::Cancel => {
            if matches!(state.current_frame().view_state, ViewState::Error { .. }) {
                state.current_frame_mut().view_state = ViewState::Ready;
                state.status_notice = Some("Error dismissed".to_string());
                state.dirty = true;
            } else {
                state.pop_route();
            }
        }
        Action::OpenSearch if state.live_browse && state.current_route() == Route::Search => {
            state.focus = FocusPane::Content;
            state.search_editing = true;
            state.dirty = true;
        }
        Action::OpenSearch => {
            state.push_route(RouteFrame::top_level(Route::Search), effects);
        }
        Action::OpenHelp => {
            if state.current_route() != Route::Help {
                let mut frame = RouteFrame::top_level(Route::Help);
                frame.selected = 0;
                state.push_route(frame, effects);
            }
        }
        Action::Stop if state.live_browse => state.queue_stop(effects),
        Action::Stop => state.stop_playback(effects),
        Action::CycleShuffle if state.live_browse && state.current_route() == Route::Queue => {
            state.request_queue(Edit::Shuffle);
        }
        Action::CycleRepeat if state.live_browse && state.current_route() == Route::Queue => {
            state.request_queue(Edit::Repeat(state.queue_state.repeat.next()));
        }
        Action::Enqueue if state.live_browse && state.focus == FocusPane::Content => {
            if state.current_route() == Route::Playlists
                && let Some(pl) = state.collections.lists.get(state.current_frame().selected)
            {
                state.request_queue(Edit::Collection(Change::Enqueue(pl.key)));
            } else if let Some(track) = state.live_track() {
                state.request_queue(Edit::Append(track));
            }
        }
        Action::TogglePlayPause if state.live_browse => {
            if state.playing_id.is_some() {
                effects.push(Effect::TogglePlayback);
            } else {
                state.queue_step(false, None);
            }
        }
        Action::TogglePlayPause => {
            state.transport = match state.transport {
                TransportStatus::Playing => TransportStatus::Paused,
                TransportStatus::Paused | TransportStatus::Idle => TransportStatus::Playing,
                TransportStatus::DeviceLost => TransportStatus::DeviceLost,
            };
            effects.push(Effect::TogglePlayback);
            state.dirty = true;
        }
        Action::NextTrack | Action::PrevTrack if state.live_browse => {
            state.queue_step(action == Action::PrevTrack, None);
        }
        Action::NextTrack => {
            if state.queue.len() > 1 {
                let first = state.queue.remove(0);
                state.queue.push(first);
                if let Some(now) = state.queue.first() {
                    state.current_title = now.title.clone();
                    state.current_artist = now.artist.clone();
                    state.position_sec = 0;
                }
            }
            effects.push(Effect::NextTrack);
            state.dirty = true;
        }
        Action::PrevTrack => {
            if state.queue.len() > 1 {
                if let Some(last) = state.queue.pop() {
                    state.queue.insert(0, last);
                }
                if let Some(now) = state.queue.first() {
                    state.current_title = now.title.clone();
                    state.current_artist = now.artist.clone();
                    state.position_sec = 0;
                }
            }
            effects.push(Effect::PrevTrack);
            state.dirty = true;
        }
        Action::VolumeUp => {
            state.volume = state.volume.saturating_add(5).min(100);
            effects.push(Effect::SetVolume(state.volume));
            state.dirty = true;
        }
        Action::VolumeDown => {
            state.volume = state.volume.saturating_sub(5);
            effects.push(Effect::SetVolume(state.volume));
            state.dirty = true;
        }
        Action::SeekForward if state.current_route() == Route::Playing => {
            if !state.live_browse {
                state.position_sec = state.position_sec.saturating_add(5).min(state.duration_sec);
            }
            effects.push(Effect::SeekDeltaSec(5));
            state.dirty = true;
        }
        Action::SeekBackward if state.current_route() == Route::Playing => {
            if !state.live_browse {
                state.position_sec = state.position_sec.saturating_sub(5);
            }
            effects.push(Effect::SeekDeltaSec(-5));
            state.dirty = true;
        }
        Action::OpenContextMenu if state.live_browse && state.live_track().is_some() => {
            if let Some(track) = state.live_track() {
                state.modal = Some(ModalState {
                    kind: ModalKind::AddTrack(track),
                    title: "Add to playlist".into(),
                    prompt: "Existing playlist name:".into(),
                    input: String::new(),
                    prior_focus: state.focus,
                    default_cancel: false,
                });
                state.dirty = true;
            }
        }
        Action::OpenContextMenu if state.live_browse && state.current_route() != Route::Library => {
        }
        Action::OpenContextMenu => {
            let prior_focus = state.focus;
            if state.current_route() == Route::Library {
                state.modal = Some(ModalState {
                    kind: ModalKind::AddRoot,
                    title: "Add Library Root".to_string(),
                    prompt: "Folder path (Enter adds, Esc cancels):".to_string(),
                    input: String::new(),
                    prior_focus,
                    default_cancel: false,
                });
            } else {
                state.modal = Some(ModalState {
                    kind: ModalKind::ContextAction {
                        subject: state.current_route().title().to_string(),
                    },
                    title: "Context Actions".to_string(),
                    prompt: "Action note or filter (Enter confirms, Esc cancels):".to_string(),
                    input: String::new(),
                    prior_focus,
                    default_cancel: false,
                });
            }
            state.dirty = true;
        }
        Action::Rebuild | Action::Detach if state.current_route() == Route::Library => {
            state.dirty = true;
            if state.scan_active {
                state.status_notice = Some("Scan busy. Retry after it finishes.".into());
                return;
            }
            let (kind, title, prompt) = if action == Action::Rebuild {
                (
                    ModalKind::Rebuild,
                    "Rebuild library",
                    "Type rebuild to reread all roots".into(),
                )
            } else if let Some(root) = state.roots.get(state.current_frame().selected) {
                (
                    ModalKind::Detach { root_id: root.id },
                    "Detach root",
                    format!("Type detach for #{} {}", root.id, root.path),
                )
            } else {
                state.status_notice = Some("No root selected".into());
                return;
            };
            state.modal = Some(ModalState {
                kind,
                title: title.into(),
                prompt,
                input: String::new(),
                prior_focus: state.focus,
                default_cancel: true,
            });
        }
        Action::Scan if state.catalog_view().is_some() => {
            state.catalog_jump(crate::db::browse::Seek::First, 0);
        }
        Action::Scan => {
            if matches!(state.current_frame().view_state, ViewState::Error { .. }) {
                state.current_frame_mut().view_state = ViewState::Ready;
                state.status_notice = Some("Recovered from error state".to_string());
                state.dirty = true;
            } else if state.current_route() == Route::Library && !state.scan_active {
                state.scan_active = true;
                state.current_frame_mut().view_state = ViewState::Loading {
                    message: "Scanning library roots...".to_string(),
                };
                effects.push(Effect::StartScan(None));
                state.dirty = true;
            }
        }
        Action::CancelScan if state.current_route() == Route::Library && state.scan_active => {
            if matches!(state.current_frame().view_state, ViewState::Loading { .. }) {
                state.current_frame_mut().view_state = ViewState::Ready;
            }
            state.status_notice = Some("Cancelling scan...".to_string());
            effects.push(Effect::CancelScan);
            state.dirty = true;
        }
        Action::CycleSort
            if matches!(
                state.catalog_view(),
                Some(crate::db::browse::View::Tracks(
                    crate::db::browse::Filter::All | crate::db::browse::Filter::Genre(_),
                    _
                ))
            ) =>
        {
            state.track_sort = state.track_sort.toggle();
            state.catalog_jump(crate::db::browse::Seek::First, 0);
        }
        Action::CycleSort
            if state.current_route() == Route::Tracks
                && state.current_frame().context.supports_track_sort() =>
        {
            let selected_id = state.selected_displayed_track().map(|t| t.id);
            state.track_sort = state.track_sort.toggle();
            if let Some(id) = selected_id
                && let Some(new_idx) = state
                    .displayed_track_ids()
                    .iter()
                    .position(|&tid| tid == id)
            {
                state.current_frame_mut().selected = new_idx;
                if state.route_stack.len() == 1 {
                    state.saved_route_selection[Route::Tracks.index()] = new_idx;
                }
            }
            state.clamp_scroll();
            state.status_notice = Some(format!("Sort: {}", state.track_sort.label()));
            state.dirty = true;
        }
        Action::CycleSearchMode if state.current_route() == Route::Search => {
            state.cycle_search_mode();
            state.dirty = true;
        }
        Action::MoveQueueUp | Action::MoveQueueDown | Action::DeleteItem
            if state.live_browse && state.open_playlist().is_some() =>
        {
            let i = state.current_frame().selected;
            if let Some(pl) = state.open_playlist()
                && let Some(row) = pl.entries.get(i)
            {
                let change = match action {
                    Action::DeleteItem => Change::Remove(pl.key, row.id),
                    Action::MoveQueueDown if i + 1 < pl.entries.len() => {
                        Change::Move(pl.key, row.id, i + 1)
                    }
                    Action::MoveQueueUp if i > 0 => Change::Move(pl.key, row.id, i - 1),
                    _ => return,
                };
                state.request_queue(Edit::Collection(change));
            }
        }
        Action::RenamePlaylist | Action::DeleteItem
            if state.live_browse && state.current_route() == Route::Playlists =>
        {
            if let Some(pl) = state.collections.lists.get(state.current_frame().selected) {
                let delete = action == Action::DeleteItem;
                state.modal = Some(ModalState {
                    kind: if delete {
                        ModalKind::DeleteList(pl.key)
                    } else {
                        ModalKind::RenameList(pl.key)
                    },
                    title: if delete {
                        "Delete playlist"
                    } else {
                        "Rename playlist"
                    }
                    .into(),
                    prompt: if delete {
                        format!("Type delete to remove '{}'", pl.name)
                    } else {
                        "New name:".into()
                    },
                    input: if delete {
                        String::new()
                    } else {
                        pl.name.clone()
                    },
                    prior_focus: state.focus,
                    default_cancel: delete,
                });
                state.dirty = true;
            }
        }
        Action::MoveQueueUp | Action::MoveQueueDown | Action::DeleteItem
            if state.live_browse && state.current_route() == Route::Queue =>
        {
            let sel = state.current_frame().selected;
            if let Some(item) = state.queue.get(sel) {
                if action == Action::DeleteItem {
                    state.request_queue(Edit::Remove(item.id));
                } else {
                    let other = if action == Action::MoveQueueUp {
                        sel.checked_sub(1)
                    } else {
                        Some(sel + 1)
                    };
                    if let Some(row) = other.and_then(|i| state.queue.get(i)) {
                        state.request_queue(Edit::Swap(item.id, row.id));
                    }
                }
            }
        }
        Action::MoveQueueUp if state.current_route() == Route::Queue => {
            let sel = state.current_frame().selected;
            if sel > 0 && sel < state.queue.len() {
                state.queue.swap(sel, sel - 1);
                state.current_frame_mut().selected = sel - 1;
                state.dirty = true;
            }
        }
        Action::MoveQueueDown if state.current_route() == Route::Queue => {
            let sel = state.current_frame().selected;
            if sel + 1 < state.queue.len() {
                state.queue.swap(sel, sel + 1);
                state.current_frame_mut().selected = sel + 1;
                state.dirty = true;
            }
        }
        Action::DeleteItem => {
            let sel = state.current_frame().selected;
            match state.current_route() {
                Route::Queue if sel < state.queue.len() => {
                    state.queue.remove(sel);
                    state.sync_empty_view_state();
                    state.dirty = true;
                }
                Route::Playlists if sel < state.playlists.len() => {
                    let name = state.playlists[sel].name.clone();
                    state.modal = Some(ModalState {
                        kind: ModalKind::DeleteConfirm {
                            label: name.clone(),
                        },
                        title: "Delete Playlist".to_string(),
                        prompt: format!("Delete '{name}'? Default: Cancel (Esc)"),
                        input: String::new(),
                        prior_focus: state.focus,
                        default_cancel: true,
                    });
                    state.dirty = true;
                }
                _ => {}
            }
        }
        Action::NewPlaylist if state.current_route() == Route::Playlists => {
            state.modal = Some(ModalState {
                kind: ModalKind::NewPlaylist,
                title: "New Playlist".to_string(),
                prompt: "Playlist name:".to_string(),
                input: String::new(),
                prior_focus: state.focus,
                default_cancel: false,
            });
            state.dirty = true;
        }
        Action::RenamePlaylist if state.current_route() == Route::Playlists => {
            let sel = state.current_frame().selected;
            if let Some(pl) = state.playlists.get(sel) {
                state.modal = Some(ModalState {
                    kind: ModalKind::RenamePlaylist { index: sel },
                    title: "Rename Playlist".to_string(),
                    prompt: format!("Rename '{}':", pl.name),
                    input: pl.name.clone(),
                    prior_focus: state.focus,
                    default_cancel: false,
                });
                state.dirty = true;
            }
        }
        Action::ToggleFavorite if state.live_browse => {
            if let Some(track) = state.live_track() {
                let add = !state.collections.favorites.iter().any(|f| f.track == track);
                state.request_queue(Edit::Collection(Change::Favorite(track, add)));
            }
        }
        Action::ToggleFavorite => {
            let sel = state.current_frame().selected;
            if state.current_route() == Route::Favorites && sel < state.favorites.len() {
                state.favorites.remove(sel);
                state.sync_empty_view_state();
                state.dirty = true;
            } else if state.current_route() == Route::Tracks
                && let Some(track) = state.selected_displayed_track().cloned()
            {
                if let Some(pos) = state.favorites.iter().position(|f| f.title == track.title) {
                    state.favorites.remove(pos);
                } else {
                    state.favorites.insert(
                        0,
                        MockFavorite {
                            title: track.title,
                            added: "Today".to_string(),
                        },
                    );
                }
                state.dirty = true;
            }
        }
        Action::ProbeExclusive if state.live_browse && state.current_route() == Route::Devices => {
            if let Some(dev) = state.devices.get(state.current_frame().selected) {
                state.exclusive_probe = Some((dev.id.clone(), "Checking…".into()));
                effects.push(Effect::ProbeExclusive(dev.id.clone()));
                state.dirty = true;
            }
        }
        Action::CyclePresets if state.live_browse && state.current_route() == Route::Equalizer => {
            if let Some((name, bands)) = state
                .eq_presets
                .iter()
                .skip_while(|(name, _)| **name != state.eq_preset)
                .nth(1)
                .or_else(|| state.eq_presets.first_key_value())
            {
                state.eq_preset.clone_from(name);
                state.eq_bands.clone_from(bands);
                effects.push(Effect::SaveConfig);
                state.dirty = true;
            }
        }
        Action::CyclePresets if state.current_route() == Route::Equalizer => {
            state.eq_preset = match state.eq_preset.as_str() {
                "Flat" => "Warm".to_string(),
                "Warm" => "Vocal".to_string(),
                _ => "Flat".to_string(),
            };
            effects.push(Effect::SaveConfig);
            state.dirty = true;
        }
        Action::MouseClick { .. } => {
            state.dirty = true;
        }
        _ => {}
    }
}

fn reduce_modal_action(state: &mut AppState, action: Action, effects: &mut Vec<Effect>) {
    match action {
        Action::Cancel => {
            if let Some(modal) = state.modal.take() {
                state.focus = modal.prior_focus;
                state.status_notice = Some("Modal cancelled".to_string());
                state.dirty = true;
            }
        }
        Action::TextChar(ch) => {
            if let Some(modal) = state.modal.as_mut() {
                modal.input.push(ch);
                state.dirty = true;
            }
        }
        Action::Paste(clean) => {
            if let Some(modal) = state.modal.as_mut() {
                modal.input.push_str(&clean);
                state.dirty = true;
            }
        }
        Action::Backspace => {
            if let Some(modal) = state.modal.as_mut()
                && let Some((idx, _)) = modal.input.grapheme_indices(true).next_back()
            {
                modal.input.truncate(idx);
                state.dirty = true;
            }
        }
        Action::Enter => {
            if let Some(modal) = state.modal.take() {
                state.focus = modal.prior_focus;
                let trimmed = modal.input.trim().to_string();
                match modal.kind {
                    ModalKind::Rebuild if trimmed == "rebuild" && !state.scan_active => {
                        state.scan_active = true;
                        state.status_notice = Some("Rebuilding library…".into());
                        effects.push(Effect::Rebuild);
                    }
                    ModalKind::Detach { root_id }
                        if trimmed == "detach"
                            && !state.scan_active
                            && state.roots.iter().any(|root| root.id == root_id) =>
                    {
                        state.scan_active = true;
                        effects.push(Effect::Detach(root_id));
                    }
                    ModalKind::Rebuild | ModalKind::Detach { .. } => {
                        state.status_notice = Some("Library change cancelled".into());
                    }
                    ModalKind::AddRoot if state.scan_active => {
                        state.status_notice = Some("Scan busy. Retry after it finishes.".into());
                    }
                    ModalKind::AddRoot if !trimmed.is_empty() => {
                        state.scan_active = true;
                        effects.push(Effect::StartScan(Some(modal.input)));
                    }
                    ModalKind::NewPlaylist if state.live_browse => {
                        state.request_queue(Edit::Collection(Change::Create(trimmed)))
                    }
                    ModalKind::RenameList(k) => {
                        state.request_queue(Edit::Collection(Change::Rename(k, trimmed)))
                    }
                    ModalKind::DeleteList(k) if trimmed == "delete" => {
                        state.request_queue(Edit::Collection(Change::Delete(k)))
                    }
                    ModalKind::AddTrack(track) => {
                        if let Some(pl) = state
                            .collections
                            .lists
                            .iter()
                            .find(|p| p.name.eq_ignore_ascii_case(&trimmed))
                        {
                            state.request_queue(Edit::Collection(Change::Add(pl.key, track)));
                        } else {
                            state.status_notice =
                                Some("Playlist not found. Create it in Playlists with n.".into());
                        }
                    }
                    ModalKind::NewPlaylist if !trimmed.is_empty() => {
                        state.playlists.push(MockPlaylist {
                            name: trimmed,
                            entries: Vec::new(),
                        });
                    }
                    ModalKind::RenamePlaylist { index } if !trimmed.is_empty() => {
                        if let Some(pl) = state.playlists.get_mut(index) {
                            pl.name = trimmed;
                        }
                    }
                    ModalKind::DeleteConfirm { label } => {
                        if let Some(pos) = state.playlists.iter().position(|p| p.name == label) {
                            state.playlists.remove(pos);
                            state.sync_empty_view_state();
                        }
                    }
                    ModalKind::EditEqBand { band_index } => {
                        if let Ok(db) = trimmed.parse::<i8>()
                            && let Some(band) = state.eq_bands.get_mut(band_index)
                        {
                            band.gain_db = db.clamp(-12, 12);
                            if state.live_browse {
                                state.eq_preset = "Custom".into();
                                state
                                    .eq_presets
                                    .insert(state.eq_preset.clone(), state.eq_bands.clone());
                            }
                            effects.push(Effect::SaveConfig);
                        }
                    }
                    _ => {}
                }
                state.dirty = true;
            }
        }
        _ => {}
    }
}

fn move_selection(state: &mut AppState, delta: isize, effects: &mut Vec<Effect>) {
    match state.focus {
        FocusPane::Nav => {
            let max = state.routes().count() - 1;
            let next = state.nav_index().saturating_add_signed(delta).min(max);
            if let Some(route) = state.routes().nth(next)
                && route != state.current_route()
            {
                state.switch_top_level_route(route, effects);
            }
        }
        FocusPane::Content => {
            let len = state.active_list_len();
            if len == 0 {
                return;
            }
            let max = len - 1;
            let cur = state.current_frame().selected;
            let target = cur as isize + delta;
            if let Some(pages) = &state.catalog_pages {
                let edge = if target < 0 {
                    pages
                        .previous
                        .as_ref()
                        .filter(|(_, p)| !p.rows.is_empty())
                        .map(|(seek, p)| {
                            (
                                seek.clone(),
                                p.clone(),
                                p.rows.len().saturating_sub(target.unsigned_abs()),
                            )
                        })
                } else if target > max as isize {
                    pages
                        .next
                        .as_ref()
                        .filter(|(_, p)| !p.rows.is_empty())
                        .map(|(seek, p)| {
                            (
                                seek.clone(),
                                p.clone(),
                                (target as usize - len).min(p.rows.len() - 1),
                            )
                        })
                } else {
                    None
                };
                if let Some((seek, page, selected)) = edge {
                    state.catalog_jump(seek, selected);
                    state.current_frame_mut().view_state = ViewState::Ready;
                    state.catalog_pages = Some(crate::db::browse::Pages {
                        current: page,
                        previous: None,
                        next: None,
                    });
                    state.clamp_scroll();
                    return;
                }
            }
            let next = (cur as isize + delta).clamp(0, max as isize) as usize;
            if next != cur {
                state.current_frame_mut().selected = next;
                if state.route_stack.len() == 1 {
                    let route = state.current_route();
                    state.saved_route_selection[route.index()] = next;
                }
                state.clamp_scroll();
                state.dirty = true;
            }
        }
    }
}

fn jump_selection(state: &mut AppState, to_first: bool, effects: &mut Vec<Effect>) {
    match state.focus {
        FocusPane::Nav => {
            let target = if to_first { 0 } else { Route::ALL.len() - 1 };
            if target != state.nav_selected {
                state.switch_top_level_route(Route::ALL[target], effects);
            }
        }
        FocusPane::Content => {
            if state.catalog_view().is_some() {
                use crate::db::browse::Seek;
                if to_first {
                    state.catalog_jump(Seek::First, 0);
                } else {
                    state.catalog_jump(Seek::Last, usize::MAX);
                }
                return;
            }
            let len = state.active_list_len();
            if len == 0 {
                return;
            }
            let target = if to_first { 0 } else { len - 1 };
            state.current_frame_mut().selected = target;
            if state.route_stack.len() == 1 {
                let route = state.current_route();
                state.saved_route_selection[route.index()] = target;
            }
            state.clamp_scroll();
            state.dirty = true;
        }
    }
}

impl AppState {
    pub(crate) fn stop_playback(&mut self, effects: &mut Vec<Effect>) {
        self.clear_playback();
        effects.push(Effect::Stop);
    }

    pub(crate) fn clear_playback(&mut self) {
        self.playing_id = None;
        for item in &mut self.queue {
            item.state = "Queued";
        }
        self.position_sec = 0;
        self.duration_sec = 0;
        self.current_title = "No track".into();
        self.current_artist.clear();
        self.current_album.clear();
        self.signal.clear();
        self.transport = TransportStatus::Idle;
        self.dirty = true;
    }
}

fn handle_enter(state: &mut AppState, effects: &mut Vec<Effect>) {
    if state.focus == FocusPane::Nav {
        state.focus = FocusPane::Content;
        if state.current_route() == Route::Search {
            state.search_editing = true;
        } else if state.current_route() == Route::Help {
            state.help_editing = true;
        }
        state.dirty = true;
        return;
    }

    if state.catalog_view().is_some() {
        use crate::db::browse::View;
        let selected = state.current_frame().selected;
        if let Some(page) = &state.catalog_pages
            && let Some(id) = page.current.rows.get(selected).and_then(|r| r.track_id())
        {
            state.request_queue(Edit::Start(id));
            return;
        }
        if let Some(row) = state
            .catalog_pages
            .as_ref()
            .and_then(|p| p.current.rows.get(selected))
            .cloned()
            && let Some(view) = row.drill
        {
            state.current_frame_mut().bookmark = Some(row.cursor);
            let route = match view {
                View::Albums(_) => Route::Albums,
                View::Tracks(..) => Route::Tracks,
                View::Folder(..) => Route::Folders,
                _ => return,
            };
            let mut next = RouteFrame::top_level(route);
            next.catalog = Some(view);
            state.push_route(next, effects);
        }
        return;
    }
    let frame = state.current_frame().clone();
    if state.live_browse && frame.route == Route::Playlists {
        if let Some(pl) = state.collections.lists.get(frame.selected) {
            let mut next = RouteFrame::top_level(Route::Tracks);
            next.context = RouteContext::PlaylistEntries {
                id: Some(pl.key.0),
                playlist: pl.name.clone(),
            };
            state.push_route(next, effects);
        }
        return;
    }
    if state.live_browse
        && (frame.route == Route::Favorites
            || matches!(frame.context, RouteContext::PlaylistEntries { .. }))
    {
        if let Some(track) = state.live_track() {
            state.request_queue(Edit::Start(track));
        }
        return;
    }
    if state.live_browse && frame.route == Route::Queue {
        if let Some(item) = state.queue.get(frame.selected) {
            state.request_queue(Edit::Select(Some(item.id)));
        }
        return;
    }
    match (frame.route, &frame.context) {
        (Route::Library, _) => {
            if let Some(root) = state.roots.get(frame.selected).cloned() {
                let mut next = RouteFrame::top_level(Route::Folders);
                if state.live_browse {
                    next.catalog = Some(crate::db::browse::View::Folder(root.id, vec![]));
                }
                next.context = RouteContext::FolderPath {
                    path: root.path.clone(),
                    offline: !root.online,
                };
                if !root.online {
                    next.view_state = ViewState::Offline {
                        reason: format!("Root '{}' is offline (showing cached rows)", root.path),
                    };
                }
                state.push_route(next, effects);
            }
        }
        (Route::Artists, _) => {
            if let Some(artist) = state.artists.get(frame.selected).cloned() {
                let mut next = RouteFrame::top_level(Route::Albums);
                next.context = RouteContext::ArtistAlbums {
                    artist: artist.name,
                };
                state.push_route(next, effects);
            }
        }
        (Route::Albums, _) => {
            let matching_albums: Vec<MockAlbum> = match &frame.context {
                RouteContext::ArtistAlbums { artist } => state
                    .albums
                    .iter()
                    .filter(|a| a.album_artist == *artist || a.album_artist == "Various Artists")
                    .cloned()
                    .collect(),
                _ => state.albums.clone(),
            };
            if let Some(album) = matching_albums.get(frame.selected).cloned() {
                let mut next = RouteFrame::top_level(Route::Tracks);
                next.context = RouteContext::AlbumTracks {
                    album: album.title,
                    artist: album.album_artist,
                };
                state.push_route(next, effects);
            }
        }
        (Route::Genres, _) => {
            if let Some(genre) = state.genres.get(frame.selected).cloned() {
                let mut next = RouteFrame::top_level(Route::Tracks);
                next.context = RouteContext::GenreTracks { genre: genre.name };
                state.push_route(next, effects);
            }
        }
        (Route::Folders, _) => {
            if let Some(entry) = state.folders.get(frame.selected).cloned() {
                if entry.is_dir {
                    let (base, offline) = match &frame.context {
                        RouteContext::FolderPath { path, offline } => (path.clone(), *offline),
                        _ => (r"D:\Music\Live".to_string(), false),
                    };
                    let mut next = RouteFrame::top_level(Route::Folders);
                    next.context = RouteContext::FolderPath {
                        path: format!(r"{base}\{}", entry.name),
                        offline,
                    };
                    if offline {
                        next.view_state = ViewState::Offline {
                            reason: "Offline root (cached folder view)".to_string(),
                        };
                    }
                    state.push_route(next, effects);
                } else {
                    start_mock_playback(state, entry.name, "Folder Track".to_string(), effects);
                }
            }
        }
        (Route::Playlists, _) => {
            if let Some(pl) = state.playlists.get(frame.selected).cloned() {
                let mut next = RouteFrame::top_level(Route::Tracks);
                next.context = RouteContext::PlaylistEntries {
                    playlist: pl.name,
                    id: None,
                };
                state.push_route(next, effects);
            }
        }
        (Route::Tracks, _) => {
            if let Some(track) = state.selected_displayed_track().cloned() {
                start_mock_playback(state, track.title, track.artist, effects);
            }
        }
        (Route::Search, _) => {
            if let Some(track) = state
                .filtered_search_tracks()
                .get(frame.selected)
                .copied()
                .cloned()
            {
                start_mock_playback(state, track.title, track.artist, effects);
            }
        }
        (Route::Favorites, _) => {
            if let Some(fav) = state.favorites.get(frame.selected).cloned() {
                start_mock_playback(state, fav.title, "Favorite".to_string(), effects);
            }
        }
        (Route::Recent, _) => {
            if let Some(rec) = state.recent.get(frame.selected).cloned() {
                if state.live_browse {
                    state.request_queue(Edit::Start(rec.track));
                    return;
                }
                start_mock_playback(state, rec.title, "Recent".to_string(), effects);
            }
        }
        (Route::Devices, _) => {
            if let Some(dev) = state.devices.get(frame.selected).cloned() {
                if state.live_browse {
                    effects.push(Effect::SelectDevice { name: dev.id });
                    return;
                }
                if dev.available {
                    state.active_device = dev.name.clone();
                    state.current_frame_mut().view_state = ViewState::Ready;
                    state.status_notice = Some(format!("Selected {}", dev.name));
                    effects.push(Effect::SelectDevice { name: dev.name });
                } else {
                    state.current_frame_mut().view_state = ViewState::Error {
                        reason: format!("Device unavailable: {}", dev.name),
                        retry_hint: "Press r to retry or Esc to dismiss".to_string(),
                    };
                }
                state.dirty = true;
            }
        }
        (Route::Equalizer, _) => {
            if let Some(band) = state.eq_bands.get(frame.selected) {
                state.modal = Some(ModalState {
                    kind: ModalKind::EditEqBand {
                        band_index: frame.selected,
                    },
                    title: format!("Edit Band {} ({} Hz)", band.index, band.hz),
                    prompt: "Gain in dB (-12..12):".to_string(),
                    input: band.gain_db.to_string(),
                    prior_focus: state.focus,
                    default_cancel: false,
                });
                state.dirty = true;
            }
        }
        (Route::Settings, _) if frame.selected == 0 && state.live_browse => {
            let theme = &mut state.settings[0].value;
            if let Some(next) = state
                .themes
                .keys()
                .skip_while(|k| *k != theme)
                .nth(1)
                .or_else(|| state.themes.keys().next())
            {
                theme.clone_from(next);
            }
            effects.push(Effect::SaveConfig);
            state.dirty = true;
        }
        (Route::Settings, _)
            if state.live_browse
                && state
                    .settings
                    .get(frame.selected)
                    .is_some_and(|s| s.key == "ReplayGain") =>
        {
            use crate::audio::ReplayGain::*;
            state.replay_gain = match state.replay_gain {
                Off => Track,
                Track => Album,
                Album => Off,
            };
            state.settings[frame.selected].value = format!("{:?}", state.replay_gain);
            effects.push(Effect::SaveConfig);
            state.dirty = true;
        }
        (Route::Settings, _) if frame.selected == 1 => {
            state.mouse_enabled = !state.mouse_enabled;
            if let Some(setting) = state.settings.get_mut(1) {
                setting.value = if state.mouse_enabled { "On" } else { "Off" }.to_string();
            }
            effects.push(Effect::SaveConfig);
            state.dirty = true;
        }
        _ => {}
    }
}

fn start_mock_playback(
    state: &mut AppState,
    title: String,
    artist: String,
    effects: &mut Vec<Effect>,
) {
    if state.live_browse {
        state.status_notice = Some("Choose a catalog track to play".into());
        state.dirty = true;
        return;
    }
    state.current_title = title.clone();
    state.current_artist = artist.clone();
    state.transport = TransportStatus::Playing;
    state.position_sec = 0;
    effects.push(Effect::PlayTrack { title, artist });
    state.dirty = true;
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn pause_clamped_seek_resume_switch_and_queue_edit() {
        let mut app = AppState::new_mock("portable".into(), false);
        let mut effects = Vec::new();
        app.switch_top_level_route(Route::Playing, &mut effects);
        effects.clear();
        app.position_sec = 2;
        reduce(
            &mut app,
            Event::Input(Action::TogglePlayPause),
            &mut effects,
        );
        reduce(&mut app, Event::Tick, &mut effects);
        assert_eq!(
            (app.transport, app.position_sec),
            (TransportStatus::Paused, 2)
        );
        reduce(&mut app, Event::Input(Action::SeekBackward), &mut effects);
        assert_eq!(app.position_sec, 0);
        app.position_sec = app.duration_sec - 1;
        reduce(&mut app, Event::Input(Action::SeekForward), &mut effects);
        assert_eq!(app.position_sec, app.duration_sec);
        reduce(
            &mut app,
            Event::Input(Action::TogglePlayPause),
            &mut effects,
        );
        let next = app.queue[1].title.clone();
        reduce(&mut app, Event::Input(Action::NextTrack), &mut effects);
        assert_eq!(app.current_title, next);
        assert_eq!(
            (app.transport, app.position_sec),
            (TransportStatus::Playing, 0)
        );
        reduce(&mut app, Event::Tick, &mut effects);
        assert_eq!(app.position_sec, 1);
        assert_eq!(
            effects,
            [
                Effect::TogglePlayback,
                Effect::SeekDeltaSec(-5),
                Effect::SeekDeltaSec(5),
                Effect::TogglePlayback,
                Effect::NextTrack
            ]
        );
        app.switch_top_level_route(Route::Queue, &mut effects);
        reduce(&mut app, Event::Input(Action::MoveQueueDown), &mut effects);
        assert_eq!(app.queue[1].title, next);
        assert_eq!(app.current_frame().selected, 1);
        reduce(&mut app, Event::Input(Action::DeleteItem), &mut effects);
        assert!(app.queue.iter().all(|item| item.title != next));
        reduce(&mut app, Event::Shutdown, &mut effects);
        assert!(app.should_quit);
    }
}
