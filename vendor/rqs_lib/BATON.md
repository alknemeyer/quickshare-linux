rquickshare's `core_lib` (GPL-3.0, https://github.com/Martichou/rquickshare, commit
378d8ae969941bee4bf60ad34ac9cf8bb7005eb7), with one change for baton:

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
