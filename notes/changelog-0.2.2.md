## [0.2.2] — YYYY-MM-DD

### Changed

- **files:** disk usage (`w`) is faster on local folders: they are read several
  at a time, and a large one by all the threads that are free. The folders
  inside are often known at once when entering them.
- **files:** when hidden files are not shown, disk usage has a `[hidden]` line
  with what they take. `Enter` shows them.
- **files:** copying many small files on this computer is faster, and so is
  sending a folder: ethyr no longer waits for the disk after each file, except
  when moving.

### Fixed

- **files:** disk usage shows the space taken on the disk, like `du`, instead of
  the length of the files. A file with several hard links counts once. A `≥`
  marks a total where some folders are not counted.
- **files:** sizes stay right when changing folder or pane, and after a copy, a
  move, a deletion or an edit. The selected line no longer changes while sizes
  come in.
- **files:** on a server, sizes come in one by one, and a folder that takes too
  long no longer hides the others.
- **files:** quitting no longer waits for the end of a count.
- **files:** copying a sparse file of 1 MB or more on this computer, such as a
  disk image, keeps its holes (Linux and macOS). The copy used to take its full
  length on the disk.
- **files:** a local copy or move stops before writing anything if a part of the
  source cannot be read, and copies names that are not valid text as they are.
- **files:** a local copy that fails halfway no longer leaves private folders
  open to others.
- **shell:** in Windows PowerShell 5.1, `ety` follows `Alt+Enter` to a directory
  with accents in its name. In PowerShell, `ety run HOST -- COMMAND` can go on
  over several lines.
- **files:** on Windows, going to a directory no longer puts `\\?\` before its
  path.
- **install:** say how to allow the PowerShell profile on Windows.

### Dependencies

- Deferred: `anyhow` 1.0.106 and `serde_json` 1.0.158, small fix releases kept
  apart from this change.
