"""Run with python3 tests/test_installer.py. No network, keyring, compiler or sudo."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / 'install.sh'
PIN = 'nightly-2099-01-23'  # Different from the real pin: catch hard-coded versions.


class InstallerTest(unittest.TestCase):
    def stub(self, path, body):
        path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
        path.chmod(0o755)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root / 'temp home'
        self.checkout = self.root / 'temp checkout'
        self.tools = self.root / 'tools'
        for path in (self.home, self.checkout, self.tools):
            path.mkdir()
        self.binary = self.home / '.local/bin/filentui'
        self.script = self.checkout / 'install.sh'
        shutil.copy2(SCRIPT, self.script)
        for filename in ('Cargo.lock', 'Cargo.toml'):
            (self.checkout / filename).touch()
        (self.checkout / 'rust-toolchain.toml').write_text(f'[toolchain]\nchannel = "{PIN}"\n')
        for name in 'bash sh uname dirname awk mkdir mktemp rm mv grep chmod cp'.split():
            (self.tools / name).symlink_to(shutil.which(name))
        for name in ('git', 'ar'):
            self.stub(self.tools / name, 'exit 99')  # Availability checks only.
        self.stub(self.tools / 'cc', 'while read -r line; do :; done')
        self.log = self.root / 'calls'
        self.log.touch()
        self.rustup = self.root / 'fake-rustup'
        self.stub(self.rustup, '''
            echo "rustup $*" >> "$LOG"
            case "$*" in
                "run $PIN rustc --version") [ -f "$TMPDIR/$PIN" ] ;;
                "toolchain install $PIN --profile minimal --no-self-update") : > "$TMPDIR/$PIN" ;;
                "run $PIN cargo "*) [ -f "$TMPDIR/$PIN" ]; shift 2; exec "$@" ;;
                *) exit 98 ;;
            esac''')
        (self.tools / 'rustup').symlink_to(self.rustup)
        self.stub(self.tools / 'cargo', '''
            [ "$PWD" = "$CHECKOUT" ] && [ "$RUSTUP_TOOLCHAIN" = "$PIN" ] || exit 96
            echo "cargo $*" >> "$LOG"
            [ "$#" = 10 ] && [ "$9" = '--root' ] || exit 97
            root=${10}
            [ "$*" = "install --locked --profile release --path . --bin filentui --root $root" ]
            mkdir -p "$root/bin"
            printf '#!/bin/sh\\nexit 0\\n' > "$root/bin/filentui"
            chmod 755 "$root/bin/filentui"
            [ "${FAIL_BUILD:-0}" = 0 ]''')
        self.stub(self.tools / 'sudo', 'echo "sudo $*" >> "$LOG"; exec "$@"')
        self.env = dict(HOME=str(self.home), PATH=str(self.tools), SHELL='/bin/bash',
                        LOG=str(self.log), CHECKOUT=str(self.checkout), PIN=PIN,
                        TMPDIR=str(self.root), RUSTUP_TOOLCHAIN='stable')

    def install(self, *args, ok=True, **env):
        result = subprocess.run([self.script, *args], cwd=self.root,
                                env={**self.env, **env}, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                timeout=10)
        self.assertEqual(result.returncode == 0, ok, result.stdout)
        self.assertFalse(list(self.binary.parent.glob('.filentui-install.*')))
        return result.stdout

    def shadow_with_cargo_install(self):
        cargo_bin = self.home / '.cargo/bin'
        cargo_bin.mkdir(parents=True)
        self.stub(cargo_bin / 'filentui', 'exit 95')
        self.env['PATH'] = f'{cargo_bin}:{self.binary.parent}:{self.tools}'
        return cargo_bin

    def test_install_rerun_bash_and_safe_replacement(self):
        cargo_bin = self.shadow_with_cargo_install()
        profile = self.home / '.bash_profile'
        profile.write_text('# existing text without newline')
        self.binary.parent.mkdir(parents=True)
        other = self.home / 'unrelated'
        other.write_text('keep me')
        self.binary.symlink_to(other)
        first = self.install()
        self.assertIn(f'PATH selects {cargo_bin}/filentui', first)
        self.assertTrue(os.access(self.binary, os.X_OK))
        self.assertFalse(self.binary.is_symlink())
        self.assertEqual(other.read_text(), 'keep me')
        self.assertIn('secret-tool', first)
        self.assertIn('unlocked Secret Service', first)
        self.assertIn('For this terminal, run:\n  export PATH="$HOME/.local/bin:$PATH"\n  filentui\n', first)
        profile_after_install = profile.read_text()
        bashrc = self.home / '.bashrc'
        bashrc_after_install = bashrc.read_text()
        self.install()
        self.assertEqual(self.log.read_text().count(f'run {PIN} rustc --version'), 2)
        self.assertEqual(self.log.read_text().count('toolchain install'), 1)
        self.assertTrue(profile.read_text().startswith('# existing text without newline\n'))
        self.assertEqual(profile.read_text(), profile_after_install)
        self.assertFalse((self.home / '.profile').exists())
        self.assertEqual(bashrc.read_text(), bashrc_after_install)
        for start, expected in [(self.tools, f'{self.binary.parent}:{self.tools}'),
                                (self.env['PATH'], f'{self.binary.parent}:{self.env["PATH"]}'),
                                (f'{self.tools}:{self.binary.parent}', f'{self.tools}:{self.binary.parent}')]:
            path = subprocess.check_output(['bash', '-c', '. "$HOME/.bashrc"; . "$HOME/.bash_profile"; filentui && echo "$PATH"'],
                                           env={**self.env, 'PATH': str(start)}, text=True).strip()
            self.assertEqual(path, expected)
        self.assertNotIn('sudo', self.log.read_text())

    def test_zsh_and_fish_profiles(self):
        (self.root / PIN).touch()  # Compiler already installed before the first run.
        cargo_bin = self.shadow_with_cargo_install()
        for shell, env_name, filename in [('zsh', 'ZDOTDIR', '.zshrc'),
                                         ('fish', 'XDG_CONFIG_HOME', 'fish/conf.d/filentui-path.fish')]:
            with self.subTest(shell=shell):
                config = self.home / ('custom ' + shell)
                env = {'SHELL': '/bin/' + shell, env_name: str(config)}
                first = self.install(**env)
                cmd = ('fish_add_path --path --move "$HOME/.local/bin"' if shell == 'fish'
                       else 'export PATH="$HOME/.local/bin:$PATH"')
                self.assertIn(f'For this terminal, run:\n  {cmd}\n  filentui\n', first)
                rc = (config / filename).read_text()
                self.install(**env)
                self.assertEqual((config / filename).read_text(), rc)
                self.assertFalse((self.home / '.bashrc').exists())
                if exe := shutil.which(shell):
                    opts = ['-dfc'] if shell == 'zsh' else ['--no-config', '-c']
                    check_path = 'echo "$PATH"' if shell == 'zsh' else 'string join : $PATH'
                    output = subprocess.check_output([exe, *opts, rc + rc + 'filentui && ' + check_path],
                                                     env={**self.env, **env}, text=True).strip()
                    rest = self.env['PATH'] if shell == 'zsh' else f'{cargo_bin}:{self.tools}'
                    self.assertEqual(output, f'{self.binary.parent}:{rest}')
        self.assertNotIn('toolchain install', self.log.read_text())

    def test_build_failure_does_not_change_install_or_profiles(self):
        self.binary.parent.mkdir(parents=True)
        self.binary.write_bytes(b'previous version')
        self.install(ok=False, FAIL_BUILD='1')
        self.assertEqual(self.binary.read_bytes(), b'previous version')
        self.assertFalse((self.home / '.bashrc').exists())

    def test_official_bootstrap_requires_consent_and_complete_download(self):
        (self.tools / 'rustup').unlink()
        bootstrap = self.root / 'mock-bootstrap'
        self.stub(bootstrap, '''
            [ "$*" = '-y --no-modify-path --profile minimal --default-toolchain none' ]
            [ "$RUSTUP_UPDATE_ROOT" = https://static.rust-lang.org/rustup ]
            [ "$RUSTUP_DIST_SERVER" = https://static.rust-lang.org ]
            echo bootstrap >> "$LOG"
            mkdir -p "$CARGO_HOME/bin"; cp "$FAKE_RUSTUP" "$CARGO_HOME/bin/rustup"''')
        self.stub(self.tools / 'curl', '''
            echo curl >> "$LOG"
            [ "$#" = 8 ] && [ "$1 $2 $3 $4 $5 $6 $8" = '-q --proto =https --tlsv1.2 -fsS -o https://sh.rustup.rs' ] || exit 96
            cp "$BOOTSTRAP" "$7"
            [ "${FAIL_DOWNLOAD:-0}" = 0 ]''')
        env = dict(CARGO_HOME=str(self.home / 'custom cargo'), BOOTSTRAP=str(bootstrap),
                   FAKE_RUSTUP=str(self.rustup), RUSTUP_DIST_SERVER='https://invalid.example')
        self.assertIn('--install-rustup', self.install(ok=False, **env))
        self.assertEqual(self.log.read_text(), '')
        self.install('--install-rustup', ok=False, FAIL_DOWNLOAD='1', **env)
        self.assertEqual(self.log.read_text(), 'curl\n')
        self.install('--install-rustup', '--no-modify-path', **env)
        self.install('--no-modify-path', **env)  # Reuse rustup even off PATH.
        self.assertEqual(self.log.read_text().count('bootstrap'), 1)
        self.assertFalse((self.home / '.bashrc').exists())
        self.assertFalse((self.home / '.profile').exists())

    def test_only_consented_package_managers_run(self):
        good_cc = self.root / 'working-cc'
        shutil.copy2(self.tools / 'cc', good_cc)
        for manager, packages in [('pacman', '-S --needed --noconfirm base-devel git'),
                                  ('apt-get', 'install -y build-essential git'),
                                  ('dnf', 'install -y gcc glibc-devel git')]:
            with self.subTest(manager=manager):
                (self.tools / 'git').unlink()
                self.stub(self.tools / 'cc', 'exit 1')  # Compiler present but unusable.
                pm = self.tools / manager
                self.stub(pm, ': > "$PATH/git"; chmod +x "$PATH/git"; cp "$TMPDIR/working-cc" "$PATH/cc"')
                self.log.write_text('')
                command = f'sudo {manager} {packages}'
                self.assertIn(command, self.install(ok=False))
                self.assertEqual(self.log.read_text(), '')
                self.install('--install-deps', '--no-modify-path')
                self.assertEqual(self.log.read_text().splitlines()[0], command)
                pm.unlink()


if __name__ == '__main__':
    unittest.main()
