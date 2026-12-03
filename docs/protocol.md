# psv-agent ⇄ viewer protocol

The agent (`agent/`, binary `psv-agent`) runs on the DJ PC. It pretends to be an Icecast server for Traktor, works out what is now playing, and sends it to the viewer over **BLE** (Web Bluetooth). A **LAN HTTP** fallback is also available.

## BLE GATT

| Item | UUID | Properties |
|---|---|---|
| Service | `7a1f0001-5c8e-4b4e-9a6b-3d2f1e0c0b01` | primary, included in the advertisement (connectable + discoverable) |
| STREAM characteristic | `7a1f0002-5c8e-4b4e-9a6b-3d2f1e0c0b01` | Notify (+ Read, which always returns an empty value) |
| CONTROL characteristic | `7a1f0003-5c8e-4b4e-9a6b-3d2f1e0c0b01` | Write + WriteWithoutResponse |

### Frame (each STREAM notification)

```
offset 0  u8      type     1 = meta JSON (UTF-8), 2 = artwork JPEG bytes
offset 1  u16 LE  seq      state sequence number (wrapping u16)
offset 3  u16 LE  index    0-based chunk index
offset 5  u16 LE  total    number of chunks for this (type, seq)
offset 7  ...     payload  chunk bytes
```

- The header is 7 bytes.
- `seq` increments (wrapping u16) on every published state. That means a track change, and also the case where the artwork arrives late (see below). The meta and art of the same state share the same `seq`.
- For `type 2`, `total = 0` means "this seq has no artwork". It is sent as a single frame with no payload (`index = 0`).
- The meta for a seq is always sent before its art.
- **Client reassembly:** collect payloads per `(type, seq)` by `index`. The message is complete when all `total` chunks have arrived. Concatenate them in index order.
  - Discard data for any seq older than the newest one seen. Use wrapping comparison, e.g. `((new - old) & 0xffff) < 0x8000`.
  - The same `(type, seq)` may be sent again in full (after a resend request or a new subscription). Overwrite chunks by index; duplicates are harmless.
  - A transfer may be aborted mid-way when a newer seq starts. Drop incomplete buffers once a newer seq arrives.
- **Chunk payload size** = `min over subscribed clients of (MaxPduSize - 3) - 7`, clamped to `[13, 500]`. When it is unknown, the default is `180`. The agent logs the MaxPduSize per subscriber.

### CONTROL

- Write the byte `0x01` to resend the current state (meta, then art). Both Write and WriteWithoutResponse are accepted.
- The client should send `0x01` right after subscribing to STREAM notifications.
- The agent also proactively sends the current state about 300 ms after a new client subscribes.

### Meta JSON (`type 1` payload; identical to `GET /api/state`)

```json
{"seq":12,"title":"霧と砂","artist":"鎌野愛","album":"HUMAN","genre":"J-POP PostRock","bpm":176.0,"hasArt":true}
```

- `seq` is the same u16 value as in the frame header.
- `bpm` is a number (rounded to 2 decimals) or `null`.
- `album` and `genre` may be `""`.
- `hasArt: false` means the art frame for this seq will be the `total = 0` frame.
- Before the first track, the state is `{"seq":0,"title":"",...,"hasArt":false}`. The agent does not notify for seq 0.

### Late artwork

When a track changes, the agent waits up to about 1.5 s for the artwork (the file read and resize run in a worker thread and normally take ~20 ms) before publishing. If the artwork is not ready by then, it publishes the meta with `hasArt:false`. When the artwork finishes later, it publishes the same track again with a **new seq** and `hasArt:true`. Clients only ever need to "show the newest seq".

## LAN HTTP fallback (default port 8080)

All responses include `Access-Control-Allow-Origin: *`.

| Endpoint | Response |
|---|---|
| `GET /api/state` | meta JSON (above) |
| `GET /api/art?seq=n` | `image/jpeg` if `n` is the current seq and it has art, otherwise `404`. Without `seq`, returns the current art. Always `Cache-Control: no-store`. |
| `GET /api/events` | Server-Sent Events: `event: meta` / `data: <meta JSON>`. Sent once on connect and on every change. Also sends `: ping` comments every 15 s. |
| `GET /…` | static viewer files embedded from `agent/www/` at compile time (`/` → `index.html`; extension-less paths fall back to `index.html`). If `www/` has no `index.html`, a tiny placeholder viewer is served. |

## Icecast side (Traktor → agent, default `127.0.0.1:8000`)

It listens on loopback only by default (`icecast_bind` in `psv-agent.toml`). In Traktor, set the address to `127.0.0.1`. If the port is already in use (another psv-agent or a real Icecast is running), the agent prints an error and exits.

- **`SOURCE` / `PUT`** (any path or auth): replies `HTTP/1.0 200 OK` and reads the Ogg stream. It extracts the Vorbis comment (`\x03vorbis`) or `OpusTags` from each logical stream (chained Ogg: one stream per metadata change). Keys are case-insensitive: TITLE, ARTIST, ALBUM, GENRE. Audio is discarded.
- **`GET /admin/metadata?mode=updinfo&song=Artist%20-%20Title`** updates the metadata. `song` is split at the first `" - "`.
- **`GET /status-json.xsl`** returns minimal Icecast-style JSON with the current title and artist.
- When the source disconnects, the last state is kept. Duplicate metadata is ignored.
