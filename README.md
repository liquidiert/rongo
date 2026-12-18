# <img src="assets/icon.png" width="44" align="top"> Rongo Compass

A fast, native MongoDB GUI in the spirit of MongoDB Compass, built with Rust and
[GPUI](https://github.com/zed-industries/gpui) / [GPUI Kit](https://gpui-kit.com).

![Documents](docs/documents.png)

| Aggregations | Schema |
| --- | --- |
| ![Aggregations](docs/aggregations.png) | ![Schema](docs/schema.png) |

![Dark mode](docs/documents-dark.png)

## Why

Compass 1.49.2 and later ship Node.js driver 7, which refuses servers below
wire version 9 (MongoDB 4.4):

> Server reports maximum wire version 8, but this version of the Node.js Driver requires at least 9 (MongoDB 4.4)

That locks out MongoDB 4.2 and 4.2-compatible managed services such as
**Open Telekom Cloud DDS**. The Rust driver did the same from 3.9. Rongo ships a
patched copy of driver **3.11.0** in `vendor/mongodb` that accepts wire version
8 again and restores the 4.2 handling upstream dropped (retryable writes by
error code, no `comment` on `getMore`), and supports `tlsAllowInvalidHostnames`,
which the stock Rust driver rejects. See [vendor/PATCHES.md](vendor/PATCHES.md).

### Connecting to Open Telekom Cloud DDS

Download the CA certificate from the DDS console and connect by IP:

```
mongodb://rwuser:<password>@<ip>:8635/?authSource=admin&tls=true&tlsCAFile=/path/to/ca.crt&tlsAllowInvalidHostnames=true
```

The DDS certificate does not name the IP address, hence
`tlsAllowInvalidHostnames`; the certificate is still verified against `ca.crt`.

## Features

- **Light and dark mode**: follows the system by default; the sun/moon button
  (sidebar header) switches between system, light and dark, and remembers it.
- **Connections**: connection string form, saved connections (passwords are
  stripped before saving unless you opt in), double-click to reconnect.
- **Browse**: database / collection tree with search, sizes, views and
  time-series marked; create and drop databases and collections.
- **Documents**: filter / project / sort in shell syntax
  (`{ age: { $gt: 30 }, _id: ObjectId("…") }`), paging, insert one or many,
  edit in place, clone, copy, delete with confirmation.
- **Bulk actions**: export everything the current filter matches (with its
  projection and sort) to JSON, canonical JSON (exact BSON types) or CSV
  (nested fields as dotted columns), streamed so large collections are fine;
  delete everything the filter matches after a confirmation that shows the
  count (an empty filter also asks for the collection name).
- **Tabs**: right-click a collection tab to close it, the others, those to
  its right or all, or to copy its namespace.
- **Aggregations**: stage builder with per-stage previews, enable / reorder /
  remove stages, quick-add templates, a text mode for the whole pipeline,
  copy pipeline, run (capped at 1000 results; `$out` / `$merge` are never
  previewed).
- **Schema**: samples documents and shows every field path with presence,
  type distribution and example values.
- **Indexes**: keys, properties (unique, sparse, TTL, partial, hidden) and
  usage counts; create with options, drop with confirmation.

Shell syntax accepts what mongosh does: unquoted keys, single quotes,
comments, trailing commas, regex literals, `ObjectId`, `ISODate`, `NumberLong`,
`NumberDecimal`, `UUID`, `BinData`, `Timestamp`, `MinKey`/`MaxKey`, and
Extended JSON (`{"$oid": …}`). Documents print back in the same syntax, so
editing keeps every BSON type intact.

## Build

Requires a current stable Rust toolchain.

```sh
cargo run --release
```

- **macOS**: Xcode command line tools.
- **Windows**: MSVC build tools.
- **Linux** (works, not a release target): `libxkbcommon-dev libwayland-dev
  libxcb1-dev libx11-xcb-dev libfontconfig1-dev libvulkan-dev`.

### CI and releases

- **CI** (`.github/workflows/ci.yml`, every push and PR): core tests against
  real MongoDB 4.2 and 7.0, a wire-version-8 check through
  `scripts/wire8_proxy.py`, and clippy on macOS and Windows. When those pass,
  it builds the apps: download `rongo-macos` (universal `.dmg`) and
  `rongo-windows` (`Rongo Compass.exe` in a zip) from the run's Artifacts section
  (kept 30 days).
- **Release** (`.github/workflows/release.yml`): push a tag to publish.
  ```sh
  # bump version in Cargo.toml first
  git tag v0.1.0 && git push origin v0.1.0
  ```
  It builds a universal macOS `.dmg` (Apple Silicon + Intel) and a Windows x64
  zip, and attaches them with SHA-256 checksums to a GitHub release. Run it by
  hand from the Actions tab to get the packages without publishing.

The macOS app is ad-hoc signed, not notarized: on first launch, right-click it
and choose Open. Windows SmartScreen may warn about an unknown publisher.

## Layout

```
vendor/    MongoDB Rust driver 3.11.0, patched for MongoDB 4.2 (see vendor/PATCHES.md)
scripts/   wire8_proxy.py: make any server look like 4.2 for testing
assets/    app icon (icon.svg is the source; PNG, .icns and .ico are generated from it)
core/      rongo-core: driver access, shell syntax parser/printer, schema analysis, saved connections
src/       the GPUI app: connect screen, workspace, Documents / Aggregations / Schema / Indexes
examples/  shots.rs: render the real UI headlessly and drive it, for screenshots and UI checks
```

## Tests

```sh
cargo test -p rongo-core                      # parser, printer, schema, connections
RONGO_TEST_URI=mongodb://localhost:27017 \
  cargo test -p rongo-core -- --ignored       # live round trip against a server
```

CI runs the live test against a real `mongo:4.2` container. To check wire
version 8 handling against any newer server, put `scripts/wire8_proxy.py` in
front of it: it rewrites `maxWireVersion` to 8 in handshake replies.

To check the UI without a display (Linux with Mesa lavapipe, or macOS):

```sh
printf 'frame\nscreenshot /tmp/connect.png\n' | cargo run --example shots --features driver
```

## Saved connections

Stored in `connections.json` under the config directory
(`~/Library/Application Support/rongo` on macOS, `%APPDATA%\rongo` on Windows).
Passwords are only written there if you tick "Save password".
