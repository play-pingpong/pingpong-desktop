<a href="https://www.playpingpong.app/"><img src="https://www.playpingpong.app/logo.png" alt="PingPong" width="96" height="96"></a>

# PingPong for Mac

The PingPong desktop app opens the project folder on your disk and sends its requests, with the same engine as the [command line](https://github.com/play-pingpong/pingpong-cli).

It is at its very beginning, and there is no download yet.

## What works

- Send a request right after the first start. Nothing has to be set up or chosen before.
- Save it in a collection of your workspace when you want to keep it. Requests that you don't save are still there the next time.
- Edit the method, address, parameters, headers and body of a request, rename it, or move it to the Trash
- Choose an environment, and see the response, headers and checks
- Use a value that one request saved, such as a login token, in the requests after it
- Save a response as a file
- Open any folder. A project shows up beside your collections. Any other folder can get a new project, which has its files as soon as you save the first request in it. If there are other files in the folder, the project gets its own folder `pingpong` in there.
- Have several workspaces, also in folders that you share

What you type is saved a moment later. Only what you changed is written, so comments and everything else stay as they are. Files that you change in your editor are read again when you come back to the app, and before each request. If a file changes while you edit it in the app, PingPong asks what should happen.

Forms with files and GraphQL queries can only be changed in the file yet. Secret variables have no value yet, so requests that need one can't be sent.

Your workspaces are ordinary folders in `~/Library/Application Support/PingPong`. A right click shows them in Finder.

## Development

You need a Mac, Xcode for the graphics, and [mise](https://mise.jdx.dev), which installs everything else, such as Rust and [just](https://just.systems):

```bash
mise install
```

| Command | What it does |
|---|---|
| `just run <folder>` | Starts the app with a project, or with the last one |
| `just test` | Runs all tests |
| `just fmt` | Formats the code |
| `just check` | Checks the format, looks for common mistakes and runs all tests, as before a pull request |
| `just build` | Builds `dist/PingPong.app` |
| `just open` | Builds it and opens it |
| `just clean` | Deletes everything that was built |

The window is made with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com). `src/project.rs` reads folders, sends requests and saves them, `src/space.rs` knows where everything is on the disk, and `src/draft.rs` what can be edited. None of them knows anything about the window in `src/window.rs` and its form in `src/form.rs`.

With `--features driver` and `GPUI_KIT_DRIVER=stdin`, the app takes commands such as `click label:Send` and `screenshot window.png`. Never give anyone an app that was built with it, because any program could then control it.

## License

[MIT](LICENSE)
