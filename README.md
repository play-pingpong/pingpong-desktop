<a href="https://www.playpingpong.app/"><img src="https://www.playpingpong.app/logo.png" alt="PingPong" width="96" height="96"></a>

# PingPong for Mac

The PingPong desktop app opens the project folder on your disk and sends its requests, with the same engine as the [command line](https://github.com/play-pingpong/pingpong-cli).

It is at its very beginning, and there is no download yet.

## What works

- Open a folder with a project or a workspace, and see its requests in their folders
- Choose an environment, send a request, and see its response, headers and checks
- Use a value that one request saved, such as a login token, in the requests after it
- Save a response as a file

Files that you change in your editor are read again when you come back to the app, and before each request. The app itself doesn't change any file of your project yet.

Secret variables have no value yet, so requests that need one can't be sent.

## Development

You need a Mac, the newest [Rust](https://www.rust-lang.org/tools/install), and Xcode for the graphics.

| Command | What it does |
|---|---|
| `cargo run -- <folder>` | Starts the app with a project |
| `cargo test` | Runs all tests |
| `cargo fmt` and `cargo clippy --all-targets` | Format the code and find common mistakes |
| `packaging/bundle.sh` | Builds `dist/PingPong.app` |

The window is made with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com). `src/project.rs` opens folders and sends requests and knows nothing about the window in `src/window.rs`.

With `--features driver` and `GPUI_KIT_DRIVER=stdin`, the app takes commands such as `click label:Send` and `screenshot window.png`. Never give anyone an app that was built with it, because any program could then control it.

## License

[MIT](LICENSE)
