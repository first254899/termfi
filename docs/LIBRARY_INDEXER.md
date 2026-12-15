# Discovery and identity

## TF-03.1 discovery

Add an absolute local drive directory with `a`. The coordinator scans that root immediately. Startup and `r` scan all attached roots serially. `c` cancels the active operation, including remaining roots. A blocked filesystem call can delay worker shutdown. The terminal is restored before joining the worker.

Schema v1 stores the original root path as UTF-16LE. The root binding in `roots.volume` contains the eight little-endian volume serial bytes followed by the directory's 16 FileIdInfo bytes. A missing or mismatched binding keeps the root offline. Roots require FileIdInfo support. Locations store volume and file ID separately. Lossy text is confined to display labels and provisional filename titles. No media contents are opened for writing.

The coordinator walks without following links. A reparse point hiding a cataloged path suppresses the sweep. Batches flush at 32 files, after 50 ms at the next iteration, or at enumeration end. Same-path stat comparison happens inside the writer transaction. A clean pass marks only earlier present locations missing. Cancelled and partial passes retain committed observations. Startup marks interrupted passes partial before retrying. Tags, search documents, move reconciliation, watcher scheduling and full rebuild remain later tasks.

## TF-03.2 metadata

Startup and manual scans enrich TF-03.1 rows without a search document even when their stat tuple matches. The scanner reads files with read-only access, skips unchanged indexed files, verifies identity and stat after parsing and hands the writer at most 32 observations. A failed tag read preserves prior fields and search results. A new failure gets a stem and a playback issue. File-open failures retry on rescan. Enumeration errors still suppress the sweep.

