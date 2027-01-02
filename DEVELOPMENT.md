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
| `just release` | Makes `dist/PingPong.dmg` and the update in `dist/update` for other people, see below |
| `just clean` | Deletes everything that was built |

The window is made with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com). `src/project.rs` reads folders, sends requests and saves them, `src/space.rs` knows where everything is on the disk, `src/draft.rs` what can be edited, `src/history.rs` keeps what was sent, `src/import.rs` reads files of other tools, `src/run.rs` runs collections, `src/transfer.rs` reads and writes projects as zip files, and `src/vault.rs` keeps secret values in the keychain. None of them knows anything about the window in `src/window.rs` and its form in `src/form.rs`. The files call a project with several collections a workspace, because other tools do. The app never shows that word.

With `--features driver` and `GPUI_KIT_DRIVER=stdin`, the app takes commands such as `click label:Send` and `screenshot window.png`. Never give anyone an app that was built with it, because any program could then control it.

## A download for other people

1. Set `version` in `Cargo.toml`, write what is new in `CHANGELOG.md`, and merge that.
2. Start the workflow [Release](https://github.com/play-pingpong/pingpong-desktop/actions/workflows/release.yml) on `trunk`. It signs the app, lets Apple check it, and puts `PingPong.dmg` and the files of the update in a draft on the releases page.
3. Open `PingPong.dmg` on a Mac that has never seen PingPong.
4. Publish the draft. The button on the website always takes the file from the latest release, so don't mark it as a pre-release.

That is all. When the draft is published, the workflow **Published** has the website built again, which then takes the version and `CHANGELOG.md` from the release: for the download button, for [the changelog](https://www.playpingpong.app/changelog), and for 0.1.0, which only says that a new one is there. If something went wrong, the workflow says so and can be started again by hand.

From 0.2.0 on, the app updates itself with [Velopack](https://docs.velopack.io). A release has two files for that: `releases.osx.json` says which version is the newest, and the `.nupkg` file is that version. The app asks for them under `https://www.playpingpong.app/updates/`, which leads to the latest release, so keep both in it with their names. `src/update.rs` adds two things to Velopack: it only takes an app that has our signature, and it sends nothing about the person.

The window of `PingPong.dmg` comes from `packaging/disk`. To change it, edit `background.svg` for the picture, or the places of the icons in `draw.sh`. Then run `packaging/disk/draw.sh <archivo-latin-standard-italic.woff2>` on your Mac, with the font from the package `@fontsource-variable/archivo` of the website, and commit what it makes. The icon of the disk is `icon.svg` there, and every release draws it again.

The workflow **Published** needs the secret `WEBSITE_DEPLOY_HOOK` of this repository. That is an address which can only start a build of the website. It comes from Cloudflare, under **pingpong-website**, **Settings**, **Builds**, **Deploy Hooks**, for the branch `trunk`.

The workflow **Release** needs these secrets in the [environment](https://github.com/play-pingpong/pingpong-desktop/settings/environments) `release`, which only `trunk` can use:

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | The certificate **Developer ID Application** with its key, exported from Keychain Access as a `.p12` file and written as base64 |
| `APPLE_CERTIFICATE_PASSWORD` | The password you gave that file |
| `APPLE_ID` | The Apple ID of the developer account |
| `APPLE_TEAM_ID` | Its team |
| `APPLE_APP_PASSWORD` | A password from [account.apple.com](https://account.apple.com), under **App-Specific Passwords** |

`just release` does the same on your own Mac, and publishes nothing. For that, save the sign-in once with `xcrun notarytool store-credentials pingpong`.
