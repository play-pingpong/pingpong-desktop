# Changes

What is new for the people who use the app. The part of a version is the text of its release.

## 0.2.0 (beta)

PingPong updates itself from now on.

- A new version is loaded in the background and put in place when you quit. **Restart to update** at the bottom does it right away. You can switch it off in the settings.
- Before a new version is put in place, the app checks that it really comes from us, with the signature that Apple checks too.
- **What's New** in the Help menu shows what each version brought. After an update, there is a link at the bottom.

Nothing gets lost any more:

- The secret values of a collection go with it when you move it to another project.
- PingPong asks before it moves a collection to the Trash, because its secret values can't come back from there.
- Changes that couldn't be saved are still there after you quit, and PingPong asks about them again.
- A `#` in the value of a variable, such as `C# and Go`, doesn't cut off the address.

And smaller things:

- One file or folder that can't be read doesn't keep the rest of a project from opening.
- A cURL command with `--data-urlencode` keeps a `+` or `&` in its values when you paste it.
- OAuth 2.0 asks for a new token only when the last one is no longer good.
- A number such as `2.0` in a JSON data file is sent as `2`, as on the command line.

You have 0.1.0? It can't do this yet, so please download this version one last time and drag it to Applications. Your projects, history and settings stay.

For macOS 13 or newer and Macs with an Apple chip.

**Not there yet:** GraphQL and forms with files can only be changed in the request's file, and OAuth 2.0 can't sign in through the browser.

## 0.1.0 (first beta)

Send requests, keep them in collections as plain files on your Mac, and run them as tests.

- Every request you send is in the history, with its response. Save the ones you want to keep in a collection.
- Environments, with secret values in the keychain of your Mac
- Checks, saved values, test suites, and runs with a data file
- Import from Postman, OpenAPI, Swagger and cURL. Projects move to and from the web app as a zip file.
- Works with the same files as the PingPong command line

For macOS 13 or newer and Macs with an Apple chip.

**Not there yet:** GraphQL and forms with files can only be changed in the request's file, and OAuth 2.0 can't sign in through the browser. The app says when a new version is there, but doesn't update itself.
