export interface Installer {
  name: string;
  command: string;
  note: string;
}

const RAW = 'https://raw.githubusercontent.com/hyperb1iss/silkprint/main';

/** The ways to install silkprint. The first one is also at the top of the page. */
export const INSTALLERS: Installer[] = [
  {
    name: 'Homebrew',
    command: 'brew install hyperb1iss/tap/silkprint',
    note: 'macOS and Linux',
  },
  { name: 'Arch Linux', command: 'yay -S silkprint-bin', note: 'from the AUR' },
  { name: 'Script', command: `curl -fsSL ${RAW}/install.sh | sh`, note: 'macOS and Linux' },
  { name: 'Windows', command: `irm ${RAW}/install.ps1 | iex`, note: 'in PowerShell' },
  {
    name: 'Cargo',
    command: 'cargo install --locked --git https://github.com/hyperb1iss/silkprint',
    note: 'Rust 1.94 or newer',
  },
];
