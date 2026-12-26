# Branding

Everything that makes the app yours is in this folder:

| File | Used for |
|---|---|
| `icon.png` | The exe, the window, the taskbar and the tray. Square, 256 pixels or more. |
| `logo.png` | Inside the app: title bar, first-run setup and About. |
| `brand.json` | Name, id, publisher, release address and the first theme. |

`brand.json`:

- `name`: shown everywhere.
- `id`: small letters, digits and `-`. Names the settings folder, the passkeys and
  the release file (`<id>.exe`). Do not change it after a release: the new app would
  not find the old settings, and passkeys made before would stop working.
- `publisher`: shown in the exe's properties and in About. May be empty.
- `releases`: the GitHub repository with the releases, as `owner/name`. Empty turns
  the update check off.
- `colors`: the first theme, which carries the app's name and is the default.

To build another brand without changing this folder, copy it and point to the copy:

    $env:MICROMAN_BRAND = "C:\brands\acme"
    cargo build --release

The build stops if a file is missing or a value cannot be used. Rename the finished
`microman.exe` to `<id>.exe`.
