# quickshare-linux

A Linux tray app which adds enough Google Quick Share support to receive text, images and Wi-Fi details from your phone.

This program makes use of a slightly modified version of Martichou's [rquickshare](https://github.com/Martichou/rquickshare). See [PATCHES.md](vendor/rqs_lib/PATCHES.md) for a list of the local changes made there.


## Usage

If you use [Pixi](https://pixi.prefix.dev/latest/):

```
# Run it once, to test.
pixi run quickshare-linux

# Get the binary to ~/.local/bin/ and add an app launcher.
pixi run install

# Delete the binary + remove the launcher.
pixi run uninstall
```

If you don't use Pixi: take a look at the [pixi.toml](pixi.toml) file. It's quite simple.

Requirements:
- BlueZ, plus a Bluetooth adapter that supports BLE extended advertising
- Wayland (for copy to clipboard)
- a tray that supports StatusNotifierItem
- NetworkManager (to connect to shared Wi-Fi networks)
- the build dependencies mentioned in the pixi.toml file: Rust 1.85+, protoc, pkg-config, libdbus headers


## More details

quickshare-linux accepts transfers without asking. The first phone to connect to your laptop is remembered: its MAC address is saved to `~/.local/share/quickshare-linux/phone.json`, and from then on your laptop will only accept connections from that phone. Clear it by deleting the file, or clicking the "Only receiving from ..." entry in the tray menu.

Received files and the last 10 texts and Wi-Fi details are stored in `~/.local/share/quickshare-linux/`.

Photos and files switch to Wi-Fi when the phone and laptop are on the same network, and the network lets devices talk to each other. Otherwise they stay on (slow) Bluetooth.

While quickshare-linux runs, your laptop is discoverable, and other devices see an encoded string as its Bluetooth name.

If debugging, the `RUST_LOG=warn,rqs_lib=info` log settings have been useful.

This is an AI-coded project, and has only been tested with a Pixel 10a on Pop!_OS (COSMIC).


## License

The license is GPL-3.0, as it includes rquickshare's GPL-3.0 code.
