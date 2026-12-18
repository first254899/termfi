# Windows Terminal interaction

Render a Ratatui frame from immutable AppState. Wide layout (>=100 columns) uses a 20-column navigation rail, flexible content and two status rows. At 60–99 columns use a 12-column rail and hide optional table columns first. Below 60 use one-line navigation selector/drawer above content; preserve the status line. Below 32x8 show the current title, transport and resize hint with help/quit still available. Layout uses saturating dimensions including zero. Keep screen-reader-friendly text labels for state and focus, semantically named theme colors for text, selected, subdued, error, accent and background; selection includes a marker independent of color.

Tab/Shift+Tab changes pane. j/k or arrows move; g/G and Home/End jump by indexed first/last queries; PageUp/Down moves a viewport. Enter opens/plays, h or Backspace returns, l opens. Space toggles playback, n/N next/previous outside text fields, +/- volume, / search, ? help, q quit, a opens context actions unless overridden on Library. Bindings shown below are pane-local. Text inputs capture printable keys including space, Q and pasted Unicode. Escape cancels a modal before handling global keys. Ignore release and limit repeat to navigation. Mouse is opt-in; click selects, double-click opens, wheel scrolls focused list. Always expose the keyboard equivalent.

Render initial skeleton, then distinct Loading, Empty (with next action), Offline (cached rows), and Error (reason + retry). Modals trap focus, Enter confirms, Esc cancels and restores prior focus. In destructive dialogs default to Cancel. Render user text as plain spans, strip terminal controls, truncate at grapheme boundaries using terminal cell width, allow Thai combining marks, test on the actual Terminal/font. Anchor selection by IDs. Render only the viewport from bounded pages. Dirty frames coalesce at 30 Hz; position updates at 4 Hz, analyzer up to 20 Hz, idle waits for input/completions. No periodic full DB refresh.

## Screen wireframes

The left cell identifies the active sidebar item. The full rail scrolls separately. The bottom row spans both panes. The examples use a playing session; replace the footer with Idle, Paused, Device lost or failure as applicable.

### Music library

```text
+------------+------------------------------------------+
|>Library    |Roots               Tracks    State       |
|            |> D:\Music            8243    Online      |
|            |  E:\Archive         91024    Offline     |
|            |[a] Add root     [r] Scan    [c] Cancel   |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Enter opens a root. Add prompts for a directory. Full rebuild and detach use named confirmation dialogs. Show scan progress on this screen.

### All tracks

```text
+------------+------------------------------------------+
|>Tracks     |Title               Artist        Time    |
|            |> One Summer         Mali          3:42   |
|            |  Night Bus          Lum           4:08   |
|            |Title ascending             [s] Sort      |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Enter plays the selected track. Sort cycles title and album sequence. Preserve the selected ID when tags change.

### Artists

```text
+------------+------------------------------------------+
|>Artists    |Artists             Albums       Tracks   |
|            |> Mali                    3           28  |
|            |  Lum                     1           10  |
|            |Enter: albums       Back: artists         |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Drill from artist to related albums (including featured track credits) to the matching tracks. Provide an All tracks row.

### Albums

```text
+------------+------------------------------------------+
|>Albums     |Album               Album artist          |
|            |> Evening Songs       Mali                |
|            |  First Light         Various Artists     |
|            |Enter: discs and tracks                   |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Show disc groups and track numbers, retain compilation album artists, and provide enqueue-album in disc order.

### Genres

```text
+------------+------------------------------------------+
|>Genres     |Genre                      Tracks         |
|            |> Jazz                         128        |
|            |  Rock                         390        |
|            |Enter: tracks in genre                    |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Open a filtered track list; a multi-genre track occurs once per matching list.

### Folder browser

```text
+------------+------------------------------------------+
|>Folders    |D:\Music\Live                             |
|            |> [Dir] Bangkok                           |
|            |  01 Opening.flac                         |
|            |Back: parent                              |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Query cached folders even offline; Enter descends or plays. Use a root chooser above the top directory.

### Search