Lofty parses text without pictures. A separate 64 KiB text budget per file includes a 32-byte charge per tag item. The Symphonia stream probe can read 4 MiB across seeks after the leading ID3 tag. See [probe limits](DECISIONS.md#tf-032-probe-limits). Reported Vorbis nominal rates and file averages in bits per second have distinct labels. File averages include container and tag bytes and depend on the duration estimate. Lossy bit depth stays NULL. A decoder registration is only a capability check.

The same writer transaction updates track properties, ordered artist links, genres, album grouping and search documents. Both FTS indexes follow the existing document triggers. Shared release UUIDs use the existing album title and album artist when file tags conflict. Unknown album artists use the root ID and lossless parent path to distinguish releases. Same-size edits with unchanged modification time still need a future full rebuild.

## TF-03.3 embedded artwork

The scan worker runs a separate Lofty pass without stream properties. Each Lofty pass has an 8 MiB read budget across seeks. The ID3 preflight and Lofty allocation ceiling allow 6 MiB for tag framing and base64 around an encoded image of at most 4 MiB. These limits bound input and individual allocations, not total process memory. [Compressed ID3 frames](DECISIONS.md#tf-033-compressed-pictures) are disabled. Malformed or excessive tags can still leave only a filename and issue.

Choose a valid front cover, then the first supported image. Check JPEG framing through the scan header and final end marker, or PNG chunk bounds, CRCs and end marker. Pixel data is never decompressed, so these checks cannot detect every damaged image. No adjacent files or network services are consulted.

Windows CNG hashes the original encoded bytes. The worker verifies existing files or flushes a sibling temp and atomically replaces the destination under `art/<lowercase SHA-256>`. Only the key enters the writer batch. The catalog uses the existing nullable `tracks.art_key`. A failed publication leaves a new track without a key. A failed tag read preserves prior metadata.

After reconciliation the worker inventories regular cache files in a private temporary SQLite database. It removes abandoned TermFi temp files and unreferenced keys, then evicts oldest Windows last-access timestamps first down to 128 MiB. Windows can defer access updates. Keys survive eviction. Cleanup is best effort and the directory can exceed the target during a scan.

An unchanged track with a valid key needs no source read. Missing or damaged files regenerate when the scanner next encounters their source. A NULL key also triggers a picture-only probe because schema v1 cannot distinguish legacy rows, publication failures and tracks without covers. This adds rescan I/O for coverless tracks and can regenerate evicted images in collections larger than the cache. Recovery leaves text, search documents and user collections intact.

## Phase 3 contract

```rust
enum ScanMode { Incremental, Rebuild }
enum ScanCmd { Start(RootId, ScanMode), Cancel(RootId), Reconcile(RootId) }
enum Observation { Seen(LocationId), Parsed(FileSnapshot, TrackMetadata),
                   Unreadable(FileSnapshot, FileIssue) }
struct ScanBatch { root: RootId, generation: u64, items: Vec<Observation> }
```

A FileSnapshot includes the original relative OsString, parent, identity evidence and stat tuple. TrackMetadata carries optional properties, ordered credits, optional cache key and playback issue. The writer resolves artist and album IDs. Configure Lofty's per-item allocation cap before parsing on each parser thread. Start at 4 MiB per item. Retry without cover parsing on an oversized-picture error. Bound queued metadata separately because the per-item limit applies to individual allocations.

The coordinator serializes scans per installation and assigns one increasing generation per root. A drive letter is a mount point. Store the root's volume identity and original directory; a different volume at the same letter is offline until the user explicitly binds a new root. Reject overlapping roots using resolved directory identity and ancestor checks. Skip directory reparse points, junctions and symlinks by default, including reparse roots unless explicitly resolved at add time.

```text
scan(root, mode)
  verify root identity and readability; commit running generation
  walk regular files lazily; filter extensions case-insensitively
  for each bounded chunk:
    check cancellation; stat and read known rows from short snapshot
    if same identity, size, mtime and incremental: send seen marker
    else: probe tags/properties; verify unchanged stat after read
    send observations for transaction; accept committed counters only
  await all batch acknowledgments; revalidate root and generation
  clean enumeration -> atomically mark unseen present rows missing and complete
  failure / cancel / disconnect -> mark partial / cancelled, skip sweep
```

Manual rescan uses fast comparison. Full rebuild bypasses it. A tag failure marks the location seen, retains prior good fields, records a per-file issue and continues. For an unreadable subtree suppress the entire root sweep. On restart mark running scans partial and schedule reconciliation. Before reporting complete, drain dirty watcher hints or schedule a successor. Late batches carry root/generation and are rejected after cancellation. A watcher never directly deletes rows. Debounce hints 500 ms, stat after settling, coalesce paired renames where possible; on overflow/errors or watch reinstallation schedule a root pass. Recheck available roots at startup, manual refresh and every 15 minutes. Expose discovered/unchanged/updated/error counts plus current root and elapsed time; total stays unknown while walking.

## TF-03.5 monitor and rebuild

The interactive worker watches verified directories recursively. A shared atomic flag coalesces changes across all roots because move reconciliation uses all destinations. After 500 ms of quiet or two seconds of continuous hints, the coordinator requests an incremental pass. Rescan signals and errors invalidate the watcher. The coordinator reinstalls watches before enumeration and checks roots every 15 minutes. Catalog-containing roots and the artwork cache use periodic fallback. Noninteractive launches run one pass and exit.

In Library, confirm `R` with `rebuild` to bypass unchanged-file checks and reconstruct both FTS indexes after a clean pass. Confirm `D` with `detach` to remove the selected stable root ID from monitoring. Adding the same path reattaches only if the directory and volume identity match. Schema v1 has no scan mode column, so startup conservatively rereads all available media after an interrupted running pass.

## TF-03.4 identity reconciliation

The coordinator stages unmatched paths from all roots in the scan request before publishing any of them. A new root request scans that root alone. SHA-256 uses Windows CNG with a 256 KiB buffer and a cancellation check before each read. Each root pass can backfill up to 64 missing fingerprints on unchanged files.

The scanner checks the old path by enumerating each parent using exact UTF-16 spelling. Failure to open a parent is inconclusive. It checks staged destination snapshots again in batches of 128. The writer reads staged metadata in groups of 32. Replacement retirement, rebinds, new tracks and the missing sweep share one savepoint per root. A cancelled or partial root discards staged changes while keeping acknowledged same-path updates. A staged file ID takes precedence over a copy of the original bytes even when the moved file has since been edited.

After a scan, run `termfi [--portable] --relink` to review up to 100 matching missing/present pairs on online roots. The command shows IDs, titles and paths. Type `relink <missing ID> <present ID>` with the displayed numbers to transfer references to the historical ID. Any other answer cancels. TermFi rechecks the paths and destination identity before committing. Each distinct play token survives even if timestamps coincide. No media files are changed.

## Matching rule applied by the writer

Keep old identity and new path observations available until matching finishes. Verify old-path absence by successful parent enumeration on the expected volume. Treat access-denied and unknown volume state as inconclusive. Plain deletion events only schedule observation. A permission error, cancellation or interrupted staging transaction can lose the latest scan progress while preserving the last committed catalog.

1. Same path and compatible volume/file identifier keeps the track. In-place edits preserve identity. For filesystems without reliable IDs retain the path match and acknowledge an undetectable replacement. Changed reliable ID at the same path retires the old binding before inserting its successor.
2. Use Windows FileIdInfo (volume serial plus 128-bit file ID) and creation time where available. A unique match with old path confirmed gone and compatible birth/content evidence rebinds the existing location. File IDs can be reused. If old path still exists (copy or hard link), keep separate rows. Before marking a case-only rename as a hard link compare directory enumeration spelling/actual entry; do not rely on opening the old spelling on case-insensitive volumes.
3. For unmatched new paths, compute SHA-256 over full file bytes in cancellable chunks using Windows CNG. Cache digests tied to size/mtime; a maintenance pass gradually fingerprints existing files at low priority. Identical size and digest groups indicate byte duplicates. Defer a possible move decision until old and new observations are reconciled; only rebind on one new and one confirmed missing match, both on verified accessible roots. Delay creating IDs for ambiguous in-flight candidates until enumeration completes, spooling observations in a connection-local temporary table or disk-backed staging DB for large moves. Existing offline rows are ineligible. An old file without a cached digest or a retagged cross-volume move can require manual relink.
4. Multiple candidates produce separate new IDs and a relink prompt that lists paths and properties. A confirmed relink transfers the new location to the selected historical track transactionally; migrate any references already created on the provisional ID, merging favorites and recomputing stats from deduplicated history. Leave playlist/queue entry IDs intact. Never merge merely on title, duration or artist.

Extract tags with Lofty; prefer primary tag then supported fallback; keep multiple values in order, trim whitespace, deduplicate normalized credits. Read album artist separately. A title falls back to the file stem. Obtain missing stream properties from Symphonia probe on a worker. Sniff actual container and codec. A missing decoder leaves the catalog entry browseable. A tag edit of identical size and mtime needs a full pass.

Select front cover then first supported JPEG/PNG, accept up to 4 MiB, validate signature and size before caching. Preflight large declared tag/picture sizes, disable artwork parsing or skip suspect tags if the parser cannot enforce limits. Store encoded bytes at art/<sha256> with temporary write and atomic rename before committing art_key. No bitmap decode for the MVP TUI. Clean orphan files on idle, evict by last access above 128 MiB, regenerate lazily. Cache failure never fails a track import. 

**Gate.** Exercise cancel, mid-batch crash, permission denial, reparse cycle, USB letter reuse, same-volume move, cross-root move, true copies, missing cached fingerprint and hard links. Assert playlist/history IDs across successful rebinds and no missing sweep after a partial pass. [File identifier](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_info)
