rquickshare's `core_lib` (GPL-3.0, https://github.com/Martichou/rquickshare, commit
378d8ae969941bee4bf60ad34ac9cf8bb7005eb7), with these changes for quickshare-linux:

- `src/hdl/inbound.rs`, `process_introduction`: frames other than the introduction that
  arrive before it are skipped, as Google's own receiver does, instead of failing the
  transfer with "Missing required fields (ReceivedPairedKeyResult)".
- The TypeScript bindings (`bindings/`, `esm/`, npm files) are left out, and `build.rs` no
  longer writes `bindings/index.ts`.
- `src/hdl/inbound.rs`, `handle`: the `select!` waited on `read_exact` of the 4-byte frame
  length, which isn't cancel-safe: a channel message arriving mid-read (progress updates
  do, during file transfers) dropped the bytes already read and desynced the stream
  ("Message length too big"). Over Bluetooth, bytes trickle in, so this hit every large
  file. It now waits on `readable()` in the `select!` and reads the length after.
- `src/hdl/inbound.rs`: Nearby's WIFI_LAN bandwidth upgrade on the receiving side. After
  accepting files, we offer the phone a TCP port on our Wi-Fi address (`start_upgrade`), take
  its CLIENT_INTRODUCTION there, and run the LAST_WRITE / SAFE_TO_CLOSE handover before
  carrying on over Wi-Fi with the same keys and sequence numbers. If the phone can't reach us,
  it sends UPGRADE_FAILURE and the transfer stays on Bluetooth.
- `src/hdl/inbound.rs`, `src/hdl/outbound.rs`: no more `GenericArray::as_slice` (deprecated
  in generic-array 0.14.9). The HMAC checks use `Mac::verify_slice`, which also compares in
  constant time; the commitment check slices with `[..]`.
- `src/hdl/inbound.rs`, `src/manager.rs`: when an inbound connection ends before a file is
  complete (the phone drops out, or the transfer is cancelled), that file is deleted. Before,
  the truncated file stayed, and the retry was saved next to it as `1_<name>`.
- `src/hdl/inbound.rs`: the read loop checks for data with `try_read` before blocking on a frame.
  `readable()` can fire when no data is waiting, and a blocking read then held up the Wi-Fi switch
  once the phone stopped writing on Bluetooth. About half of all transfers stalled for a minute
  and then failed with `early eof`.
- `src/hdl/inbound.rs`, `start_upgrade`: no "the phone didn't connect" warning when the phone
  has already turned the switch down with UPGRADE_FAILURE.
- `src/lib.rs`: the listener binds to 127.0.0.1, and the MDnsServer isn't started. Everything
  reaches us through quickshare-linux's Bluetooth proxy, and every transfer is accepted
  automatically, so listening on the network let anyone there send us files.
  `src/hdl/mdns.rs` stays, marked `allow(dead_code)`, to keep close to upstream: `Visibility`
  lives there.
- `src/hdl/inbound.rs`, `process_introduction`: a file is saved under the last part of the name
  the phone gives, so a name like `../x` or `/x` can't write outside the download folder. The
  transfer's file list gives the name the file was saved under.