```text
+------------+------------------------------------------+
|>Search     |Find: night b_       Mode: Fuzzy          |
|            |> Night Bus          Lum                  |
|            |  Night Blue         Mali                 |
|            |Tab: results       F2: mode               |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Typing edits a grapheme-aware field. Enter selects results then plays. Escape leaves edit mode first. Show partial search status.

### Now playing

```text
+------------+------------------------------------------+
|>Playing    |One Summer / Mali / Evening Songs         |
|            |FLAC  44.1 kHz  24 bit  stereo            |
|            |Shared -> 48 kHz float   Speakers         |
|            |0:42 [======.................] 3:42       |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Show actual source and negotiated output, processing flags, queue position and missing metadata. Left/right seek five seconds in this panel.

### Playback queue

```text
+------------+------------------------------------------+
|>Queue      |#    Title           State                |
|            |01   One Summer      Playing              |
|            |>02  Night Bus       Next                 |
|            |Shift+K/J: move    Del: remove            |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Moves and deletes address entry IDs. Show pending commit and recover from revision conflicts.

Press `s` in Queue to cycle through off, random and smart shuffle. The header
shows the saved mode. Press `r` to change repeat. Smart shuffle ranks the next
32 eligible entries and favors tracks, artists and albums you have not heard
recently. It uses play counts to break ties before falling back to shuffle order.
New entries join the next cycle. Previous and Next retrace shuffle history.

### Playlists

```text
+------------+------------------------------------------+
|>Playlists  |Collections         Entries               |
|            |> Morning                  14             |
|            |  Albums for travel        85             |
|            |[n] New   [e] Rename   Del: delete        |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Use `n` to create a playlist, `e` to rename it and `E` to append it to the queue.
On a track press `a`, enter an existing playlist name and press Enter. Press `f` to toggle a favorite.
Enter on a playlist opens its entries. Use `J` and `K` to move the selected copy down or up and Delete to remove it.
Delete on a playlist requires typing `delete` to confirm. Esc cancels.

### Favorites

```text
+------------+------------------------------------------+
|>Favorites  |Saved tracks         Added                |
|            |> Night Bus           Dec 02              |
|            |  One Summer          Dec 01              |
|            |[f] Remove favorite                       |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Toggle from any track context. On removal select the next surviving row.

### Recently played

```text
+------------+------------------------------------------+
|>Recent     |Started   Title            Heard          |
|            |> 10:32    One Summer       3:42          |
|            |  10:28    Night Bus        3:10          |
|            |Enter: play again                         |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Display local time from UTC history. Show reason and availability in details.

### Equalizer

```text
+------------+------------------------------------------+
|>EQ         |Preset: Flat      Preamp: 0 dB            |
|            |> 1     31 Hz    Q 1.0     0 dB           |
|            |  2     62 Hz    Q 1.0     0 dB           |
|            |Enter: edit band     [p] Presets          |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Scroll all ten bands. Modal validates frequency/Q/gain. Offer leave-strict confirmation before enabling processing.

### Spectrum analyzer

```text
+------------+------------------------------------------+
|>Spectrum   |dBFS  20 Hz                 20 kHz        |
|            |-12       ##                              |
|            |-48   ########    ####     ##             |
|            |L -12.1 dB     R -12.4 dB    Clip: no     |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Scale bars to available cells; label silence, analysis disabled or unavailable separately.

### Audio device selection

```text
+------------+------------------------------------------+
|>Devices    |Mode: Shared       Select endpoint        |
|            |> * System default (Speakers)             |
|            |    USB DAC (connected)                   |
|            |    Studio DAC (unavailable)              |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Show the selected policy and active route. Test/open on confirmation. Exclusive failure offers retry, device selection or explicit shared fallback.

### Settings

```text
+------------+------------------------------------------+
|>Settings   |Theme                 Terminal            |
|            |Mouse                 Off                 |
|            |> ReplayGain            Track             |
|            |Data folder           LocalAppData        |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Render finite choices and typed numeric fields. Save after validation with visible persistence errors; show active portable path.

### Keyboard shortcut help

```text
+------------+------------------------------------------+
|>Help       |Find binding: _                           |
|            |j / Down      Next row                    |
|            |Enter         Open or play                |
|            |Esc           Back / close                |
+------------+------------------------------------------+
| Play   One Summer   0:42 / 3:42   Shared   Vol 80%    |
+-------------------------------------------------------+
```

Build from the live action map, include global and focused bindings, scroll and filter. Escape returns focus to the invoking control.

**Gate.** Snapshot every route at 120x32, 80x24 and 40x12. Test keyboard-only round trips, modal focus, resize while scrolling, empty lists, offline state, Thai clipping and saturated worker inboxes. Verify Terminal restoration after panic.
