# Development

You need a Mac, Xcode for the graphics, and [mise](https://mise.jdx.dev), which installs everything else, such as Rust and [just](https://just.systems):

```bash
mise install
```

| Command | What it does |
|---|---|
| `just run <folder>` | Starts the app with a folder, or with the last project |
| `just test` | Runs all tests |
| `just fmt` | Formats the code |
| `just check` | Checks the format, looks for common mistakes and runs all tests, as before a pull request |
| `just build` | Builds `dist/PingPong.app` |
| `just open` | Builds it and opens it |
| `just release` | Makes `dist/PingPong.dmg` for other people, see below |
| `just clean` | Deletes everything that was built |

The window is made with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com). `src/project.rs` reads folders, sends requests and saves them, `src/space.rs` knows where everything is on the disk, `src/draft.rs` what can be edited, `src/history.rs` keeps what was sent, `src/import.rs` reads files of other tools, `src/run.rs` runs collections, `src/transfer.rs` reads and writes projects as zip files, and `src/vault.rs` keeps secret values in the keychain. None of them knows anything about the window in `src/window.rs` and its form in `src/form.rs`. The files call a project with several collections a workspace, because other tools do. The app never shows that word.

With `--features driver` and `GPUI_KIT_DRIVER=stdin`, the app takes commands such as `click label:Send` and `screenshot window.png`. Never give anyone an app that was built with it, because any program could then control it.

## A download for other people

1. Set `version` in `Cargo.toml`, write what is new in `CHANGELOG.md`, and merge that.
2. Start the workflow [Release](https://github.com/play-pingpong/pingpong-desktop/actions/workflows/release.yml) on `trunk`. It signs the app, lets Apple check it, and puts `PingPong.dmg` in a draft on the releases page.
3. Open that file on a Mac that has never seen PingPong.
4. Publish the draft. The button on the website always takes the file from the latest release, so don't mark it as a pre-release.
5. Set `MAC_VERSION` in `src/data/desktop.ts` of the [website](https://github.com/play-pingpong/pingpong-website). Its download button then leads to the new file, and every app from 0.2.0 on updates itself to it. Older ones say that a new one is there. Do this last, because the apps look for the file right away.

The workflow needs these secrets in the [environment](https://github.com/play-pingpong/pingpong-desktop/settings/environments) `release`, which only `trunk` can use:

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | The certificate **Developer ID Application** with its key, exported from Keychain Access as a `.p12` file and written as base64 |
| `APPLE_CERTIFICATE_PASSWORD` | The password you gave that file |
| `APPLE_ID` | The Apple ID of the developer account |
| `APPLE_TEAM_ID` | Its team |
| `APPLE_APP_PASSWORD` | A password from [account.apple.com](https://account.apple.com), under **App-Specific Passwords** |

`just release` does the same on your own Mac, and publishes nothing. For that, save the sign-in once with `xcrun notarytool store-credentials pingpong`.
