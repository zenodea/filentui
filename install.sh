#!/usr/bin/env bash
set -euo pipefail

usage() {
    printf '%s\n' 'Usage: ./install.sh [--install-deps] [--install-rustup] [--no-modify-path]' \
        'Build this Linux checkout and install filentui in ~/.local/bin. Do not run with sudo.' \
        'Requires Git, cc/linker, libc headers, ar and rustup (or curl to bootstrap it).' \
        'The first build needs HTTPS access and trusted CA certificates for Rust, crates.io and GitHub.' \
        '  --install-deps     Allow sudo to install missing build prerequisites (pacman/apt-get/dnf).' \
        '  --install-rustup   Allow the official https://sh.rustup.rs bootstrap if rustup is missing.' \
        '  --no-modify-path   Leave shell startup files alone; still print how to launch.' \
        'Without these flags, installing system packages or bootstrapping rustup requires confirmation.'
}
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }
consent() {
    local reply
    [[ -t 0 ]] && read -r -p "$1 [y/N] " reply && [[ $reply == [yY] || $reply == [yY][eE][sS] ]]
}

install_deps=false; install_rustup=false; modify_path=true
for arg in "$@"; do
    case $arg in
        --install-deps) install_deps=true ;;
        --install-rustup) install_rustup=true ;;
        --no-modify-path) modify_path=false ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; die "Unknown option: $arg" ;;
    esac
done
[[ $(uname -s) == Linux ]] || die 'Linux is required.'
[[ -z ${SUDO_USER:-} ]] || die 'Run as your own user, not with sudo.'
[[ ${HOME:-} == /* && $HOME != / ]] || die 'Set HOME to your absolute home directory.'
CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
[[ -f Cargo.lock && -f Cargo.toml && -f rust-toolchain.toml ]] || die 'Run install.sh from a complete filen-tui checkout.'
channel=$(awk -F '"' '/^[[:space:]]*channel[[:space:]]*=/{print $2}' rust-toolchain.toml)
[[ $channel =~ ^nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || die 'Expected a dated nightly pin in rust-toolchain.toml.'

bin=$HOME/.local/bin
[[ ! -e $bin/filentui || -f $bin/filentui || -L $bin/filentui ]] || die "Refusing to replace a directory or special file: $bin/filentui"
mkdir -p -- "$bin"
# Stage on the destination filesystem: failed builds leave the old executable untouched.
stage=$(mktemp -d -- "$bin/.filentui-install.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM

rustup=$(type -P rustup || true)
if [[ -z $rustup && -x ${CARGO_HOME:-$HOME/.cargo}/bin/rustup ]]; then
    rustup=${CARGO_HOME:-$HOME/.cargo}/bin/rustup
fi
manager=(); compiler=()
if has pacman; then
    manager=(pacman -S --needed --noconfirm); compiler=(base-devel)
elif has apt-get; then
    manager=(apt-get install -y); compiler=(build-essential)
elif has dnf; then
    manager=(dnf install -y); compiler=(gcc glibc-devel)
fi
missing_tools() {
    missing=(); packages=()
    if ! has cc || ! printf '#include <stdlib.h>\nint main(void){return 0;}\n' | cc -x c - -o "$stage/test-cc"; then
        missing+=('working cc/linker and libc development headers'); packages+=("${compiler[@]}")
    fi
    if ! has ar; then missing+=(ar); packages+=(binutils); fi
    if ! has git; then missing+=(git); packages+=(git); fi
    if [[ -z $rustup ]] && ! has curl; then missing+=(curl); packages+=(curl ca-certificates); fi
}
missing_tools
if ((${#missing[@]})); then
    printf 'Missing build prerequisite: %s\n' "${missing[@]}" >&2
    ((${#manager[@]})) || die 'Install the missing prerequisites with your package manager, then rerun.'
    printf 'System package command: sudo %s\n' "${manager[*]} ${packages[*]}" >&2
    $install_deps || consent 'Run that command?' || die 'Install the packages yourself or rerun with --install-deps.'
    has sudo || die 'sudo is unavailable; ask an administrator to install these packages.'
    sudo "${manager[@]}" "${packages[@]}"
    missing_tools
    ((${#missing[@]} == 0)) || die "Still missing: ${missing[*]}"
fi

export RUSTUP_UPDATE_ROOT=https://static.rust-lang.org/rustup RUSTUP_DIST_SERVER=https://static.rust-lang.org
if [[ -z $rustup ]]; then
    printf '%s\n' 'No rustup found. The official HTTPS installer will install it for your user.'
    $install_rustup || consent 'Download and run https://sh.rustup.rs?' || die 'Install rustup yourself or rerun with --install-rustup.'
    curl -q --proto '=https' --tlsv1.2 -fsS -o "$stage/rustup.sh" https://sh.rustup.rs
    sh "$stage/rustup.sh" -y --no-modify-path --profile minimal --default-toolchain none
    rustup=${CARGO_HOME:-$HOME/.cargo}/bin/rustup
    [[ -x $rustup ]] || die "Bootstrap did not create $rustup"
fi
printf 'Building filentui with %s and Cargo.lock…\n' "$channel"
export RUSTUP_TOOLCHAIN="$channel"
if ! "$rustup" run "$channel" rustc --version >/dev/null 2>&1; then
    "$rustup" toolchain install "$channel" --profile minimal --no-self-update
fi
"$rustup" run "$channel" cargo install --locked --profile release --path . --bin filentui --root "$stage"
[[ -f $stage/bin/filentui && -x $stage/bin/filentui && ! -L $stage/bin/filentui ]] || die 'Cargo did not produce an executable.'
mv -fT -- "$stage/bin/filentui" "$bin/filentui"
printf 'Installed %s. Launch directly: "$HOME/.local/bin/filentui"\n' "$bin/filentui"

# Append only our literal, guarded line; never source or rewrite a user's shell configuration.
add_line() {
    local rc=$1
    [[ ! -e $rc || -f $rc ]] || die "Not a regular file: $rc (use --no-modify-path to skip)"
    mkdir -p -- "$(dirname -- "$rc")"
    if [[ ! -f $rc ]] || ! grep -Fxq -- "$path_cmd" "$rc"; then
        printf '\n%s\n' "$path_cmd" >> "$rc"
        printf 'Updated %s\n' "$rc"
    fi
}
terminal_cmd='export PATH="$HOME/.local/bin:$PATH"'
path_cmd='if [ -x "$HOME/.local/bin/filentui" ] && [ "$(command -v filentui)" != "$HOME/.local/bin/filentui" ]; then export PATH="$HOME/.local/bin:$PATH"; fi'
profiles=()
shell=${SHELL:-}
case ${shell##*/} in
    bash)
        profiles+=("$HOME/.bashrc")
        login=$HOME/.profile
        for candidate in "$HOME/.bash_profile" "$HOME/.bash_login"; do
            if [[ -f $candidate ]]; then login=$candidate; break; fi
        done
        profiles+=("$login") ;;
    zsh) profiles+=("${ZDOTDIR:-$HOME}/.zshrc") ;;
    fish)
        profiles+=("${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/filentui-path.fish")
        terminal_cmd='fish_add_path --path --move "$HOME/.local/bin"'
        path_cmd='contains -- "$HOME/.local/bin/filentui" (command -s filentui); or fish_add_path --path --move "$HOME/.local/bin"' ;;
    sh|dash|ksh) profiles+=("$HOME/.profile") ;;
    *) terminal_cmd=''; printf '%s\n' 'Unknown shell: add ~/.local/bin to PATH yourself.' ;;
