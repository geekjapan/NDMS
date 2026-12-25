# Windows x64 のクロスビルドとオフライン実行

Windows x64 GNU でのリンクと、Wine 上での合成データの実行を確認した。P28 の Windows 実機試験と、P30 の Windows インストーラー、署名、更新、切り戻しの試験は未実施。

## クロスビルド

Rust 1.95.0、MinGW-w64 GCC/G++ 12.2.0、binutils 2.40 を使用した。Apple arm64 上の Docker で Linux arm64 コンテナを使い、x64 Windows GNU をターゲットにした。MinGW のパッケージは Debian Bookworm の公式リポジトリから一時ディレクトリに取得し、ビルドはネットワークなしで実行した。

検証対象は Git ツリー `2c3d797f3e8eaaddd356654015161b45575f7b98`。アーカイブを隔離ディレクトリに展開し、封印済みソースの 1135 ファイルと内容が一致することを確認した。検証用のソース変更なしで 5 実行ファイルと `nota_engine.dll` がリンクし、全 6 ファイルを PE32+ x86-64 と確認した。

コンパイラと Rust の `x86_64-pc-windows-gnu` 標準ライブラリを用意した隔離環境で実行する。C++ はワープ処理の Signalsmith をビルドするために必要。

```sh
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc-posix
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc-posix
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++-posix
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo +1.95.0 build --locked --offline --target x86_64-pc-windows-gnu \
  -p ndms-desktop -p ndms-cli -p ndms-plugin-host -p ndms-script-host -p ndms-ffi
```

GNU 版の `ndms.exe`、`ndms-desktop.exe`、`nota_engine.dll` は `libstdc++-6.dll` を読み込む。実行用コピーには、同じ MinGW ツールチェーンの `libstdc++-6.dll`、`libgcc_s_seh-1.dll`、`libwinpthread-1.dll` を実行ファイルと同じディレクトリに置いた。配布用の Windows セットアップは [MSVC ターゲット](../../packaging/README.md) を対象とする。

## Wine の合成データ試験

Ubuntu 24.04 amd64 の公式パッケージ Wine 9.0 と Xvfb を、Apple arm64 上のローカル Docker の一時コンテナで使用した。公式パッケージの取得と実行を別にし、実行側は `--platform linux/amd64 --network none --cpus 1 --rm` とした。検証時のローカル Ubuntu イメージは `sha256:8fd0e4d239be90fdaee179e6923f3135f0a65fd8c3e3aacea25de430895c31d3`。コンテナにマウントしたのは取得済みパッケージ、合成入力と実行ファイル、試験結果の書き出し先だけ。Wine の新規プレフィックスを毎回使用し、ホストの画面、音声機器、ユーザーディレクトリは渡していない。初回起動には RPCSS、32 ビット用 `rundll32.exe`、名前解決の診断が出た。以下の x64 オフライン試験は完了した。

| 試験 | 結果 |
| --- | --- |
| C ABI のオフライン MIDI レンダー | `nota_engine.dll` を読み込み、合成 MIDI から出力を生成。PCM の二乗和は 0.78153268。 |
| C ABI の ASIO サンプル形式変換 | `nota_asio_selftest` を呼び出し、合成データの変換試験が成功した。ASIO ドライバーと機器への接続は未実施。 |
| CLI で合成 WAV を取り込み、別名保存、再読込、書き出し | 保存前後のトラック情報が一致。48 kHz、ステレオ 480 フレームを生成し、ピークは 0.23976874。 |
| Core DNA の合成 `source.nota` | 48 kHz、ステレオ 8192 フレームを f32le で生成。ブロック長 64、128、512 フレームのすべてで旧版の参照 PCM とバイト単位で一致した。 |
| デスクトップのバージョン表示と起動 | `ndms-desktop.exe --version` は `ndms-desktop 0.1.0` を返した。合成プロジェクトを渡して起動し、Xvfb に 1352 × 872 の `NDMS` ウィンドウがマップされたことを X11 から確認した。 |

実行したファイルと出力の SHA-256 は次のとおり。

