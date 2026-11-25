# filentui

A keyboard-driven Filen Drive browser for Linux. Browse your account, see which local files match, and queue uploads and downloads without syncing or deleting unrelated files. Downloads mirror the selected **path** under `~/Filen/`, not the contents of the whole drive.

![Files above Downloads, with selected file details above Storage (example data)](docs/files-view.svg)

## Install and run

From the checkout, run **as your own user**, not with `sudo`:

```sh
./install.sh
```

The installer builds the release binary with the project’s pinned nightly Rust compiler and `Cargo.lock`, installs it at `~/.local/bin/filentui`, and adds that directory to `PATH` for supported shells, including Bash, Zsh and Fish. Open a new terminal and run `filentui`, or start it immediately with `~/.local/bin/filentui`. Run the installer again after updating the checkout.

The first build needs internet access for Rust and the pinned SDK. The installer asks before bootstrapping rustup or installing missing system build tools through pacman, apt-get, or dnf. `./install.sh --help` lists the non-interactive options; use `--no-modify-path` to leave shell startup files untouched. Already have rustup and a C compiler? `cargo run --locked` still runs directly from the checkout.

## Sign in

Sign in **in the terminal** with your Filen email, password, and two-factor code if requested. Passwords and codes are hidden. This is separate from the Filen CLI’s saved login.

**Remember me is off by default.** After sign-in, press **Enter** for this run only or choose **1**, **2**, **3**, or **4** weeks. The app stores the Filen session (including the keys needed to read your drive) in your Linux desktop keyring, never your password or two-factor code. Use it only on a trusted machine. You can sign in normally without a keyring; there is no plaintext fallback.

The deadline is fixed when you choose it. Opening the app does not extend it: the first launch at or after expiry requires sign-in again. To forget the session on this machine sooner, run `filentui --forget-login`. This does not revoke sessions on Filen or affect the separate Filen CLI.

The Files and Shared lists show folder and file-type icons. Select a **Nerd Font Mono** in your terminal for those glyphs. Filenames and the trailing `/` on folders remain readable without it.

Optional tools, only needed for their respective actions:

- `/usr/bin/secret-tool` (libsecret) and an unlocked desktop Secret Service such as GNOME Keyring — save and restore a remembered login.
- `yazi` — select local files and folders for upload, or reveal an existing download or local note with `O`.
- `wl-copy` (Wayland, from `wl-clipboard`) or `xclip` / `xsel` (X11) — copy note text to the desktop clipboard. Duplicating in Filen does not need a clipboard helper.
- `xdg-open` — open a verified local file in your desktop viewer.
- `magick` (ImageMagick) and `pdftoppm` (Poppler) — local image and first-page PDF previews. Inline images are enabled in direct Kitty, Ghostty, and Rex terminals. Elsewhere the details pane still works. Preview inputs are limited to 64 MiB and rendering is time-limited.

## Controls

| Key | Files view |
| --- | --- |
| `↑` / `↓` or `k` / `j` | Move; `PgUp` / `PgDn` page, `g` / `G` jump to the ends |
| `Ctrl+U` / `Ctrl+D` | Jump half a screen up / down in any list or the note reader; keeps marked rows unchanged |
| `/` | Filter names in the current Files or Shared folder, ignoring case. Type or paste part of a name, use `↑`/`↓` to choose, then `Enter` to browse/inspect. `Esc` cancels without moving the original cursor or clearing marks. Filtering is local; it doesn’t fetch or download anything. |
| `Enter` / `→` | Enter a folder or inspect a file |
| `←` / `Backspace` | Return to the parent, restoring the selected row |
| `v`, then `v` / `Space` | Enter select mode, then mark or unmark rows. Move with the normal navigation keys; `Esc` clears all marks. |
| `d` | Queue the highlighted file/folder, or all visible marked entries in display order. Nothing is queued twice. |
| `s` | Toggle name order / most recent first. Recency uses modification time if available, otherwise creation time, then Filen’s timestamp. |
| `f` / `F` | Toggle a Filen favourite (red `♥` after confirmation) / show only favourites in this folder. |
| `u` | Open Yazi. Mark files/folders with `Space`, confirm the selection in Yazi, then review the remote destination in the TUI before pressing `y` |
| `i` | Toggle **More details** (also clickable); `Esc` closes it |
| `o` / `p` | Open externally / preview. If the local copy isn't verified, explicitly confirm a download first |
| `O` (Shift+O) | Reveal the highlighted local copy in Yazi: select the file or enter the folder. Also works on a download or its expanded child in **Downloads**. If Yazi isn’t installed, open the containing folder in the desktop file manager. |
| `r` / `V` | Refresh the listing and storage usage / verify the highlighted entry, including a folder’s descendants |
| `1` / `2` | Files / Notes |
| `Tab` / `Shift+Tab` | In Files, move focus between the file list and the Downloads pane. `Esc` in Downloads returns to the list. |
| `3` / `4` | Shared with me / Shared with others. You can also click any tab label. |
| `h` / `?`, `q` | Help / quit |

