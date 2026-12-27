<a href="https://www.playpingpong.app/"><img src="https://www.playpingpong.app/logo.png" alt="PingPong" width="96" height="96"></a>

# PingPong for Mac

The PingPong desktop app opens the project folder on your disk and sends its requests, with the same engine as the [command line](https://github.com/play-pingpong/pingpong-cli).

It is at its very beginning, and there is no download yet.

## What works

- Open a folder with a project or a workspace, and see its requests in their folders
- Edit the method, address, parameters, headers and body of a request
- Choose an environment, send a request, and see its response, headers and checks
- Use a value that one request saved, such as a login token, in the requests after it
- Save a response as a file

What you type is saved in the file of the request a moment later. Only what you changed is written, so comments and everything else stay as they are. Files that you change in your editor are read again when you come back to the app, and before each request. If a file changes while you edit it in the app, PingPong asks what should happen.

You can't create, rename or delete requests in the app yet, and forms with files and GraphQL queries can only be changed in the file.

Secret variables have no value yet, so requests that need one can't be sent.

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

The window is made with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com). `src/project.rs` opens folders, sends requests and saves them, and `src/draft.rs` knows what can be edited. Neither knows anything about the window in `src/window.rs` and its form in `src/form.rs`.

With `--features driver` and `GPUI_KIT_DRIVER=stdin`, the app takes commands such as `click label:Send` and `screenshot window.png`. Never give anyone an app that was built with it, because any program could then control it.

## License

[MIT](LICENSE)
