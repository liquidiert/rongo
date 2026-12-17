# vendor/mongodb: MongoDB Rust driver 3.11.0, patched for MongoDB 4.2 and DDS

Upstream: <https://github.com/mongodb/mongo-rust-driver>, crate `mongodb`
3.11.0 from crates.io, Apache License 2.0
(<https://www.apache.org/licenses/LICENSE-2.0>). Modified files carry a
`rongo patch` comment; the full change is `rongo-mongodb-4.2.patch`.

From 3.9.0 the driver refuses servers below wire version 9 (MongoDB 4.4) and
drops the special handling 4.2 needs. Open Telekom Cloud DDS and other
4.2-compatible services report wire version 8, so this copy puts that back:

| Change | File | Why |
| --- | --- | --- |
| `DRIVER_MIN_WIRE_VERSION` 9 → 8 | `sdam/description/server.rs` | Accept 4.2 servers. |
| Retryable write codes on wire ≤ 8 | `error.rs`, `client/executor.rs` | 4.2 does not add the `RetryableWriteError` label itself, so the driver must decide from the error code (as 3.8 did). Without this, a write during a replica-set failover is not retried. |
| SCRAM login: extra empty round trip on < 4.4 | `client/auth/scram.rs` | 4.2 ignores `skipEmptyExchange` and finishes the login only after a client no-op and a server reply with `done: true`. Upstream 3.9+ fails with "expected SCRAM authentication to have completed" (restored from 3.8). |
| `tlsAllowInvalidHostnames` with rustls | `client/options.rs`, `runtime/tls_rustls.rs` | Upstream only has the setting with OpenSSL and never parses the URI key, so the option was rejected. Now parsed, and with rustls a verifier checks the chain against the CA as usual and accepts only a host-name mismatch (`AnyNameVerifier`). Needed when a server is reached by IP, as with OTC DDS. |
| No `comment` on `getMore` below wire 9 | `operation/find.rs`, `operation/aggregate.rs`, `operation/run_cursor_command.rs` | 4.2 rejects `comment` on `getMore`. |

Not restored: resuming change streams by error code on 4.2. Rongo does not
use change streams.

## Upgrading

1. Copy the new release's source from crates.io over `vendor/mongodb`
   (keep this file and the `.patch`).
2. `patch -p1 -d vendor/mongodb < vendor/rongo-mongodb-4.2.patch` and fix
   any rejects. Then diff the old and new upstream releases for removed code
   that mentions older servers, not only version checks (the SCRAM round trip
   above had none):
   `diff -ru old/src new/src | grep -nE "^-.*(4\.4|4\.2|older|legacy|wire|done)"`.
3. Bump the `mongodb = "=x.y.z"` requirement in `core/Cargo.toml`.
4. Test `tlsAllowInvalidHostnames` against a TLS server whose certificate names
   another host (`live_tls_hostname_mismatch` in `core/src/mongo.rs` says
   which variables to set).
5. Test against a server reporting wire version 8:
   ```sh
   python3 scripts/wire8_proxy.py 27018 27017 &   # in front of any MongoDB
   RONGO_TEST_URI=mongodb://127.0.0.1:27018 cargo test -p rongo-core -- --ignored
   ```