In **Files**, the sidebar shows account capacity, including space used by versions and unfinished uploads, below the selected item. Short terminals show a smaller gauge; narrow terminals show a storage summary in More details (`i`). Usage comes from Filen at launch and on `r`, not from scanning your files. `[*]` means marked for an action, `♥` means favourite, and `✓` means verified locally. Filtering never queues a hidden row.

`O` uses the path that exists under `~/Filen/`, even if you edited the file. It never downloads, verifies, or replaces anything. Quit Yazi with `q` to return where you were; transfers continue while it’s open. Lowercase `o` still opens the verified file itself.

The **Shared** tabs list direct shares with Filen users, not public links. Enter folders, inspect files with `i`, or press `r` to refresh. They’re browse-only: no transfers, creating shares, or revoking access from those tabs.

**Downloads** sits below the file list, aligned with **Storage** on wide screens. It tracks both downloads (`↓`) and uploads (`↑`). Press `Tab` or click the pane to use its controls: `Space` expands a job, `Enter` resolves a conflict or expands, and `x` cancels a job or removes a finished row. A conflict releases the transfer slot so other ready jobs can proceed. `Enter` defaults to **Keep local** for downloads or **Skip** for uploads. Use uppercase `R` to explicitly replace, or `n` to enter another upload name. The queue is session-only. Quitting with unfinished work requires confirmation.

## Filen Notes (`2`)

The Notes tab lists your active Filen notes, most recently edited first. It doesn't create a local copy unless you ask.

| Key | In Notes |
| --- | --- |
| `n` | Enter a title, then press `Enter` to create an empty note on Filen and start writing. `Esc` cancels before creation. |
| `Enter` / `e` | Read / edit the selected note. In the reader, `Esc` returns to the list. |
| `Ctrl+S` | Save the draft to Filen and return to the reader. From Normal mode, `Esc` leaves the editor and asks before discarding changes. |
| `c` / `D` | Copy the full text to your clipboard / create an independent copy on Filen with the same title and a new ID. `Ctrl+Y` copies an unsaved draft in the editor. |
| `d` / `O` | Add a local plaintext copy / reveal that copy in your file manager. |
| `r` | Refresh the list and recheck local copies, or reload the open note. |

The note editor uses [EdTUI](https://github.com/preiter93/edtui) in memory. Existing notes open in **Normal** mode: `hjkl` moves, `w` advances a word, `i` inserts, and `v` starts a selection. New notes start in **Insert** mode so you can type immediately. `Esc` returns to Normal; `Ctrl+S` saves. Vim-style `yy` / `p` copy and paste inside the editor, not to the desktop clipboard. No external Vim installation is needed.

**A note earns `✓ Matches` only when its local bytes match the Filen body at the last check.** Local copies live at `~/Filen Notes/<note-id>.txt`, outside the drive mirror. The ID keeps notes with identical titles separate. `Local differs` means the downloaded file and the Filen note have different bytes. It does **not** mean the cloud save failed or prevent `Ctrl+S` from updating Filen. To refresh a local copy, reveal it with `O`, move it aside, then press `d` in Notes. Cloud edits never silently update the local file, and local edits are never automatically uploaded. Listing notes checks only those with a local copy; highlighting a remote-only note does not fetch its body.

You can edit personal text, Markdown, and code notes. Rich text and checklists show their stored source; these and collaborative notes are read-only here. Saving checks that the original body hasn't changed on Filen. If a save fails, the draft stays in the editor: use `Ctrl+Y` to keep it before reloading. Filen’s write lock coordinates clients that use it; it is not an atomic conditional save against other clients. Copying to the desktop clipboard or saving a local file explicitly takes plaintext outside Filen’s encryption.

## What the checkmark means

`✓ Matches` means the local file matched the **last checked remote revision**. When Filen supplies a whole-file BLAKE3 hash, the app compares it with the actual local contents, not just size or timestamps. For a revision without a comparable hash, a completed download establishes a reference. Only a revision-bound digest is cached as verification evidence under `$XDG_STATE_HOME/filen-tui/` (normally `~/.local/state/filen-tui/`); no credentials or file paths go there. If private storage is unavailable, this evidence lasts only for the session. A copy with no comparison evidence is **Unverified**, not different. Revisiting a directory or pressing `r` rechecks its direct entries in the background. Use `V` for an explicit folder check; opening a large drive doesn't scan the whole tree.

A folder earns `✓` when every remote descendant, including empty subfolders, is present and verified locally. Extra local files are fine. Folder transfers merge, never mirror-delete. Cancelling keeps completed files. Incomplete downloads are staged separately; a size or hash failure never replaces the previous file. Transfers refuse symlinks and special files rather than following them outside the selected tree.

Remote replacements are checked against the exact revision and coordinated using Filen's drive lock. Filen does not offer an atomic conditional upload against clients that ignore that lock. Two-way sync and restoring the queue after restart are not implemented.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python3 tests/test_installer.py
```

Tests use temporary directories, synthetic images/PDFs, and an in-memory Filen substitute for transfer scenarios. They don't sign into an account. See `docs/design.md` for the agreed workflows.

## License

[GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`).
