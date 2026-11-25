# Filen TUI · v1 design

Browse Filen from the terminal, see what you already have under `~/Filen/`, and transfer files or whole folders in either direction. This is an on-demand file browser, not a sync service. Direct shares can be browsed in read-only tabs; managing access and public links is out of scope.

## Browse, inspect, open

- `v` enters select mode; `v` or Space marks rows, and `d` queues the marked files and folders. `V` verifies the highlighted entry. `s` switches to most recent, `f` toggles a Filen favourite, and `F` filters this folder to favourites.
- The right sidebar shows real account storage below Selected; it collapses to a summary on smaller screens. The `3` and `4` tabs browse incoming and outgoing direct shares without changing permissions.
- Give Files the upper-left pane and Downloads the pane directly below it, the same height as Storage on the right. `Tab` changes which pane receives keys without changing the folder or marks. On narrow terminals, Downloads stays beneath the full-width list; More details temporarily replaces the list.
- `i` or the **More details** button opens details. For a verified local image, show a preview; for a PDF, render page one. Use Kitty graphics when supported and text details otherwise. For remote-only content, show its size and offer **Download & preview**. Highlighting a file never starts a content download.
- `o` opens a verified local copy in the usual app, or offers **Download & open**. Neither action silently replaces a local edit.
- RustNet is the interaction reference: keystrokes change selection immediately. Remote listings, folder scans, file checks, preview rendering, and transfers must not block navigation.

## Transfer in either direction

- `d` downloads to the corresponding path under `~/Filen/`. `u` opens Yazi; choose local files or folders, return to the same Filen location, and confirm the destination before uploading.
- Use one session-only queue, in the order items were added, with one active file transfer. Don't enqueue duplicates. Keep progress visible while browsing. Let the user cancel or remove work; warn before quitting with unfinished items.
- A folder gets one expandable queue row. Show **Scanning…** during discovery, then completed and total file counts. Preserve empty subfolders. Cancelling removes incomplete download data, not successfully transferred files.
- Merge folders without mirroring deletions. Skip known-identical files. For download conflicts, default to **Keep local**; replace only by request and only after the new download succeeds. For upload conflicts, default to **Skip**, with **Upload under another name** and **Replace** as explicit choices. Other ready items can proceed while a conflict awaits an answer.

## What the checkmark promises

`✓` means **matched at last check**, not merely “a file with this name exists.” Compare local contents with Filen’s hash when available. When no comparable hash exists, a completed download tied to that remote revision can establish a reference for later checks. Without either kind of evidence, show **Unverified**.

Keep a file’s mark while browsing. Recheck the folder’s direct entries in the background on revisit or `r`, and update the affected entry after a download. A folder earns `✓` only after every remote descendant is verified locally, including empty directories. Extra local files are fine. Do recursive verification on download or explicit request, not at startup.

## First implementation milestone

Proposed: Rust + Ratatui with Filen’s Rust SDK. Start with sign-in, a real folder listing, and one end-to-end download that earns an honest `✓`. Use this slice to check input responsiveness and safe local replacement before adding recursive transfers, Yazi uploads, and previews. Never request an unencrypted credential export or store a password in a config file.
