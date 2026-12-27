<a href="https://www.playpingpong.app/"><img src="https://www.playpingpong.app/logo.png" alt="PingPong" width="96" height="96"></a>

# PingPong for Mac

The PingPong desktop app opens the project folder on your disk and sends its requests, with the same engine as the [command line](https://github.com/play-pingpong/pingpong-cli).

It is a beta: you can work with it every day, and some things are still missing. **[Download it for Mac](https://www.playpingpong.app/downloads)**, for macOS 13 or newer and a Mac with an Apple chip. If something goes wrong, [tell us](https://github.com/play-pingpong/pingpong-desktop/issues).

## What works

- Send a request right after the first start. Nothing has to be set up or chosen before.
- Save it in a collection of your project when you want to keep it, from its tab or from the history. Only what you save gets into a collection. Tabs that you don't save are still there the next time, and closing one asks when it would be lost.
- Edit the method, address, parameters, login, headers and body of a request, rename it, or move it to the Trash
- See the response, headers and checks
- Add checks for the response, and save values from it
- Use a value that one request saved, such as a login token, in the requests after it
- Save a response as a file
- Keep the requests of each API or app in its own project. You start in the default project, and the name at the top left has all the others.
- Open any folder as a project. One that has collections shows them, and one that has none gets its files as soon as you save the first request. If there are other files in the folder, the project gets its own folder `pingpong` in there. The next time you open the folder, you are back where you left off.
- Arrange requests in folders, and give a login, headers and variables to a whole folder or collection
- Paste a cURL command into the address, or copy a request as one
- Run a collection, a folder or a test suite: several rounds, a CSV or JSON file with a row for each round, and what changed since the last run
- Make test suites, which the PingPong command line can run too
- Bring collections from Postman, and make one from an OpenAPI or Swagger description. You see what comes in and where it sends requests before anything is added.
- Move a collection from one project to another
- Work with a response: filter it by path, see its cookies and images, and click a value to save it as a variable or to check it
- Cancel a request that takes too long
- Export a project as a zip file, and import one, also from the web app
- Look back at everything you sent from a project and what came back, send it again, or save it in a collection. The same request on one day is one line with a count, which opens to show each time. Nothing is deleted by itself. The history stays on your Mac and never gets into the project, and you can switch it off or clear it in the settings.
- Keep several requests open in tabs
- Press ⇧⌘P to find a request by its name or address, and everything else you can do
- Give a project environments, such as `dev` and `live`, which all of its collections share. Values that you mark as secret stay in the keychain of your Mac, and the project has only their names.

What you type is saved a moment later. Only what you changed is written, so comments and everything else stay as they are. Files that you change in your editor are read again when you come back to the app, and before each request. If a file changes while you edit it in the app, PingPong asks what should happen.

Forms with files and GraphQL queries can only be changed in the file yet. OAuth 2.0 works with a client's own secret, but not with a sign-in in the browser.

Projects are ordinary folders. Those that you make in the app are in `~/Library/Application Support/PingPong`, and **Show in Finder** opens them.

## Development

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

### A download for other people

1. Set `version` in `Cargo.toml`, write what is new in `CHANGELOG.md`, and merge that.
2. Start the workflow [Release](https://github.com/play-pingpong/pingpong-desktop/actions/workflows/release.yml) on `trunk`. It signs the app, lets Apple check it, and puts `PingPong.dmg` in a draft on the releases page.
3. Open that file on a Mac that has never seen PingPong.
4. Publish the draft. The button on the website always takes the file from the latest release, so don't mark it as a pre-release.
5. Set the version in `public/desktop.json` of the website. Every app with an older one then says that a new one is there.

The workflow needs these secrets in the [environment](https://github.com/play-pingpong/pingpong-desktop/settings/environments) `release`, which only `trunk` can use:

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | The certificate **Developer ID Application** with its key, exported from Keychain Access as a `.p12` file and written as base64 |
| `APPLE_CERTIFICATE_PASSWORD` | The password you gave that file |
| `APPLE_ID` | The Apple ID of the developer account |
| `APPLE_TEAM_ID` | Its team |
| `APPLE_APP_PASSWORD` | A password from [account.apple.com](https://account.apple.com), under **App-Specific Passwords** |

`just release` does the same on your own Mac, and publishes nothing. For that, save the sign-in once with `xcrun notarytool store-credentials pingpong`.

## License

[MIT](LICENSE)
