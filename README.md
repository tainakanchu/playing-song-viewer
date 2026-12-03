# playing-song-viewer

DJ 中に Traktor でかけている曲 (タイトル / アーティスト / BPM / アートワーク) を、観客や自分のスマホにリアルタイム表示するビューア。

```
Traktor ──(Broadcasting / Ogg)──▶ psv-agent (Windows) ──BLE──▶ Android Chrome / iPad Bluefy の Viewer
                                        └─ LAN フォールバック: http://<PC の IP>:8080/
```

- Viewer: https://tainakanchu.github.io/playing-song-viewer/ (PWA。一度開けばオフラインでも起動する)
- 動作確認済みの端末: Android (Chrome) と iPad (Bluefy。App Store の Web Bluetooth 対応ブラウザ)。iPad の Safari は Web Bluetooth 非対応のため使えない
- `agent/` (Rust 製 psv-agent): Traktor の配信メタデータを受け、collection.nml からアート・BPM を補完して BLE (または HTTP/SSE) で配信
- `viewer/` (React + Vite): 表示側。GitHub Pages とエージェント内蔵配信で同一ビルドを共用
- 通信仕様: [docs/protocol.md](docs/protocol.md)

| 横 | 縦 (長いタイトル) |
|---|---|
| ![landscape](docs/screenshots/landscape.png) | ![portrait-long-ja](docs/screenshots/portrait-long-ja.png) |

## 初回セットアップ

1. psv-agent を用意する (下の「開発」の CI artifact `psv-agent-windows` か、自分でビルド)。`psv-agent.exe` と `start.bat` を同じフォルダに置く。設定を変えたい場合は `psv-agent.toml.example` を `psv-agent.toml` にリネームして同じ場所に置く。
2. Traktor の Preferences > Broadcasting を設定する。
   - Address: `127.0.0.1`
   - Port: `8000`
   - Mount: 空
   - Password: 何でもよい
   - Format: Ogg
3. スマホ (Android Chrome) で、オンラインの状態で上記 Viewer URL を一度開き、「ホーム画面に追加」する。iPad の場合は App Store から Bluefy をインストールし、同じ URL を Bluefy で開く。
4. スマホ / iPad の Bluetooth をオンにする。
5. Windows ファイアウォールのダイアログ (8080) は LAN フォールバックを使うときだけ許可すればよい。BLE のみなら不要。

## 当日の手順

1. `start.bat` をダブルクリック (コンソールに QR とログが出る)
2. Traktor の Broadcast を ON
3. スマホ (Android Chrome) または iPad (Bluefy) で Viewer を開く
4. 「PCに接続」をタップし、チューザーから PC を選ぶ

iPad の注意: 画面の自動ロックを「なし」にしておく (設定 > 画面表示と明るさ > 自動ロック)。Bluefy では画面スリープ防止 (wake lock) が効かない可能性があるため、念のための設定。

LAN フォールバック: 同じネットワークなら `http://<PC の IP>:8080/` を開くだけで表示できる (エージェント起動時のコンソールに URL と QR が出る)。

## Viewer の URL パラメータ

| パラメータ | 効果 |
|---|---|
| `?qr=0` | QR コードを非表示 |
| `?any=1` | BLE チューザーで全デバイスを表示 (PC が出ないとき用) |
| `?mode=http` | BLE ではなく HTTP (`/api/*`, SSE) で接続を強制 (`?mode=ble` で BLE 強制) |
| `?demo=1` | ダミー曲を表示 |
| `?reset=1` | 保存済みの接続設定をリセット |

## トラブルシュート

- チューザーに PC が出ない: `?any=1` を付けて開き、全デバイスから選ぶ。PC の Bluetooth がオンか、他のアプリが BLE を占有していないかも確認。
- 接続が固まった / 違う PC を選んだ: 画面のステータスドットを長押しすると再選択できる。
- 曲が出ない: エージェントのログに `meta in` の行が出ているか確認。出なければ Traktor の Broadcasting 設定と Broadcast ON を見直す。
- アートが出ない (`art: not found (not in collection ...)`): Traktor は collection.nml を終了時にしか保存しないため、最後の保存以降に取り込んだ曲は collection に無い。エージェントは collection から推定した音楽フォルダ (例: `iTunes Media\Music`) をファイル名 (= 曲名) で探してアートを出す (ログに `via fs-index`)。別の場所に置いた曲は `psv-agent.toml` の `music_dirs` にフォルダを追加する。
- アートの表示が遅い: `psv-agent.toml` の `art_max_bytes` を下げる (既定 61440)。`art_max_px` も調整可。
- iPad / iPhone: Safari は Web Bluetooth 非対応。iPad は Bluefy で Viewer の URL を開き「PCに接続」をタップする (実機で動作確認済み)。代替として LAN モード (`http://<PC>:8080/`) も使える。

## 開発

```sh
pnpm install
pnpm dev      # viewer の開発サーバー
pnpm test     # viewer のテスト
pnpm build    # viewer のビルド
pnpm build:agent-www   # viewer をビルドして agent/www/ にコピー (exe に埋め込まれる)

cd agent && cargo test
```

- Windows 用 exe は CI (`.github/workflows/ci.yml`) が viewer を埋め込んでビルドし、artifact `psv-agent-windows` として出力する。
- Viewer は Vite `base: './'` の単一ビルドで、GitHub Pages とエージェント内蔵配信の両方で動く。
