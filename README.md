# filentui

A keyboard-driven Filen Drive browser for Linux. Browse your account, see which local files match, and queue uploads and downloads without syncing or deleting unrelated files. Downloads mirror the selected **path** under `~/Filen/`, not the contents of the whole drive.

![Files view with a selected PDF, local match indicators, and storage usage (example data)](docs/files-view.svg)

## Run

Install Rust with rustup and a C compiler/linker, then run from this checkout:

```sh
cargo run --locked
```

To install the executable on your Cargo `PATH`:

```sh
cargo install --locked --path .
filentui
```

The first build fetches the pinned Filen Rust SDK, its dependencies, and the nightly compiler the SDK requires. Sign in **in the terminal** using your Filen email and password; if requested, enter your two-factor code. Passwords and codes are hidden. The app does not read your Filen CLI config, export credentials, or persist a login. You sign in again next time.

Optional tools, only needed for their respective actions:

- `yazi` — select local files and folders for upload.
- `xdg-open` — open a verified local file in your desktop viewer.
- `magick` (ImageMagick) and `pdftoppm` (Poppler) — local image and first-page PDF previews. Inline images are enabled in direct Kitty, Ghostty, and Rex terminals. Elsewhere the details pane still works. Preview inputs are limited to 64 MiB and rendering is time-limited.

## Controls

| Key | Files view |
| --- | --- |
| `↑` / `↓` or `k` / `j` | Move; `PgUp` / `PgDn` page, `g` / `G` jump to the ends |
| `Enter` / `→` | Enter a folder or inspect a file |
| `←` / `Backspace` | Return to the parent, restoring the selected row |
| `v`, then `v` / `Space` | Enter select mode, then mark or unmark rows. Move with the normal navigation keys; `Esc` clears all marks. |
| `d` | Queue the highlighted file/folder, or all visible marked entries in display order. Nothing is queued twice. |
| `s` | Toggle name order / most recent first. Recency uses modification time if available, otherwise creation time, then Filen’s timestamp. |
| `f` / `F` | Toggle a Filen favourite (red `♥` after confirmation) / show only favourites in this folder. |
| `u` | Open Yazi. Mark files/folders with `Space`, confirm the selection in Yazi, then review the remote destination in the TUI before pressing `y` |
| `i` | Toggle **More details** (also clickable); `Esc` closes it |
| `o` / `p` | Open externally / preview. If the local copy isn't verified, explicitly confirm a download first |
| `r` / `V` | Refresh the listing and storage usage / verify the highlighted entry, including a folder’s descendants |
| `1` / `2` | Files / Downloads. `Tab` switches between them. |
| `3` / `4` | Shared with me / Shared with others. You can also click any tab label. |
| `h` / `?`, `q` | Help / quit |

In **Files**, the sidebar shows account capacity, including space used by versions and unfinished uploads, below the selected item. Short terminals show a smaller gauge; narrow terminals show a storage summary in More details (`i`). Usage comes from Filen at launch and on `r`, not from scanning your files. `[*]` means marked for an action, `♥` means favourite, and `✓` means verified locally. Filtering never queues a hidden row.

The **Shared** tabs list direct shares with Filen users, not public links. Enter folders, inspect files with `i`, or press `r` to refresh. They’re browse-only: no transfers, creating shares, or revoking access from those tabs.

**Downloads** tracks both downloads (`↓`) and uploads (`↑`). In this tab, `Space` expands a job, `Enter` resolves a conflict or expands, and `x` cancels a job or removes a finished row. A conflict releases the transfer slot so other ready jobs can proceed. `Enter` defaults to **Keep local** for downloads or **Skip** for uploads. Use uppercase `R` to explicitly replace, or `n` to enter another upload name. The queue is session-only. Quitting with unfinished work requires confirmation.

## What the checkmark means

`✓ Matches` means the local file matched the **last checked remote revision**. When Filen supplies a whole-file BLAKE3 hash, the app compares it with the actual local contents, not just size or timestamps. For a revision without a comparable hash, a completed download establishes a reference. Only that revision’s digest is cached under `$XDG_STATE_HOME/filen-tui/` (normally `~/.local/state/filen-tui/`); no credentials or file paths go there. If private storage is unavailable, this evidence lasts only for the session. A copy with no comparison evidence is **Unverified**, not different. Revisiting a directory or pressing `r` rechecks its direct entries in the background. Use `V` for an explicit folder check; opening a large drive doesn't scan the whole tree.

A folder earns `✓` when every remote descendant, including empty subfolders, is present and verified locally. Extra local files are fine. Folder transfers merge, never mirror-delete. Cancelling keeps completed files. Incomplete downloads are staged separately; a size or hash failure never replaces the previous file. Transfers refuse symlinks and special files rather than following them outside the selected tree.

Remote replacements are checked against the exact revision and coordinated using Filen's drive lock. Filen does not offer an atomic conditional upload against clients that ignore that lock. Two-way sync and restoring the queue after restart are not implemented.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests use temporary directories, synthetic images/PDFs, and an in-memory Filen substitute for transfer scenarios. They don't sign into an account. See `docs/design.md` for the agreed workflows.
