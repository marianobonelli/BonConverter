# Contributing to BonConverter

Contributions are welcome: bug reports, monitors or formats that aren't
supported yet, profiles that don't work on a real unit, fixes and
translations.

## Issues

Open an [issue](https://github.com/marianobonelli/BonConverter/issues) for
bugs and ideas.

- **A file that doesn't convert well:** say which monitor, model and firmware
  produced it, and attach it (or a small cut of it) **only if you have the
  right to share it**, after removing anything personal or confidential
  (client, farm and field names, exact locations if needed).
- **A prescription:** say which monitor it was for and what the monitor did
  with it.

## Pull requests

Fork the repository, make your change on a branch and open a pull request
against `main`. For larger changes (a new format, a new monitor), open an
issue first to agree on the approach.

- Add or update tests, and run `cargo test` and `cargo clippy` from
  `src-tauri/`. See [docs/development.md](docs/development.md).
- Code, comments and messages are in English; UI texts go in `ui/i18n.js` in
  the three languages (English, Spanish, Portuguese).
- Don't add sample files you aren't allowed to redistribute, or code,
  libraries or files taken from manufacturers' software.
- If the change affects what a monitor gets or what a format exports, update
  [docs/log-formats.md](docs/log-formats.md) or
  [docs/prescriptions.md](docs/prescriptions.md).

## Review and releases

Every change goes through a pull request, CI has to pass, and it needs the
approval of the maintainer (see [`.github/CODEOWNERS`](.github/CODEOWNERS))
before it is merged. Releases are made by the maintainer; contributors don't
need to bump versions.
