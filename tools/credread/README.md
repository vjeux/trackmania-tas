# credread — read Chrome-saved passwords on this Windows machine

Built for a one-off: recover vjeux's Trackmania-related site passwords
(`connect.ubisoft.com`, `www.maniaplanet.com`) from his WhiteStick box to
create a TM2020 dedicated-server account.

## How it works

- **v10 entries**: classic DPAPI. `CryptUnprotectData` (user scope) unwraps
  `os_crypt.encrypted_key` into the AES-256-GCM key; each blob is
  `v10‖nonce(12)‖ct‖tag(16)`, decrypted with Windows CNG.
- **v20 entries**: app-bound. The blob in
  `os_crypt.app_bound_encrypted_key` only unwraps inside Chrome's elevation
  service (`GoogleChromeElevationService`) via `IElevator::DecryptData`, and
  the service validates that the *calling process path* matches the path
  that encrypted it (`C:\Program Files\Google\Chrome\...`). So:
  - `v20direct` calls the service from this exe (expected to fail with
    `kValidationDidNotPass` — useful only to prove the COM plumbing works);
  - `v20inject` launches a headless, GPU-disabled `chrome.exe`, injects
    `payload.dll` into it with `CreateRemoteThread + LoadLibraryA`, the
    payload makes the COM call (path validation passes) and writes the key
    to a file, then Chrome is terminated. GCM decryption happens back in
    this exe. Only the Chrome child this tool launched is ever terminated.

The tool never prints key material (`KEY_OK len=32` only) and scrubs its
workdir files on the way out. Password blobs and key blobs travel as hex on
the command line (extracted from a *copy* of Chrome's `Login Data` with the
`sqlite3` CLI — Chrome locks the original). Key blobs are passed exactly as
stored in `Local State` — the tool strips the `DPAPI` / `APPB` tag prefixes
internally (`util::strip_prefix`).

Trap (Oct 23 2026, Chrome 155): passing the `APPB`-tagged blob straight to
`IElevator::DecryptData` fails with `kErrorCouldNotDecryptWithSystemContext` /
`ERROR_INVALID_DATA` (0xd), which looks exactly like a lost SYSTEM master
key. It is not: the service feeds its input to `CryptUnprotectData`, which
reads the first 4 bytes as the DPAPI version, so `APPB` corrupts the parse.
Chrome itself strips the tag before calling the service. The stripped blob
decrypts fine on Chrome 155.

## Build (on the WhiteStick box WSL, which has the msvc std + rust-lld)

```
cargo run -p credread --bin xbuild [-- kernel32:SymA,SymB ...]
```

This generates MSVC import libs with no SDK (`mkimplib.rs`, same recipe as
the January probe) and cross-links `target/xbuild/credread.exe` and
`target/xbuild/payload.dll`. The fixpoint loop auto-adds known symbols on
undefined-symbol errors; truly unknown symbols (or extra `dll:syms` args)
are reported/added explicitly. Zero dependencies, no network needed.

## Run (from WSL via interop)

```
OUT=C:/Users/vjeux/credread-run
./target/xbuild/credread.exe v10 <dpapi_hex> <blob_hex>...
./target/xbuild/credread.exe v20direct <appb_hex> <blob_hex>...
./target/xbuild/credread.exe v20inject 'C:\Program Files\Google\Chrome\Application\chrome.exe' ./target/xbuild/payload.dll $OUT <appb_hex> <blob_hex>...
```

Output lines: `KEY_OK len=32`, `PW0=...` (or `PW0=HEX:...`), `ERR ...`.

## Cookies (`v20cookie`)

Cookie blobs need one more step: Chrome's cookie store encrypts
`SHA256(host_key) || value`, where `host_key` is the `cookies` table's host
verbatim (e.g. `.x.com`, leading dot included) — verified Oct 23 2026 on
Chrome 155 for `.x.com` and `.google.com`. `v20cookie` verifies that
prefix and strips it, so `PW0` is the cookie value itself; a wrong host
errors instead of returning a shifted value. v10 cookie plaintexts carry
no such prefix (checked on 2023/2024-era v10 blobs), and passwords never
do, so the plain `v10` / `v20inject` modes return the raw plaintext.

```
./target/xbuild/credread.exe v20cookie 'C:\Program Files\Google\Chrome\Application\chrome.exe' ./target/xbuild/payload.dll $OUT <appb_hex> .x.com <blob_hex>...
```

Two more X-API notes from the Oct 23 2026 DM read, for the next caller:
the `dm/inbox_timeline/trusted.json` endpoint now 400s with
`max_id missing from request` unless `count` AND `max_id` are supplied
(`max_id=2000000000000000000` returns the newest page); a `max_id` above
2^63-1 (e.g. 999…9) returns HTTP 200 with an empty inbox.
