export interface Installer {
  name: string;
  command: string;
  note: string;
}

/** The ways to install silkprint. The first one is also at the top of the page. */
export const INSTALLERS: Installer[] = [
  {
    name: 'Cargo',
    command: 'cargo install --git https://github.com/hyperb1iss/silkprint',
    note: 'Rust 1.94 or newer',
  },
];