| ファイル | SHA-256 |
| --- | --- |
| `ndms.exe` | `39f495e7b707404781ecfce29d4ba0373567906dffecbb09bf7691fee594b709` |
| `ndms-desktop.exe` | `ed025293ba67332acada479bf8e356f1978a824ec3ec3c7872af2ba1162876ce` |
| `ndms-plugin-host.exe` | `0f27ffda9e0763d221f54237fee1d16ea5255985f4481f8d8bcbe53233a32aab` |
| `ndms-plugin-scan.exe` | `5663ab1c599b3abc87a6def2e88a60eb9ff00162731bc4df2ca8678eadd238a6` |
| `ndms-script-host.exe` | `9b67d48095e9ed0a420d1d1b7355ddfcca62fce59daa09b63e3d68abb1418e41` |
| `nota_engine.dll` | `563f27e6fdb0061a2c15e569b447c831a9d76b96df2e2269fa4f372a901a3541` |
| `abi-smoke.exe` | `29ab9e8bf96a96d2b1b623b5bf03f40c38f269f4e1c819a57f1bc0c61775d376` |
| `asio-format-smoke.exe` | `f7259aa558be10de8194085be1b004a7658569c2e6ef1a3311174a6c8fa99491` |
| 480 フレームの出力 WAV | `7ed582cbe5a89b5cc22f910e708c71b206b8a5baeea612771a5d385bc82fda68` |
| Core DNA の出力 f32le と旧版の参照 PCM | `5c081eeb97f575502e57e1e36c19d66d6b9f68be2ea49112d9319a9920b4a754` |

### 再現手順

1. Ubuntu の署名済みパッケージから `wine64`、`xvfb`、`xauth` と依存パッケージを取得して一時ディレクトリに置く。ネットワークなしの amd64 コンテナで取得済みの `.deb` を `dpkg -i` で導入する。ホストにはインストールしない。
2. `WINEARCH=win64` と新規の `WINEPREFIX` を設定し、`xvfb-run --auto-servernum --server-args='-screen 0 1400x950x24 -nolisten tcp'` の内側で `wine64 wineboot.exe -u` を実行する。新規プレフィックスの `dosdevices/z:` を取り除き、合成素材と実行ファイルを `C:\ndms-test` にコピーする。設定とデータの保存先もその試験ディレクトリの下に指定する。
3. `C:\ndms-test` を作業ディレクトリにして、`wine64 'C:\ndms-test\ndms.exe' new source.nota --audio impulse.wav` で新規作成し、`inspect source.nota`、`save-as source.nota copy.nota`、`inspect copy.nota`、`render copy.nota output.wav --frames 480` の順に実行する。入力の `impulse.wav` は 48 kHz の合成インパルスを使用する。実行と片付けを一時コンテナの中で完結させる。
4. [合成プロジェクト](../../tests/reference/source.nota) を `C:\ndms-test\core-source.nota` にコピーする。同じコンテナの中で `ndms.exe render core-source.nota core-128.f32le --format f32le --rate 48000 --frames 8192 --block-size 128` を実行し、64、512 フレームでも出力先を変えて繰り返す。各出力を [旧版の参照 PCM](../../tests/reference/offline128.f32le) と `cmp` で比較する。
5. ASIO の形式変換を再試験する場合は、固定版 `nota/nota_engine.h` の親ディレクトリを `-I` に渡し、[C プローブ](../../tools/abi/groups/asio_portable/probe.c) と Windows DLL を `x86_64-w64-mingw32-gcc-posix` でリンクする。生成したプローブを同じ Wine 環境で実行し、終了コードと `call nota_asio_selftest` の出力を確認する。
6. 同じ Xvfb 上で `ndms-desktop.exe --version` を実行し、続いて `ndms-desktop.exe core-source.nota` を起動する。X11 から `NDMS` ウィンドウの寸法と表示状態を読み取る。試験後は一時プレフィックスの Wine プロセスを終了し、コンテナを破棄する。

## Windows の ABI 差分

同じソースから作成した Windows x64 GNU DLL と macOS arm64 dylib の `nota_` エクスポートはそれぞれ 1234 と 1264。macOS 側だけにある 30 件のうち 28 件はプラグインのスキャン、ロード、エディター、ラック内プラグインの操作など。残り 2 件の `nota_engine_timed_events_selftest` と `nota_engine_articulation_selftest` もホスト付きの診断経路に依存する。Windows 版のプラグインワーカーはホスト処理の呼び出しにエラーを返すため、プラグインの実行と、それに依存する既存 .NET クライアントの ABI 互換性は未検証。

## Windows arm64 と MSVC

導入済みの LLVM Clang で、固定版の C ヘッダーを使った freestanding プローブを `aarch64-pc-windows-gnu` と `aarch64-pc-windows-msvc` の両方でコンパイルした。両出力は ARM64 COFF オブジェクトで、`nota_engine_render_offline_at` への再配置と、プローブの型サイズ・アラインメントの静的検査を確認した。Rust 1.95.0 の Windows arm64 標準ライブラリは未導入で、両ターゲットの Clang も `windows.h` を解決できなかった。Windows arm64 製品のリンクと実行は未実施。

実機の WASAPI 共有・排他、ASIO 入出力、WinMM、プラグイン窓、MSVC セットアップはこの検証の対象外。Wine 上でファイルを開いて PCM を生成できたことと、Windows 実機で音声機器やインストーラーが動くことは別々に確認する。