esac
current=$(type -P filentui || true)
if [[ -n $current && ! $current -ef $bin/filentui ]]; then
    printf 'Your current PATH selects %s. Put ~/.local/bin first to use the new installation.\n' "$current"
fi
if [[ -n $terminal_cmd ]]; then printf 'For this terminal, run:\n  %s\n  filentui\n' "$terminal_cmd"; fi
if $modify_path; then
    for rc in "${profiles[@]}"; do add_line "$rc"; done
fi

optional() { has "$1" || printf 'Optional: %s for %s — install %s.\n' "$1" "$2" "$3"; }
if [[ -n ${WAYLAND_DISPLAY:-} ]]; then
    optional wl-copy 'copying note text' 'wl-clipboard'
elif [[ -n ${DISPLAY:-} ]] && ! has xsel; then
    optional xclip 'copying note text' 'xclip or xsel'
fi
optional yazi 'upload selection and revealing local copies' 'yazi (if not packaged: https://yazi-rs.github.io/docs/installation/)'
optional xdg-open 'desktop opening' 'xdg-utils'
optional magick 'image previews' 'ImageMagick 7 (imagemagick on Arch/Debian, ImageMagick on Fedora; v6 lacks magick)'
optional pdftoppm 'PDF previews' 'poppler (Arch) or poppler-utils (Debian/Fedora)'
optional secret-tool 'Remember Me' 'libsecret (Arch/Fedora) or libsecret-tools (Debian/Ubuntu)'
printf '%s\n' 'Remember Me also needs an unlocked Secret Service (e.g. GNOME Keyring) in your user session.'
