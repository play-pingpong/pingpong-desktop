<a href="https://www.playpingpong.app/"><img src="https://www.playpingpong.app/logo.png" alt="PingPong" width="96" height="96"></a>

# PingPong for Mac

[![Latest release](https://img.shields.io/github/v/release/play-pingpong/pingpong-desktop?color=fb4414&label=Download)](https://github.com/play-pingpong/pingpong-desktop/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![macOS 13+](https://img.shields.io/badge/macOS-13+-blue.svg)](https://www.playpingpong.app/downloads)
[![Rust](https://img.shields.io/badge/Rust-GPUI-orange.svg)](https://gpui.rs)

> An open-source API client and testing tool for your Mac. It is a native app, and your requests are plain files in your own folder.

**The first request you try becomes the test that protects your API.**

![PingPong with collections on the left, the checks of a request in the middle and its response on the right](.github/app.png)

---

## Features

- **Send right away:** type an address or paste a cURL command. There is no account and nothing to set up.
- **History:** everything you send is there with its response. The same request on one day is one line, and nothing is deleted by itself.
- **Collections as plain files:** save what you want to keep. Open any folder, and commit it next to your code.
- **Checks:** click a value in a response to check it from now on, or to save it for the next request.
- **Runs and test suites:** send a whole collection, several rounds, or one round for each row of a CSV or JSON file, and see what is new since the last run.
- **Environments:** switch between `dev` and `live`. Secret values stay in the keychain of your Mac.
- **Import:** Postman collections, OpenAPI and Swagger descriptions, and projects from the web app.
- **Same result everywhere:** the [command line](https://github.com/play-pingpong/pingpong-cli) runs the same files with the same engine in your pipeline.

## Installation

Download **[PingPong.dmg](https://github.com/play-pingpong/pingpong-desktop/releases/latest/download/PingPong.dmg)**, or browse all versions on the [releases page](https://github.com/play-pingpong/pingpong-desktop/releases).

1. Open the file and drag PingPong to Applications.
2. Start it, and send your first request. To look around first, choose **Look at an example**.

You need macOS 13 or newer and a Mac with an Apple chip. The app is signed and notarized by Apple.

## How it works

A project is a folder, and every request in it is a file that you can read:

```yaml
info:
  name: Get an order
  type: http
http:
  method: GET
  url: "{{baseUrl}}/orders/3"
runtime:
  assertions:
    - expression: res.status
      operator: eq
      value: "200"
```

| You do | What happens |
|---|---|
| **Send a request** | It is in the history. Nothing gets into a collection by itself. |
| **Save it with ⌘S** | It becomes a file in a collection. From then on, changes are saved as you type, and comments in the file stay. |
| **Add checks** | The request is a test now. |
| **Run the collection or a suite** | All requests are sent in order, and you see what failed and why. |
| **Commit the folder** | Your team and your pipeline have the same requests and tests. |

![A run of five requests that all passed, with their status and time](.github/run.png)

The files follow the open [OpenCollection](https://www.opencollection.com/) standard and the [PingPong format](https://github.com/play-pingpong/pingpong-format).

## Privacy

- Requests go straight from your Mac to your API. There is no server of ours in between, no account and no tracking.
- The history and unsaved requests stay in `~/Library/Application Support/PingPong` and never get into a project.
- The files of a project have only the names of secret variables.
- At each start, the app asks our website for the latest version and sends nothing about you. You can switch this off in the settings.

## Roadmap

This is a beta. You can work with it every day, and these are still missing:

- GraphQL and forms with files. For now, you change them in the request's file.
- OAuth 2.0 with a sign-in in the browser. A client's own secret works.
- Automatic updates. For now, the app says when a new version is there.
- Macs with an Intel chip, Windows and Linux

The [roadmap](https://www.playpingpong.app/roadmap) has the whole picture, and [CHANGELOG.md](CHANGELOG.md) what is new.

## Contributing

Ideas and bugs are welcome as [issues](https://github.com/play-pingpong/pingpong-desktop/issues). [DEVELOPMENT.md](DEVELOPMENT.md) explains how to build the app, and the [contributing guide](https://github.com/play-pingpong/.github/blob/trunk/CONTRIBUTING.md) how we work together. Please report security problems [privately](https://github.com/play-pingpong/.github/blob/trunk/SECURITY.md).

## License

[MIT](LICENSE)
